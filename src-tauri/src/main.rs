//! VertexTV — Tauri v2 app.
//!
//! A Windows/Linux desktop port of the Krira TV Android app (v6.4.3),
//! renamed to VertexTV in v0.4.0 (identifier `tv.vertex.desktop`).
//! Live events, channels, highlights and scores come from the
//! encrypted CDN feeds (`feeds.rs`); stream tokens resolve through the
//! chain in `resolve.rs` (local decrypt, tv_link pass/open, iptv and
//! securelive resolve); playback goes through the loopback proxy in
//! `hls.rs`, which holds resolved URLs server-side keyed by opaque
//! tokens so the frontend only ever sees `http://127.0.0.1:<port>/hls?token=…`.
//!
//! Resolved stream URLs never leave Rust memory and are never written
//! to disk, logs or errors. The disk cache holds decrypted feed JSON
//! only.

#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod feeds;
mod highlight;
mod hls;
mod iptv;
mod net;
mod resolve;
mod soccer;
mod update;

use feeds::ApiClient;
use hls::ProxyState;
use iptv::IptvCatalog;
use resolve::ResolverState;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use tauri::Manager;
use tokio::sync::Mutex;

/// Shared state: the API client, the loopback proxy, the resolver
/// state (device ids, tv_link pass, in-memory M3U/securelive caches)
/// and the app data dir used for the feed cache + device file.
pub struct AppState {
    pub api: ApiClient,
    pub proxy: Arc<ProxyState>,
    pub resolver: Mutex<ResolverState>,
    pub cache_dir: PathBuf,
    /// Imported-IPTV catalog cache (v0.3.3): playlist id ->
    /// (channels/movies/series, fetched unix). Memory only — channel
    /// lists contain stream URLs and are never written to disk.
    pub iptv_catalogs: std::sync::Mutex<HashMap<String, (IptvCatalog, u64)>>,
    /// Soccer Streams list cache: (fetched unix, result). Memory
    /// only with a short TTL — embed references are never written
    /// to disk (see soccer.rs).
    pub soccer_cache: std::sync::Mutex<Option<(u64, soccer::SoccerResult)>>,
}

/// Current app identifier (tauri.conf.json `identifier`).
const APP_IDENTIFIER: &str = "tv.vertex.desktop";
/// Pre-rename identifier (v0.3.3 and earlier, as Krira TV Desktop).
/// Only used to find the old app-data dir for state migration.
const LEGACY_IDENTIFIER: &str = "tv.krira.desktop";

/// App data dir, mirroring what Tauri's `app_data_dir()` returns for
/// identifier `tv.vertex.desktop` (computed here so the state can be
/// built before the app handle exists).
fn default_app_data_dir() -> PathBuf {
    #[cfg(target_os = "windows")]
    {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join(APP_IDENTIFIER)
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .unwrap_or_else(std::env::temp_dir)
            .join("Library/Application Support")
            .join(APP_IDENTIFIER)
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        if let Some(xdg) = std::env::var_os("XDG_DATA_HOME") {
            PathBuf::from(xdg).join(APP_IDENTIFIER)
        } else {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .unwrap_or_else(std::env::temp_dir)
                .join(".local/share")
                .join(APP_IDENTIFIER)
        }
    }
}

/// State files carried across the v0.4.0 rename: (legacy name in the
/// old app-data dir, current name in the new one). The feed disk
/// caches are deliberately not migrated — they are regenerable
/// (1 h TTL, refetched on launch) and carry no user data.
const MIGRATED_STATE_FILES: [(&str, &str); 2] = [
    ("krira_iptv.json", "vertex_iptv.json"),
    ("krira_device.json", "vertex_device.json"),
];

/// One-time state migration after the rename: the identifier change
/// moved the app-data dir, so copy the user's IPTV playlists (with
/// their Xtream credentials — file contents are never logged) and the
/// device/resolver state from the legacy sibling dir
/// (`tv.krira.desktop` next to `tv.vertex.desktop`) into the new dir.
/// Existing files in the new dir are never overwritten, and the
/// legacy dir is left untouched. Runs on every launch but is a no-op
/// once the new files exist. Webview localStorage (favourites, theme,
/// quality, player prefs) cannot migrate this way — the new
/// identifier gets a fresh webview profile and the old profile's
/// storage is not reliably readable from Rust.
fn migrate_legacy_state(app_data_dir: &std::path::Path) {
    let Some(legacy_dir) = app_data_dir.parent().map(|p| p.join(LEGACY_IDENTIFIER)) else {
        return;
    };
    if legacy_dir == app_data_dir {
        return;
    }
    for (legacy_name, current_name) in MIGRATED_STATE_FILES {
        let dest = app_data_dir.join(current_name);
        if dest.exists() {
            continue;
        }
        let src = legacy_dir.join(legacy_name);
        if !src.is_file() {
            continue;
        }
        if std::fs::create_dir_all(app_data_dir).is_err() {
            return;
        }
        match std::fs::copy(&src, &dest) {
            Ok(_) => println!("[vertex] migrated legacy state file {legacy_name}"),
            Err(e) => eprintln!("[vertex] could not migrate {legacy_name}: {e}"),
        }
    }
}

/// Show a native OS notification (match reminders). Fully implemented
/// in Phase 0 via the notification plugin; the frontend calls
/// `invoke('send_notification', { title, body })`.
#[tauri::command]
fn send_notification(app: tauri::AppHandle, title: String, body: String) -> Result<(), String> {
    use tauri_plugin_notification::NotificationExt;
    app.notification()
        .builder()
        .title(title)
        .body(body)
        .show()
        .map_err(|e| e.to_string())
}

/// Open an external URL in the system browser (update download page).
/// Only `https://github.com/` URLs are allowed — anything else is
/// refused here, so a compromised feed or playlist can never turn
/// this into an arbitrary-URL opener.
#[tauri::command]
fn open_external(app: tauri::AppHandle, url: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    if !url.starts_with("https://github.com/") {
        return Err("only https://github.com/ URLs can be opened".to_string());
    }
    app.opener()
        .open_url(url, None::<&str>)
        .map_err(|e| e.to_string())
}

fn main() {
    let cache_dir = default_app_data_dir();
    // Did any playlist state exist before this launch? Checked
    // before migration (which creates the current file): a current
    // file, or a legacy file in the pre-rename sibling dir, means
    // this is not a fresh install and the preset seed must not
    // treat it as one (see iptv::ensure_preset_seeds).
    let had_prior_iptv_state = cache_dir.join("vertex_iptv.json").exists()
        || cache_dir
            .parent()
            .map(|p| p.join(LEGACY_IDENTIFIER).join("krira_iptv.json").exists())
            .unwrap_or(false);
    // Before any state is read: carry IPTV playlists + device state
    // across the v0.4.0 rename (no-op once migrated).
    migrate_legacy_state(&cache_dir);
    // Seed the free public sports presets once: a fresh install
    // gets all three so the IPTV section is not empty; existing
    // users get the two newer ones appended exactly once. The flag
    // files make a user deletion permanent either way.
    match iptv::ensure_preset_seeds(&cache_dir, had_prior_iptv_state) {
        iptv::SeedAction::Seed => println!("[vertex] seeded the sports preset playlists"),
        iptv::SeedAction::AppendPresets(n) => {
            println!("[vertex] appended {n} sports preset playlist(s)")
        }
        _ => {}
    }
    let proxy = Arc::new(ProxyState::new());
    let proxy_for_setup = Arc::clone(&proxy);
    let resolver_state = resolve::load_device_state(&cache_dir);

    tauri::Builder::default()
        .plugin(tauri_plugin_notification::init())
        .plugin(tauri_plugin_opener::init())
        .manage(AppState {
            api: ApiClient::new(),
            proxy,
            resolver: Mutex::new(resolver_state),
            cache_dir,
            iptv_catalogs: std::sync::Mutex::new(HashMap::new()),
            soccer_cache: std::sync::Mutex::new(None),
        })
        .manage(update::UpdateDownloadState::default())
        .setup(move |app| {
            // Closing the main window closes the whole app. Without
            // this, closing main while the Soccer player window is
            // open destroys only main and leaves the player (and the
            // process) running with no list to control it — the app
            // looks like it refused to close. Intercept the close
            // request (title-bar X, Alt+F4, taskbar close all land
            // here), force-destroy the player window, and exit, so
            // no window or zombie process survives. Both calls are
            // non-blocking messages to the event loop, safe from
            // this main-thread handler; deliberately no lifecycle
            // lock here (see soccer::destroy_soccer_player).
            if let Some(main_window) = app.get_webview_window("main") {
                let app_handle = app.handle().clone();
                main_window.on_window_event(move |event| {
                    if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                        api.prevent_close();
                        soccer::destroy_soccer_player(&app_handle);
                        soccer::destroy_soccer_site(&app_handle);
                        soccer::destroy_soccer_capture(&app_handle);
                        app_handle.exit(0);
                    }
                });
            }
            // Start the loopback proxy before the window is created, so
            // the renderer can play through it from the first paint.
            let proxy = Arc::clone(&proxy_for_setup);
            tauri::async_runtime::spawn(async move {
                match hls::start_proxy(proxy).await {
                    Ok(port) => println!("[vertex] loopback proxy on 127.0.0.1:{port}"),
                    Err(e) => eprintln!("[vertex] loopback proxy failed to start: {e}"),
                }
            });
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            feeds::get_live_events,
            feeds::get_channels,
            feeds::get_highlights,
            feeds::get_scores,
            feeds::get_config,
            feeds::refresh_feeds,
            feeds::app_version,
            resolve::resolve_stream,
            resolve::resolve_channel,
            resolve::resolve_highlight,
            iptv::iptv_list_playlists,
            iptv::iptv_add_m3u,
            iptv::iptv_add_m3u_text,
            iptv::iptv_missing_presets,
            iptv::iptv_restore_preset,
            iptv::iptv_add_xtream,
            iptv::iptv_update_m3u,
            iptv::iptv_update_xtream,
            iptv::iptv_delete_playlist,
            iptv::iptv_set_playlist_enabled,
            iptv::iptv_refresh_playlist,
            iptv::iptv_browse,
            iptv::iptv_series_episodes,
            iptv::iptv_epg,
            iptv::iptv_resolve_channel,
            // Phase-0 contracts (stubs in update.rs / net.rs /
            // highlight.rs / iptv.rs) + the two fully implemented
            // helpers above.
            update::check_update,
            update::download_update,
            update::cancel_update_download,
            update::install_update,
            net::get_proxy_settings,
            net::set_proxy_settings,
            net::channel_latency,
            highlight::highlight_cache_info,
            highlight::download_highlight,
            highlight::clear_highlight_cache,
            highlight::highlight_cached,
            iptv::iptv_catchup_programs,
            iptv::iptv_resolve_catchup,
            iptv::iptv_ping,
            iptv::search_iptv,
            soccer::get_soccer_streams,
            soccer::open_soccer_player,
            soccer::open_soccer_in_browser,
            soccer::close_soccer_player,
            soccer::focus_soccer_player,
            soccer::resolve_soccer_stream,
            soccer::soccer_capture_set_bounds,
            soccer::soccer_site_show,
            soccer::soccer_site_hide,
            soccer::soccer_site_set_bounds,
            soccer::soccer_site_action,
            soccer::soccer_site_open_in_browser,
            soccer::soccer_site_close,
            send_notification,
            open_external,
        ])
        .run(tauri::generate_context!())
        .expect("error while running VertexTV");
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sibling_dirs(tag: &str) -> (PathBuf, PathBuf, PathBuf) {
        let root = std::env::temp_dir().join(format!("vertex-migrate-test-{tag}"));
        let _ = std::fs::remove_dir_all(&root);
        let legacy = root.join(LEGACY_IDENTIFIER);
        let current = root.join(APP_IDENTIFIER);
        std::fs::create_dir_all(&legacy).expect("legacy dir");
        (root, legacy, current)
    }

    #[test]
    fn migration_copies_state_from_legacy_sibling() {
        let (root, legacy, current) = sibling_dirs("copy");
        std::fs::write(legacy.join("krira_iptv.json"), "[{\"id\":\"pl-1\"}]").unwrap();
        std::fs::write(legacy.join("krira_device.json"), "{\"device_id\":\"d1\"}").unwrap();
        migrate_legacy_state(&current);
        assert_eq!(
            std::fs::read_to_string(current.join("vertex_iptv.json")).unwrap(),
            "[{\"id\":\"pl-1\"}]"
        );
        assert_eq!(
            std::fs::read_to_string(current.join("vertex_device.json")).unwrap(),
            "{\"device_id\":\"d1\"}"
        );
        // Legacy files are left in place.
        assert!(legacy.join("krira_iptv.json").exists());
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn migration_never_overwrites_current_state() {
        let (root, legacy, current) = sibling_dirs("keep");
        std::fs::create_dir_all(&current).unwrap();
        std::fs::write(legacy.join("krira_iptv.json"), "[{\"id\":\"old\"}]").unwrap();
        std::fs::write(current.join("vertex_iptv.json"), "[]").unwrap();
        migrate_legacy_state(&current);
        assert_eq!(
            std::fs::read_to_string(current.join("vertex_iptv.json")).unwrap(),
            "[]"
        );
        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn migration_is_noop_without_legacy_dir() {
        let root = std::env::temp_dir().join("vertex-migrate-test-none");
        let _ = std::fs::remove_dir_all(&root);
        let current = root.join(APP_IDENTIFIER);
        migrate_legacy_state(&current);
        assert!(!current.join("vertex_iptv.json").exists());
        assert!(!current.join("vertex_device.json").exists());
        let _ = std::fs::remove_dir_all(&root);
    }
}
