//! IPTV playlists (v0.3.3): user-imported M3U + Xtream Codes sources.
//!
//! Modelled on the iptvnator reference (`scratch-probe/IPTVNATOR-REFERENCE.md`,
//! MIT) — playlist/channel shapes, the Xtream `player_api.php` actions and
//! the `{server}/live/{u}/{p}/{id}.{ext}` URL patterns — adapted to this
//! app's Tauri + Rust + vanilla-JS stack. The Televizo form fields the
//! user asked for that iptvnator does NOT have (update interval, per-
//! playlist stream type, archive duration, "use default User-Agent",
//! "turn on playlist", "load EPG", "use all program guides") are stored
//! here as first-class playlist fields.
//!
//! Storage: playlist metadata + Xtream credentials live in
//! `vertex_iptv.json` in the app-data dir (same trust level as the
//! app's existing `vertex_device.json` — device ids + tv_link pass).
//! Before the v0.4.0 rename the file was `krira_iptv.json` under the
//! old app identifier; `main.rs` copies it across on first launch and
//! `load_playlists` still reads the legacy name as a fallback.
//! Three free public sports playlists ship as presets ("Free IPTV",
//! "Streamline Sports", "FreeSports" — see `SPORTS_PRESETS`): a
//! fresh install seeds all three once, and existing users get the
//! two newer ones appended exactly once on upgrade
//! (`ensure_preset_seeds`). Presets are ordinary M3U playlists
//! afterwards (refresh / on-off / edit / delete / browse / play).
//! Deleting one never auto-reseeds; the IPTV page offers a manual
//! restore row for each missing preset (`iptv_missing_presets` /
//! `iptv_restore_preset`, matched by URL, not name).
//!
//! Playlists are editable (`iptv_update_m3u` / `iptv_update_xtream`):
//! the same forms as add, prefilled from the public view, re-validated
//! like add on a trial copy so a failed edit never corrupts the
//! stored playlist. The Xtream password field starts blank — blank
//! keeps the stored password, filled replaces it — because the stored
//! password never reaches the frontend in the first place.
//!
//! Channel lists are fetched fresh on open/refresh and kept in the
//! in-memory catalog cache in `AppState`; the loaded catalog per
//! playlist is also persisted **encrypted at rest** (`last_good.rs`,
//! one file per playlist with a `.bak` mirror, deleted with the
//! playlist), so a refresh failure — or a restart, including for
//! pasted-text M3U playlists whose catalog is the only copy —
//! still shows and plays the last-good channels, marked stale.
//! Never-delete (ported from Android): a refresh UNIONS over the
//! loaded catalog (fresh first, old items whose link vanished
//! appended), so a partial/empty/error refresh never shrinks it;
//! only the user's manual playlist delete removes a catalog.
//! Plaintext channel lists are never written. Passwords are never logged and
//! never appear in an error message: network errors are sanitised
//! (`net_err`) because a reqwest error Display can embed the request
//! URL, which for Xtream carries the password in its query string.
//! The frontend never receives a password or a stream URL — playback
//! goes through `iptv_resolve_channel`, which registers a loopback
//! proxy session exactly like `resolve_channel` does.
//!
//! Catch-up (Xtream `tv_archive` channels), per-item latency badges
//! and global search across imported playlists live at the end of
//! this module: past programmes via `get_simple_data_table`
//! (fallback `get_short_epg`), playback via the panel timeshift
//! URL through the same proxy, latency via bare TCP connects (no
//! stream GET, so no Xtream connection slot is consumed), and
//! search over the in-memory catalogs only.

use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::Arc;
use tauri::{Emitter, Manager, State};

use crate::feeds::now_secs;
use crate::hls::{self, StreamKind};

/// Default Xtream User-Agent (iptvnator's `XTREAM_CLIENT_USER_AGENT`):
/// panels behind a WAF challenge generic/browser UAs, so a per-playlist
/// override wins over the browser UA, and this VLC UA is the default.
pub const XTREAM_DEFAULT_UA: &str = "VLC/3.0.18 LibVLC/3.0.18";

const IPTV_FILE: &str = "vertex_iptv.json";
/// Pre-rename (v0.3.3 and earlier) playlist file name. Read as a
/// fallback when `vertex_iptv.json` is absent; never written.
const LEGACY_IPTV_FILE: &str = "krira_iptv.json";
/// Catalog cache TTL (seconds): a browse within an hour of a fetch
/// reuses the in-memory catalog instead of re-calling the API.
const CATALOG_TTL_SECS: u64 = 3600;

fn default_true() -> bool {
    true
}

pub fn new_uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

// ---------------------------------------------------------------------------
// Stored model
// ---------------------------------------------------------------------------

/// One saved playlist. `url` is the M3U URL (kind `m3u`) or the Xtream
/// server URL (kind `xtream`). `password` is stored in the app-data
/// file only — it is stripped by `to_public()` before anything
/// reaches the frontend.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IptvPlaylist {
    pub id: String,
    /// "m3u" | "xtream".
    pub kind: String,
    pub title: String,
    pub url: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub username: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub password: String,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default = "default_true")]
    pub use_default_ua: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub user_agent: String,
    /// "daily" | "3days" | "weekly" | "monthly" | "never".
    #[serde(default)]
    pub update_interval: String,
    #[serde(default = "default_true")]
    pub enable_channels: bool,
    #[serde(default = "default_true")]
    pub enable_movies: bool,
    #[serde(default = "default_true")]
    pub enable_series: bool,
    /// "ts" | "m3u8" — the extension used for Xtream live URLs.
    #[serde(default)]
    pub stream_type: String,
    /// "auto" | days ("1" | "3" | "7" | "14" | "30").
    #[serde(default)]
    pub archive_duration: String,
    #[serde(default = "default_true")]
    pub load_epg: bool,
    #[serde(default = "default_true")]
    pub use_all_guides: bool,
    #[serde(default)]
    pub count: usize,
    #[serde(default)]
    pub movie_count: usize,
    #[serde(default)]
    pub series_count: usize,
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub created_at: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub expires_at: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub status: Option<String>,
    #[serde(default)]
    pub epg_urls: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub server_timezone: Option<String>,
    #[serde(default)]
    pub allowed_formats: Vec<String>,
}

/// The playlist as the frontend sees it: identical to the stored form
/// except the password is always empty (the frontend never needs it —
/// resolve happens server-side with the stored credentials).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IptvPlaylistView {
    pub id: String,
    pub kind: String,
    pub title: String,
    pub url: String,
    pub username: String,
    pub enabled: bool,
    pub use_default_ua: bool,
    pub user_agent: String,
    pub update_interval: String,
    pub enable_channels: bool,
    pub enable_movies: bool,
    pub enable_series: bool,
    pub stream_type: String,
    pub archive_duration: String,
    pub load_epg: bool,
    pub use_all_guides: bool,
    pub count: usize,
    pub movie_count: usize,
    pub series_count: usize,
    pub updated_at: u64,
    pub created_at: u64,
    pub expires_at: Option<u64>,
    pub status: Option<String>,
    pub epg_urls: Vec<String>,
    pub server_timezone: Option<String>,
    pub allowed_formats: Vec<String>,
    /// The sports-preset key (`SPORTS_PRESETS`) this playlist is, if
    /// any — matched by URL (see `playlist_preset_key`) so a
    /// user-renamed copy still counts. Computed here so the preset
    /// list and its URL normalisation live in one place.
    #[serde(default)]
    pub preset_key: Option<String>,
    /// True only on a refresh response that fell back to the
    /// last-good catalog because the refetch failed (additive;
    /// older frontends ignore it).
    #[serde(default)]
    pub stale: bool,
}

impl IptvPlaylist {
    pub fn to_public(&self) -> IptvPlaylistView {
        IptvPlaylistView {
            id: self.id.clone(),
            kind: self.kind.clone(),
            title: self.title.clone(),
            url: self.url.clone(),
            username: self.username.clone(),
            enabled: self.enabled,
            use_default_ua: self.use_default_ua,
            user_agent: self.user_agent.clone(),
            update_interval: self.update_interval.clone(),
            enable_channels: self.enable_channels,
            enable_movies: self.enable_movies,
            enable_series: self.enable_series,
            stream_type: self.stream_type.clone(),
            archive_duration: self.archive_duration.clone(),
            load_epg: self.load_epg,
            use_all_guides: self.use_all_guides,
            count: self.count,
            movie_count: self.movie_count,
            series_count: self.series_count,
            updated_at: self.updated_at,
            created_at: self.created_at,
            expires_at: self.expires_at,
            status: self.status.clone(),
            epg_urls: self.epg_urls.clone(),
            server_timezone: self.server_timezone.clone(),
            allowed_formats: self.allowed_formats.clone(),
            preset_key: playlist_preset_key(self).map(str::to_string),
            stale: false,
        }
    }
}

/// One channel / movie / series item. In memory, plus inside the
/// encrypted last-good catalog on disk (see the module docs).
/// `url` is the direct stream URL for M3U entries; for Xtream entries
/// it is empty and the URL is built at resolve time from `stream_id`
/// + the playlist's stream type (or `direct_source` when set).
#[derive(Debug, Clone)]
pub struct IptvChannel {
    pub id: String,
    pub name: String,
    pub logo: String,
    pub group: String,
    pub url: String,
    pub user_agent: String,
    pub referrer: String,
    pub stream_id: Option<i64>,
    pub epg_id: String,
    pub container_ext: String,
    pub direct_source: String,
    /// "live" | "movie" | "series".
    pub kind: String,
    /// Xtream `tv_archive`: the panel keeps a catch-up archive for
    /// this channel. Always false for M3U / movie / series items
    /// (catch-up is an Xtream live feature here).
    pub has_archive: bool,
    /// Xtream `tv_archive_duration`, in days. 0 = the panel did not
    /// say (either no archive, or an archive of unknown depth — the
    /// playlist's archive-duration setting / the panel's own EPG
    /// retention then decides what `iptv_catchup_programs` returns).
    pub archive_days: u32,
}

/// The frontend's view of one item: no stream URL (resolve is
/// server-side), just identity + display fields. The archive fields
/// are camelCase (`hasArchive` / `archiveDays`) per the catch-up
/// contract; the older fields keep their snake_case wire names.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IptvChannelView {
    pub id: String,
    pub name: String,
    pub logo: String,
    pub group: String,
    pub epg_id: String,
    pub kind: String,
    #[serde(default, rename = "hasArchive")]
    pub has_archive: bool,
    #[serde(default, rename = "archiveDays")]
    pub archive_days: u32,
}

/// One EPG programme (Xtream `get_short_epg`): now/next for a channel.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EpgProgram {
    pub title: String,
    pub description: String,
    pub start: String,
    pub end: String,
    pub start_timestamp: i64,
    pub end_timestamp: i64,
}

/// One series episode (from `get_series_info`).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SeriesEpisode {
    pub id: String,
    pub title: String,
    pub season: i64,
    pub episode: i64,
    pub container_ext: String,
}

/// A playlist's whole fetched catalog (memory cache + encrypted
/// last-good copy on disk).
#[derive(Debug, Clone, Default)]
pub struct IptvCatalog {
    pub channels: Vec<IptvChannel>,
    pub movies: Vec<IptvChannel>,
    pub series: Vec<IptvChannel>,
}

// ---------------------------------------------------------------------------
// Storage (playlists only — channels stay in memory)
// ---------------------------------------------------------------------------

pub fn iptv_file(cache_dir: &Path) -> std::path::PathBuf {
    cache_dir.join(IPTV_FILE)
}

pub fn load_playlists(cache_dir: &Path) -> Vec<IptvPlaylist> {
    // Current name first, then its `.bak` mirror (main corrupt or
    // truncated), then the pre-rename name as a read-only fallback
    // (main.rs normally copies it across on first launch, but a legacy
    // file dropped into the new app-data dir by hand still loads).
    for name in [IPTV_FILE, "vertex_iptv.json.bak", LEGACY_IPTV_FILE] {
        if let Ok(text) = std::fs::read_to_string(cache_dir.join(name)) {
            if let Ok(list) = serde_json::from_str::<Vec<IptvPlaylist>>(&text) {
                return list;
            }
        }
    }
    Vec::new()
}

/// Strict load for writers that must never overwrite a corrupt
/// stored file (backup import): missing is an empty list, corrupt
/// (main and `.bak` both unreadable) refuses.
pub(crate) fn load_playlists_for_write(cache_dir: &Path) -> Result<Vec<IptvPlaylist>, String> {
    match load_playlists_strict(cache_dir) {
        PlaylistLoad::Ok(list) => Ok(list),
        PlaylistLoad::Missing => Ok(Vec::new()),
        PlaylistLoad::Corrupt => {
            Err("your saved playlists could not be read, so nothing was changed".to_string())
        }
    }
}

pub fn save_playlists(cache_dir: &Path, playlists: &[IptvPlaylist]) {
    let _ = save_playlists_checked(cache_dir, playlists);
}

/// `save_playlists` that reports whether the file was actually
/// written. Seed/restore paths use it so an unwritable app-data dir
/// never leaves a "done" flag behind for work that did not happen.
pub(crate) fn save_playlists_checked(cache_dir: &Path, playlists: &[IptvPlaylist]) -> bool {
    if std::fs::create_dir_all(cache_dir).is_err() {
        return false;
    }
    // Atomic + owner-only: the file carries Xtream passwords, and
    // a crash mid-write must not truncate the playlist definitions.
    match serde_json::to_string(playlists) {
        Ok(text) => {
            let landed =
                crate::last_good::atomic_write_restricted(&iptv_file(cache_dir), text.as_bytes())
                    .is_ok();
            if landed {
                // `.bak` mirror of the just-saved good state.
                let _ = crate::last_good::atomic_write_restricted(
                    &cache_dir.join("vertex_iptv.json.bak"),
                    text.as_bytes(),
                );
            }
            landed
        }
        Err(_) => false,
    }
}

/// Strict playlist load for seed/restore: distinguishes "no state
/// file yet" from "state file exists but cannot be read or parsed".
/// `load_playlists` collapses both to an empty list, which is fine
/// for display but must never be written back over a corrupt file —
/// the user's stored playlists (credentials included) would be lost.
pub(crate) enum PlaylistLoad {
    Missing,
    Corrupt,
    Ok(Vec<IptvPlaylist>),
}

pub(crate) fn load_playlists_strict(cache_dir: &Path) -> PlaylistLoad {
    let mut saw_corrupt = false;
    for name in [IPTV_FILE, "vertex_iptv.json.bak", LEGACY_IPTV_FILE] {
        match std::fs::read_to_string(cache_dir.join(name)) {
            Ok(text) => {
                if let Ok(list) = serde_json::from_str::<Vec<IptvPlaylist>>(&text) {
                    return PlaylistLoad::Ok(list);
                }
                // Corrupt main file: fall through to the `.bak`
                // mirror before declaring the state corrupt.
                saw_corrupt = true;
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => continue,
            // Exists but unreadable (permissions, IO): treat like
            // corrupt — never overwrite what we could not read.
            Err(_) => saw_corrupt = true,
        }
    }
    if saw_corrupt {
        PlaylistLoad::Corrupt
    } else {
        PlaylistLoad::Missing
    }
}

// ---------------------------------------------------------------------------
// Sports playlist presets (seeded once, restorable)
// ---------------------------------------------------------------------------

/// One built-in free sports playlist preset. This table is the
/// single source of truth: seeding, the one-time upgrade append,
/// the IPTV page's restore rows (`iptv_missing_presets`) and
/// `iptv_restore_preset` all read it, so the frontend never
/// hard-codes a preset name or URL. A preset is an ordinary M3U
/// playlist once added — no UI special-casing anywhere: it is
/// listed, refreshed, browsed, played, edited and deleted like any
/// other M3U playlist.
pub(crate) struct SportsPreset {
    /// Stable id the frontend passes back to `iptv_restore_preset`.
    pub key: &'static str,
    pub title: &'static str,
    pub url: &'static str,
    /// Restore-row explanation shown while the preset is missing.
    pub description: &'static str,
}

/// The original seeded playlist's name (v0.4.0).
pub const FREE_IPTV_TITLE: &str = "Free IPTV";
/// iptv-org's public sports playlist (github.com/iptv-org/iptv,
/// published in its PLAYLISTS.md). Chosen over the full index.m3u
/// (measured 2026-12-04: ~11,466 channels / 2.64 MB / 192 groups vs
/// ~523 channels / 134 KB here): this is a sports app, the small file
/// seeds and refreshes fast even on a slow connection, and the
/// channel browser stays browsable (the index's biggest group alone
/// renders ~2,700 cards). The `#EXTM3U` header's XMLTV URL is stored
/// in `epg_urls` on first fetch, like any M3U playlist.
const FREE_IPTV_URL: &str = "https://iptv-org.github.io/iptv/categories/sports.m3u";

pub(crate) const SPORTS_PRESETS: &[SportsPreset] = &[
    SportsPreset {
        key: "free-iptv",
        title: FREE_IPTV_TITLE,
        url: FREE_IPTV_URL,
        description: "The free public sports playlist that came with VertexTV is not in your playlists. Restore it to browse its channels again.",
    },
    SportsPreset {
        key: "streamline-sports",
        title: "Streamline Sports",
        // Streamline IPTV's sports category (jsDelivr mirror of the
        // GitHub dist branch). The #EXTM3U header carries an XMLTV
        // EPG URL, stored in `epg_urls` on first fetch.
        url: "https://cdn.jsdelivr.net/gh/streamline-iptv/iptv-playlists@dist/categories/sports.m3u",
        description: "A free public sports playlist that came with VertexTV is not in your playlists. Restore it to browse its channels again.",
    },
    SportsPreset {
        key: "freesports",
        title: "FreeSports",
        // FreeSports-IPTV's curated free/FAST sports list.
        url: "https://raw.githubusercontent.com/ayaannm2007/FreeSports-IPTV/main/FreeSports.m3u",
        description: "A free public sports playlist that came with VertexTV is not in your playlists. Restore it to browse its channels again.",
    },
];

/// Seed-once flag for the original Free IPTV seed (v0.4.0), a
/// sidecar next to `vertex_iptv.json` rather than a wrapper around
/// it: the playlist file keeps its bare-array format, so existing
/// files (and older app versions) read it unchanged, and the flag
/// survives the user deleting every playlist. Existence is what
/// counts — a corrupt flag file still means "already seeded",
/// never a surprise re-seed.
const SEED_FILE: &str = "vertex_iptv_seed.json";
/// Seed-once flag for the one-time append of the newer sports
/// presets (Streamline Sports + FreeSports) to existing installs.
/// Separate from `SEED_FILE` so an existing user who deleted Free
/// IPTV gets the two new presets once, without Free IPTV coming
/// back; deleting any preset afterwards is permanent.
const SPORTS_PRESETS_SEED_FILE: &str = "vertex_sports_presets_seed.json";

/// What `ensure_preset_seeds` decided to do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum SeedAction {
    /// Fresh install: all presets were seeded.
    Seed,
    /// Existing install: this many newer presets were appended.
    AppendPresets(usize),
    /// Nothing to add: only the seeded flag(s) were recorded.
    MarkOnly,
    /// Flags already present (or state unreadable/unwritable):
    /// nothing was changed.
    Nothing,
}

/// The preset playlist, field-for-field like `iptv_add_m3u` creates:
/// enabled, channels on, movies/series off, EPG loading on, daily
/// update. `updated_at: 0` + `count: 0` means "never fetched": the
/// first playlist-list open auto-refreshes it (`refresh_due`), which
/// fills the channel count and the header EPG URLs. If that fetch
/// fails (offline first launch) the entry simply stays at 0 channels
/// until a later open/refresh succeeds — no retry loop, no crash.
fn preset_playlist(preset: &SportsPreset, now: u64) -> IptvPlaylist {
    IptvPlaylist {
        id: new_uuid(),
        kind: "m3u".to_string(),
        title: preset.title.to_string(),
        url: preset.url.to_string(),
        username: String::new(),
        password: String::new(),
        enabled: true,
        use_default_ua: true,
        user_agent: String::new(),
        update_interval: "daily".to_string(),
        enable_channels: true,
        enable_movies: false,
        enable_series: false,
        stream_type: "m3u8".to_string(),
        archive_duration: "auto".to_string(),
        load_epg: true,
        use_all_guides: true,
        count: 0,
        movie_count: 0,
        series_count: 0,
        updated_at: 0,
        created_at: now,
        expires_at: None,
        status: None,
        epg_urls: Vec::new(),
        server_timezone: None,
        allowed_formats: Vec::new(),
    }
}

/// Record a seed-once flag; reports whether it was written. A
/// failed flag write is safe: the next launch re-runs the seed
/// decision and URL de-duplication prevents duplicates.
fn write_seed_flag(cache_dir: &Path, file: &str, body: String) -> bool {
    if std::fs::create_dir_all(cache_dir).is_err() {
        return false;
    }
    std::fs::write(cache_dir.join(file), body).is_ok()
}

/// Seed the sports presets exactly once, at startup (called from
/// `main` after the legacy-state migration). `had_prior_state` is
/// main's pre-migration check (a current or legacy-sibling playlist
/// file existed).
///
/// - Fresh install (no flags, no playlists, no prior state): all
///   three presets are seeded.
/// - Existing install (prior state or playlists, newer-presets flag
///   unset): Streamline Sports + FreeSports are appended once, in
///   preset order, skipping any already present by normalised URL
///   (any name counts). Existing entries and their order are
///   untouched. Free IPTV is NOT re-added here — an existing user
///   who deleted it keeps it deleted (manual restore only).
/// - Afterwards both flags are set and deleting a preset is
///   permanent.
///
/// A corrupt/unparseable playlist file is never overwritten and no
/// flag is recorded, so a later launch (after the user repairs the
/// file) can still seed. An unwritable app-data dir likewise leaves
/// flags unset rather than claiming work that did not happen. The
/// playlists are saved before the flags: a crash in between is
/// healed by URL de-duplication on the next launch.
pub(crate) fn ensure_preset_seeds(cache_dir: &Path, had_prior_state: bool) -> SeedAction {
    let free_flag = cache_dir.join(SEED_FILE).exists();
    let sports_flag = cache_dir.join(SPORTS_PRESETS_SEED_FILE).exists();
    if free_flag && sports_flag {
        return SeedAction::Nothing;
    }
    let mut playlists = match load_playlists_strict(cache_dir) {
        PlaylistLoad::Ok(list) => list,
        PlaylistLoad::Missing => Vec::new(),
        PlaylistLoad::Corrupt => return SeedAction::Nothing,
    };
    let prior = had_prior_state
        || iptv_file(cache_dir).exists()
        || cache_dir.join(LEGACY_IPTV_FILE).exists()
        || !playlists.is_empty();
    let now = now_secs();
    if !free_flag && !sports_flag && playlists.is_empty() && !prior {
        // Genuinely fresh install: seed every preset.
        let seeded: Vec<IptvPlaylist> = SPORTS_PRESETS
            .iter()
            .map(|p| preset_playlist(p, now))
            .collect();
        if !save_playlists_checked(cache_dir, &seeded) {
            return SeedAction::Nothing;
        }
        write_seed_flag(
            cache_dir,
            SEED_FILE,
            format!("{{\"free_iptv_seeded\":true,\"seeded_at\":{now}}}"),
        );
        write_seed_flag(
            cache_dir,
            SPORTS_PRESETS_SEED_FILE,
            format!("{{\"sports_presets_seeded\":true,\"seeded_at\":{now}}}"),
        );
        return SeedAction::Seed;
    }
    if playlists.is_empty()
        && prior
        && !iptv_file(cache_dir).exists()
        && !cache_dir.join(LEGACY_IPTV_FILE).exists()
    {
        // Prior state exists somewhere else (legacy sibling dir) but
        // migration has not copied it into this dir yet. Creating a
        // playlist file here would block that migration and hide the
        // user's playlists, so do nothing — no flags either, so the
        // append still happens on the first launch after migration.
        return SeedAction::Nothing;
    }
    // Existing install: append the newer presets once. (A user who
    // never touched IPTV before the Free IPTV seed existed and has
    // no state file at all takes the fresh path above instead.)
    let mut added = 0usize;
    if !sports_flag {
        for preset in &SPORTS_PRESETS[1..] {
            if find_preset(&playlists, preset).is_none() {
                playlists.push(preset_playlist(preset, now));
                added += 1;
            }
        }
    }
    if added > 0 && !save_playlists_checked(cache_dir, &playlists) {
        // Unwritable app-data: leave flags unset so a later launch
        // can try again; nothing was changed on disk.
        return SeedAction::Nothing;
    }
    if !free_flag {
        write_seed_flag(
            cache_dir,
            SEED_FILE,
            format!("{{\"free_iptv_seeded\":true,\"seeded_at\":{now}}}"),
        );
    }
    if !sports_flag {
        write_seed_flag(
            cache_dir,
            SPORTS_PRESETS_SEED_FILE,
            format!("{{\"sports_presets_seeded\":true,\"seeded_at\":{now}}}"),
        );
    }
    if added > 0 {
        SeedAction::AppendPresets(added)
    } else {
        SeedAction::MarkOnly
    }
}

/// Normalise a playlist URL for identity comparison (only used to
/// recognise preset playlists, never for fetching).
/// Trimmed; scheme and host lowercased (both case-insensitive); a
/// default port (`:443` https, `:80` http) dropped; trailing `/`s
/// on the path stripped; any `#fragment` dropped. The path and
/// query keep their case (paths are case-sensitive), and http vs
/// https stay distinct — a manually added http copy is a different
/// entry the user chose, so restore still offers the https one.
fn normalize_playlist_url(raw: &str) -> String {
    let s = raw.trim();
    let s = s.split('#').next().unwrap_or(s);
    let Some((scheme, rest)) = s.split_once("://") else {
        return s.trim_end_matches('/').to_string();
    };
    let scheme = scheme.to_ascii_lowercase();
    let authority_end = rest.find(['/', '?']).unwrap_or(rest.len());
    let (authority, path_query) = rest.split_at(authority_end);
    let mut authority = authority.to_ascii_lowercase();
    let default_port = match scheme.as_str() {
        "https" => Some(":443"),
        "http" => Some(":80"),
        _ => None,
    };
    if let Some(port) = default_port {
        if let Some(stripped) = authority.strip_suffix(port) {
            authority = stripped.to_string();
        }
    }
    let (path, query) = match path_query.split_once('?') {
        Some((p, q)) => (p, Some(q)),
        None => (path_query, None),
    };
    let path = path.trim_end_matches('/');
    match query {
        Some(q) => format!("{scheme}://{authority}{path}?{q}"),
        None => format!("{scheme}://{authority}{path}"),
    }
}

/// The preset this playlist is, if any. Matched by normalised URL
/// on an M3U playlist — never by name, so renaming a preset (or
/// re-adding the same URL under another name) still counts as
/// present and seeding/restore never duplicate it, while a playlist
/// merely *named* like a preset with a different URL does not
/// block restore.
fn playlist_preset_key(pl: &IptvPlaylist) -> Option<&'static str> {
    if pl.kind != "m3u" {
        return None;
    }
    let url = normalize_playlist_url(&pl.url);
    SPORTS_PRESETS
        .iter()
        .find(|preset| normalize_playlist_url(preset.url) == url)
        .map(|preset| preset.key)
}

fn preset_by_key(key: &str) -> Option<&'static SportsPreset> {
    SPORTS_PRESETS.iter().find(|preset| preset.key == key)
}

/// The existing copy of a preset, if any (see above).
fn find_preset<'a>(
    playlists: &'a [IptvPlaylist],
    preset: &SportsPreset,
) -> Option<&'a IptvPlaylist> {
    playlists
        .iter()
        .find(|pl| playlist_preset_key(pl) == Some(preset.key))
}

/// Presets with no playlist present, in preset order — what the
/// IPTV page offers restore rows for.
fn missing_presets(playlists: &[IptvPlaylist]) -> Vec<&'static SportsPreset> {
    SPORTS_PRESETS
        .iter()
        .filter(|preset| find_preset(playlists, preset).is_none())
        .collect()
}

/// A missing preset as the frontend sees it (restore row content).
#[derive(Debug, Clone, Serialize)]
pub struct PresetView {
    pub key: String,
    pub title: String,
    pub description: String,
}

/// Seconds for an update-interval value; `None` = never auto-refresh.
pub fn update_interval_secs(interval: &str) -> Option<u64> {
    match interval {
        "daily" => Some(86_400),
        "3days" => Some(3 * 86_400),
        "weekly" => Some(7 * 86_400),
        "monthly" => Some(30 * 86_400),
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested)
// ---------------------------------------------------------------------------

/// Sanitise a network error for display: reqwest's error Display can
/// embed the request URL, and Xtream URLs carry the password in the
/// query string — so the message is reduced to the status (when
/// known) and never includes the URL or the underlying text.
fn net_err(e: &reqwest::Error) -> String {
    if let Some(status) = e.status() {
        format!("request failed (HTTP {status})")
    } else if e.is_timeout() {
        "request timed out".to_string()
    } else if e.is_connect() {
        "could not reach the server".to_string()
    } else {
        "request failed".to_string()
    }
}

/// Normalise an Xtream server address (iptvnator
/// `normalizeXtreamServerUrl`): trim, default to http:// when no
/// scheme is given, strip a trailing `/`, strip a trailing
/// `/player_api.php` | `/panel_api.php` | `/get.php` so the client can
/// safely append `/player_api.php`. Provider subpaths are preserved.
pub fn normalize_xtream_server(raw: &str) -> String {
    let mut s = raw.trim().to_string();
    if s.is_empty() {
        return s;
    }
    let lower = s.to_ascii_lowercase();
    if !lower.starts_with("http://") && !lower.starts_with("https://") {
        s = format!("http://{s}");
    }
    loop {
        let trimmed = s.trim_end_matches('/');
        let low = trimmed.to_ascii_lowercase();
        let mut cut = None;
        for suffix in ["/player_api.php", "/panel_api.php", "/get.php"] {
            if low.ends_with(suffix) {
                cut = Some(trimmed.len() - suffix.len());
                break;
            }
        }
        match cut {
            Some(n) => s = trimmed[..n].to_string(),
            None => {
                s = trimmed.to_string();
                break;
            }
        }
    }
    s
}

fn enc(s: &str) -> String {
    url::form_urlencoded::byte_serialize(s.as_bytes()).collect()
}

/// One Xtream API URL: `GET {server}/player_api.php?action=…&username=…&password=…`
/// plus optional extra `key=value` params (already encoded by the caller).
pub fn xtream_api_url(server: &str, action: &str, username: &str, password: &str) -> String {
    format!(
        "{server}/player_api.php?action={action}&username={}&password={}",
        enc(username),
        enc(password)
    )
}

/// The live-stream format for a playlist (iptvnator's `auto` rule):
/// `auto` → `m3u8` when the panel advertises it, else `ts` when
/// advertised, else the first advertised format, else `m3u8`. A manual
/// `ts`/`m3u8` is honoured when advertised and falls back to the first
/// advertised format when the panel disallows it.
pub fn resolve_xtream_format(allowed: &[String], wanted: &str) -> String {
    let has = |f: &str| allowed.iter().any(|a| a.eq_ignore_ascii_case(f));
    let wanted = wanted.to_ascii_lowercase();
    if wanted == "auto" || wanted.is_empty() {
        if has("m3u8") {
            return "m3u8".to_string();
        }
        if has("ts") {
            return "ts".to_string();
        }
        if let Some(first) = allowed.first() {
            return first.to_ascii_lowercase();
        }
        return "m3u8".to_string();
    }
    if wanted == "ts" || wanted == "m3u8" {
        if has(&wanted) {
            return wanted;
        }
        if let Some(first) = allowed.first() {
            return first.to_ascii_lowercase();
        }
        return wanted;
    }
    wanted
}

/// Live stream URL: `{server}/live/{u}/{p}/{id}.{format}`.
pub fn xtream_live_url(
    server: &str,
    username: &str,
    password: &str,
    stream_id: i64,
    format: &str,
) -> String {
    format!(
        "{server}/live/{}/{}/{stream_id}.{format}",
        enc(username),
        enc(password)
    )
}

/// VOD URL: `{server}/movie/{u}/{p}/{id}.{containerExtension}`.
pub fn xtream_movie_url(
    server: &str,
    username: &str,
    password: &str,
    stream_id: i64,
    ext: &str,
) -> String {
    let ext = if ext.is_empty() { "mp4" } else { ext };
    format!(
        "{server}/movie/{}/{}/{stream_id}.{ext}",
        enc(username),
        enc(password)
    )
}

/// Series episode URL: `{server}/series/{u}/{p}/{episode_id}.{ext}`.
pub fn xtream_series_url(
    server: &str,
    username: &str,
    password: &str,
    episode_id: i64,
    ext: &str,
) -> String {
    let ext = if ext.is_empty() { "mp4" } else { ext };
    format!(
        "{server}/series/{}/{}/{episode_id}.{ext}",
        enc(username),
        enc(password)
    )
}

/// Xtream account info (from `get_account_info`).
#[derive(Debug, Clone, Default)]
pub struct XtreamAccount {
    pub auth: bool,
    pub status: String,
    pub exp_date: Option<u64>,
    /// Parsed for completeness (the panel echoes the login name);
    /// the app never displays it.
    #[allow(dead_code)]
    pub username: String,
    pub allowed_formats: Vec<String>,
    pub timezone: String,
    /// Parsed for completeness (reported but not enforced client-side,
    /// per iptvnator); the app never displays it.
    #[allow(dead_code)]
    pub max_connections: String,
}

fn json_i64(v: &serde_json::Value) -> Option<i64> {
    match v {
        serde_json::Value::Number(n) => n
            .as_i64()
            .or_else(|| n.as_f64().filter(|f| f.is_finite()).map(|f| f as i64)),
        serde_json::Value::String(s) => s
            .trim()
            .parse::<i64>()
            .ok()
            .or_else(|| s.trim().parse::<f64>().ok().map(|f| f as i64)),
        _ => None,
    }
}

/// Xtream `tv_archive` flag: panels send 1/0, "1"/"0" or a real
/// boolean; a few send "true"/"false". Anything unrecognised is
/// false — a channel must not grow a catch-up section the panel
/// cannot serve.
fn archive_flag(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Bool(b) => *b,
        serde_json::Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
        serde_json::Value::String(s) => {
            matches!(s.trim().to_ascii_lowercase().as_str(), "1" | "true" | "yes")
        }
        _ => false,
    }
}

fn json_bool(v: &serde_json::Value) -> bool {
    match v {
        serde_json::Value::Bool(b) => *b,
        serde_json::Value::Number(n) => n.as_i64().unwrap_or(0) != 0,
        serde_json::Value::String(s) => s.trim() != "0" && !s.trim().is_empty(),
        _ => false,
    }
}

/// Parse a `get_account_info` body. `exp_date` is unix seconds as a
/// string or a number; 0 / missing / invalid = no expiry.
pub fn parse_xtream_account(body: &str) -> Result<XtreamAccount, String> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| "server did not return a valid Xtream response".to_string())?;
    let user = value
        .get("user_info")
        .ok_or_else(|| "server response has no user_info — check the server address".to_string())?;
    let server = value.get("server_info");
    let exp_raw = user.get("exp_date").and_then(json_i64).unwrap_or(0);
    let exp_date = if exp_raw > 0 {
        Some(exp_raw as u64)
    } else {
        None
    };
    let allowed_formats = user
        .get("allowed_output_formats")
        .and_then(|v| v.as_array())
        .map(|a| {
            a.iter()
                .filter_map(|x| x.as_str().map(|s| s.to_string()))
                .collect()
        })
        .unwrap_or_default();
    Ok(XtreamAccount {
        auth: user.get("auth").map(json_bool).unwrap_or(false),
        status: user
            .get("status")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        exp_date,
        username: user
            .get("username")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        allowed_formats,
        timezone: server
            .and_then(|s| s.get("timezone"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string(),
        max_connections: user
            .get("max_connections")
            .map(|v| match v {
                serde_json::Value::String(s) => s.clone(),
                serde_json::Value::Number(n) => n.to_string(),
                _ => String::new(),
            })
            .unwrap_or_default(),
    })
}

/// Account status (iptvnator `resolveXtreamPortalStatus`): auth 0 →
/// `inactive`; a past positive `exp_date` → `expired` even when the
/// status text says active; otherwise the status text, lower-cased
/// (`active` when the panel says so, `unknown` when it says nothing).
pub fn xtream_account_status(acct: &XtreamAccount, now: u64) -> String {
    if !acct.auth {
        return "inactive".to_string();
    }
    if let Some(exp) = acct.exp_date {
        if exp < now {
            return "expired".to_string();
        }
    }
    let s = acct.status.trim().to_ascii_lowercase();
    if s.is_empty() {
        "active".to_string()
    } else {
        s
    }
}

fn cat_name(categories: &HashMap<String, String>, id: &serde_json::Value) -> String {
    let key = match id {
        serde_json::Value::String(s) => s.clone(),
        serde_json::Value::Number(n) => n.to_string(),
        _ => String::new(),
    };
    categories.get(&key).cloned().unwrap_or_default()
}

/// Parse an Xtream categories response (`get_*_categories`) into
/// (category_id, category_name) pairs. A non-array response is an
/// error — only a real empty array proves an empty catalog.
pub fn parse_xtream_categories(body: &str) -> Result<Vec<(String, String)>, String> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| "server did not return a valid catalog".to_string())?;
    let arr = value
        .as_array()
        .ok_or_else(|| "server did not return a valid catalog".to_string())?;
    Ok(arr
        .iter()
        .filter_map(|c| {
            let id = match c.get("category_id") {
                Some(serde_json::Value::String(s)) => s.clone(),
                Some(serde_json::Value::Number(n)) => n.to_string(),
                _ => return None,
            };
            let name = c
                .get("category_name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            Some((id, name))
        })
        .collect())
}

fn stream_id_of(v: &serde_json::Value) -> Option<i64> {
    v.get("stream_id").and_then(json_i64)
}

/// Parse an Xtream live-streams response (`get_live_streams`) into
/// channels, grouped by category name. `direct_source` (an absolute
/// URL) is kept verbatim for resolve, per iptvnator.
pub fn parse_xtream_live(
    body: &str,
    categories: &HashMap<String, String>,
) -> Result<Vec<IptvChannel>, String> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| "server did not return a valid catalog".to_string())?;
    let arr = value
        .as_array()
        .ok_or_else(|| "server did not return a valid catalog".to_string())?;
    let mut out = Vec::new();
    for item in arr {
        let Some(sid) = stream_id_of(item) else {
            continue;
        };
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if name.is_empty() {
            continue;
        }
        let group = item
            .get("category_id")
            .map(|c| cat_name(categories, c))
            .filter(|g| !g.is_empty())
            .unwrap_or_else(|| "All".to_string());
        out.push(IptvChannel {
            id: format!("live-{sid}"),
            name,
            logo: item
                .get("stream_icon")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            group,
            url: String::new(),
            user_agent: String::new(),
            referrer: String::new(),
            stream_id: Some(sid),
            epg_id: item
                .get("epg_channel_id")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            container_ext: String::new(),
            direct_source: item
                .get("direct_source")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            kind: "live".to_string(),
            has_archive: item.get("tv_archive").map(archive_flag).unwrap_or(false),
            archive_days: item
                .get("tv_archive_duration")
                .and_then(json_i64)
                .map(|d| d.clamp(0, 365) as u32)
                .unwrap_or(0),
        });
    }
    Ok(out)
}

/// Parse an Xtream VOD response (`get_vod_streams`) into movies.
pub fn parse_xtream_vod(
    body: &str,
    categories: &HashMap<String, String>,
) -> Result<Vec<IptvChannel>, String> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| "server did not return a valid catalog".to_string())?;
    let arr = value
        .as_array()
        .ok_or_else(|| "server did not return a valid catalog".to_string())?;
    let mut out = Vec::new();
    for item in arr {
        let Some(sid) = stream_id_of(item) else {
            continue;
        };
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if name.is_empty() {
            continue;
        }
        let group = item
            .get("category_id")
            .map(|c| cat_name(categories, c))
            .filter(|g| !g.is_empty())
            .unwrap_or_else(|| "Movies".to_string());
        out.push(IptvChannel {
            id: format!("movie-{sid}"),
            name,
            logo: item
                .get("stream_icon")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            group,
            url: String::new(),
            user_agent: String::new(),
            referrer: String::new(),
            stream_id: Some(sid),
            epg_id: String::new(),
            container_ext: item
                .get("container_extension")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            direct_source: item
                .get("direct_source")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            kind: "movie".to_string(),
            has_archive: false,
            archive_days: 0,
        });
    }
    Ok(out)
}

/// Parse an Xtream series response (`get_series`) into series rows.
/// Episodes come from `get_series_info` at play time, not here.
pub fn parse_xtream_series(
    body: &str,
    categories: &HashMap<String, String>,
) -> Result<Vec<IptvChannel>, String> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| "server did not return a valid catalog".to_string())?;
    let arr = value
        .as_array()
        .ok_or_else(|| "server did not return a valid catalog".to_string())?;
    let mut out = Vec::new();
    for item in arr {
        let Some(sid) = item.get("series_id").and_then(json_i64) else {
            continue;
        };
        let name = item
            .get("name")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if name.is_empty() {
            continue;
        }
        let group = item
            .get("category_id")
            .map(|c| cat_name(categories, c))
            .filter(|g| !g.is_empty())
            .unwrap_or_else(|| "Series".to_string());
        out.push(IptvChannel {
            id: format!("series-{sid}"),
            name,
            logo: item
                .get("cover")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            group,
            url: String::new(),
            user_agent: String::new(),
            referrer: String::new(),
            stream_id: Some(sid),
            epg_id: String::new(),
            container_ext: String::new(),
            direct_source: String::new(),
            kind: "series".to_string(),
            has_archive: false,
            archive_days: 0,
        });
    }
    Ok(out)
}

/// Parse a `get_series_info` body into playable episodes
/// (`seasons[].episodes[]` → id, title, season/episode, ext).
pub fn parse_series_episodes(body: &str) -> Result<Vec<SeriesEpisode>, String> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| "server did not return a valid series".to_string())?;
    let mut out = Vec::new();
    if let Some(seasons) = value.get("seasons").and_then(|v| v.as_array()) {
        for season in seasons {
            let season_no = season.get("season_number").and_then(json_i64).unwrap_or(0);
            if let Some(eps) = season.get("episodes").and_then(|v| v.as_array()) {
                for ep in eps {
                    let Some(id) = ep.get("id").and_then(json_i64) else {
                        continue;
                    };
                    let title = ep
                        .get("title")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string();
                    let ep_no = ep.get("episode_num").and_then(json_i64).unwrap_or(0);
                    out.push(SeriesEpisode {
                        id: format!("ep-{id}"),
                        title: if title.is_empty() {
                            format!("Episode {ep_no}")
                        } else {
                            title
                        },
                        season: season_no,
                        episode: ep_no,
                        container_ext: ep
                            .get("container_extension")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                    });
                }
            }
        }
    }
    // Flat `episodes` map form (some panels): {"episodes": {"1": [...]}}.
    if out.is_empty() {
        if let Some(eps) = value.get("episodes").and_then(|v| v.as_object()) {
            for (season_key, list) in eps {
                let season_no = season_key.parse::<i64>().unwrap_or(0);
                if let Some(list) = list.as_array() {
                    for ep in list {
                        let Some(id) = ep.get("id").and_then(json_i64) else {
                            continue;
                        };
                        out.push(SeriesEpisode {
                            id: format!("ep-{id}"),
                            title: ep
                                .get("title")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            season: season_no,
                            episode: ep.get("episode_num").and_then(json_i64).unwrap_or(0),
                            container_ext: ep
                                .get("container_extension")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                        });
                    }
                }
            }
        }
    }
    out.sort_by_key(|e| (e.season, e.episode));
    Ok(out)
}

/// Base64-decode an EPG title/description when it is base64, else
/// return the raw text (some panels send plain text).
fn epg_text(raw: &str) -> String {
    let clean: String = raw.chars().filter(|c| !c.is_whitespace()).collect();
    if !clean.is_empty()
        && clean.len().is_multiple_of(4)
        && clean
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '+' || c == '/' || c == '=')
    {
        if let Ok(bytes) = B64.decode(clean.as_bytes()) {
            if let Ok(s) = String::from_utf8(bytes) {
                if !s.trim().is_empty() {
                    return s;
                }
            }
        }
    }
    raw.to_string()
}

/// Parse a `get_short_epg` body (`{"epg_listings": [...]}`) into
/// programmes, sorted by start time.
pub fn parse_short_epg(body: &str) -> Result<Vec<EpgProgram>, String> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| "server did not return a valid guide".to_string())?;
    // Borrow the listings array instead of cloning it (a
    // get_simple_data_table body can carry hundreds of programmes).
    let empty: Vec<serde_json::Value> = Vec::new();
    let arr = value
        .get("epg_listings")
        .and_then(|v| v.as_array())
        .unwrap_or(&empty);
    Ok(epg_programs_from_listings(arr))
}

/// Map raw EPG listing objects to programmes (base64 title /
/// description decoded, empty titles dropped, sorted by start).
/// Shared by `get_short_epg` and the catch-up guide calls, whose
/// listing objects have the same shape.
fn epg_programs_from_listings(arr: &[serde_json::Value]) -> Vec<EpgProgram> {
    let mut out: Vec<EpgProgram> = arr
        .iter()
        .map(|p| EpgProgram {
            title: p
                .get("title")
                .and_then(|v| v.as_str())
                .map(epg_text)
                .unwrap_or_default(),
            description: p
                .get("description")
                .and_then(|v| v.as_str())
                .map(epg_text)
                .unwrap_or_default(),
            start: p
                .get("start")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            end: p
                .get("end")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string(),
            start_timestamp: p.get("start_timestamp").and_then(json_i64).unwrap_or(0),
            end_timestamp: p.get("end_timestamp").and_then(json_i64).unwrap_or(0),
        })
        .filter(|p| !p.title.is_empty())
        .collect();
    out.sort_by_key(|p| p.start_timestamp);
    out
}

// ---------------------------------------------------------------------------
// M3U parsing (playlist-level; richer than resolve.rs parse_m3u)
// ---------------------------------------------------------------------------

fn m3u_attr(line: &str, key: &str) -> String {
    let needle = format!("{key}=\"");
    let Some(start) = line.find(&needle) else {
        return String::new();
    };
    let rest = &line[start + needle.len()..];
    match rest.find('"') {
        Some(end) => rest[..end].to_string(),
        None => String::new(),
    }
}

/// Split a stream URL at the first `|` (iptvnator pipe params):
/// returns (clean URL, user-agent, referer). A `|` with no
/// recognised param is treated as data and kept in the URL.
fn split_pipe_params(url: &str) -> (String, String, String) {
    let Some((head, tail)) = url.split_once('|') else {
        return (url.to_string(), String::new(), String::new());
    };
    let mut ua = String::new();
    let mut referer = String::new();
    let mut known = false;
    for part in tail.split('&') {
        if let Some((k, v)) = part.split_once('=') {
            match k.trim().to_ascii_lowercase().as_str() {
                "user-agent" => {
                    ua = v.trim().to_string();
                    known = true;
                }
                "referer" | "referrer" => {
                    referer = v.trim().to_string();
                    known = true;
                }
                _ => {}
            }
        }
    }
    if known {
        (head.to_string(), ua, referer)
    } else {
        (url.to_string(), String::new(), String::new())
    }
}

/// Display name after the `#EXTINF:` attributes: the first comma
/// OUTSIDE double quotes. Attribute values (e.g. `http-user-agent=
/// "…(KHTML, like Gecko)…"`) contain commas, so a naive first-comma
/// split cuts the name out of the middle of a UA string.
fn extinf_display_name(rest: &str) -> String {
    let mut in_quotes = false;
    for (i, c) in rest.char_indices() {
        match c {
            '"' => in_quotes = !in_quotes,
            ',' if !in_quotes => return rest[i + 1..].trim().to_string(),
            _ => {}
        }
    }
    String::new()
}

/// Parse an M3U playlist into channels + the EPG URLs from its
/// `#EXTM3U` header (`x-tvg-url` / `url-tvg` / `tvg-url`). Rules follow
/// the iptvnator contract: `#EXTINF` attrs `tvg-id` / `tvg-name` /
/// `tvg-logo` / `group-title`, `http-user-agent` / `http-referrer`
/// attrs, `#EXTVLCOPT:http-user-agent` lines, pipe params; an entry
/// with no URL line is skipped (counted in the returned `skipped`)
/// instead of breaking the parse; `group-title` lists (`A;B`) group
/// under their first entry; a missing group becomes "Ungrouped".
pub fn parse_m3u_full(text: &str) -> (Vec<IptvChannel>, Vec<String>, usize) {
    let mut out: Vec<IptvChannel> = Vec::new();
    let mut epg_urls: Vec<String> = Vec::new();
    let mut skipped = 0usize;
    let mut pending: Option<IptvChannel> = None;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTM3U") {
            for key in ["x-tvg-url", "url-tvg", "tvg-url"] {
                let v = m3u_attr(rest, key);
                if !v.is_empty() {
                    for u in v.split(',') {
                        let u = u.trim().to_string();
                        if !u.is_empty() && !epg_urls.contains(&u) {
                            epg_urls.push(u);
                        }
                    }
                }
            }
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            // A previous entry with no URL line is dropped, not kept.
            if pending.is_some() {
                skipped += 1;
            }
            let name = extinf_display_name(rest);
            let tvg_name = m3u_attr(rest, "tvg-name");
            let group_raw = m3u_attr(rest, "group-title");
            let group = group_raw
                .split(';')
                .next()
                .map(|g| g.trim().to_string())
                .filter(|g| !g.is_empty())
                .unwrap_or_else(|| "Ungrouped".to_string());
            pending = Some(IptvChannel {
                id: m3u_attr(rest, "tvg-id"),
                name: if name.is_empty() { tvg_name } else { name },
                logo: m3u_attr(rest, "tvg-logo"),
                group,
                url: String::new(),
                user_agent: m3u_attr(rest, "http-user-agent"),
                referrer: m3u_attr(rest, "http-referrer"),
                stream_id: None,
                epg_id: m3u_attr(rest, "tvg-id"),
                container_ext: String::new(),
                direct_source: String::new(),
                kind: "live".to_string(),
                has_archive: false,
                archive_days: 0,
            });
        } else if let Some(rest) = line.strip_prefix("#EXTVLCOPT:") {
            // Applies to the pending entry (must come before its URL).
            if let Some(ch) = pending.as_mut() {
                if let Some(ua) = rest.strip_prefix("http-user-agent=") {
                    if ch.user_agent.is_empty() {
                        ch.user_agent = ua.trim().to_string();
                    }
                }
            }
        } else if line.starts_with('#') {
            continue;
        } else if let Some(mut ch) = pending.take() {
            let (url, ua, referer) = split_pipe_params(line);
            ch.url = url;
            if ch.user_agent.is_empty() {
                ch.user_agent = ua;
            }
            if ch.referrer.is_empty() {
                ch.referrer = referer;
            }
            if ch.id.is_empty() {
                ch.id = format!("ch-{}", out.len());
            }
            if ch.name.is_empty() {
                ch.name = ch.id.clone();
            }
            out.push(ch);
        }
    }
    if pending.is_some() {
        skipped += 1;
    }
    (out, epg_urls, skipped)
}

/// Group channels by category with counts, in first-seen order
/// (Televizo's "All channels N" + category rows). Groups are keyed by
/// `group`; "All channels" is the total, not a group.
pub fn group_channels(channels: &[IptvChannel]) -> Vec<(String, usize)> {
    let mut order: Vec<String> = Vec::new();
    let mut counts: HashMap<String, usize> = HashMap::new();
    for ch in channels {
        // Borrow the group name; only a first-seen group allocates
        // (a 10k-channel playlist used to clone every group string).
        let g: &str = if ch.group.is_empty() {
            "Ungrouped"
        } else {
            &ch.group
        };
        match counts.get_mut(g) {
            Some(n) => *n += 1,
            None => {
                order.push(g.to_string());
                counts.insert(g.to_string(), 1);
            }
        }
    }
    order
        .into_iter()
        .map(|g| {
            let n = counts.get(&g).copied().unwrap_or(0);
            (g, n)
        })
        .collect()
}

impl IptvChannel {
    pub fn to_view(&self) -> IptvChannelView {
        IptvChannelView {
            id: self.id.clone(),
            name: self.name.clone(),
            logo: self.logo.clone(),
            group: self.group.clone(),
            epg_id: self.epg_id.clone(),
            kind: self.kind.clone(),
            has_archive: self.has_archive,
            archive_days: self.archive_days,
        }
    }
}

// ---------------------------------------------------------------------------
// Fetch helpers (commands)
// ---------------------------------------------------------------------------

/// Effective User-Agent for a playlist's fetches: the default VLC UA
/// when "Use default User-Agent" is on (or no custom UA is set), else
/// the playlist's own UA.
fn playlist_ua(pl: &IptvPlaylist) -> String {
    if pl.use_default_ua || pl.user_agent.trim().is_empty() {
        XTREAM_DEFAULT_UA.to_string()
    } else {
        pl.user_agent.trim().to_string()
    }
}

async fn fetch_text(
    client: &reqwest::Client,
    url: &str,
    user_agent: &str,
) -> Result<String, String> {
    let resp = client
        .get(url)
        .header("User-Agent", user_agent)
        .timeout(std::time::Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| net_err(&e))?;
    let status = resp.status();
    if !status.is_success() {
        return Err(format!("server returned HTTP {status}"));
    }
    resp.text()
        .await
        .map_err(|_| "response could not be read".to_string())
}

/// Fetch + parse one M3U playlist's channels (used by add + refresh +
/// browse). The fetch goes through Rust (no CORS in the webview), with
/// the playlist's User-Agent.
async fn fetch_m3u_channels(
    client: &reqwest::Client,
    pl: &IptvPlaylist,
) -> Result<(Vec<IptvChannel>, Vec<String>, usize), String> {
    if pl.url.trim().is_empty() {
        return Err("playlist has no M3U URL".to_string());
    }
    let text = fetch_text(client, pl.url.trim(), &playlist_ua(pl)).await?;
    Ok(parse_m3u_full(&text))
}

/// Fetch one Xtream catalog set (live / VOD / series) for a playlist.
/// The three types are fetched concurrently (each type's categories
/// then streams stay sequential — the streams parse needs the
/// category names, and three in-flight API calls is a polite load
/// for a panel; these are `player_api.php` calls, not stream
/// connections, so no connection slot is consumed). Results are
/// still checked live -> movies -> series, so the error a user sees
/// for a given failure is the same as the old sequential import,
/// and a failed type is an error naming the type — a half-imported
/// playlist is never stored.
async fn fetch_xtream_catalog(
    client: &reqwest::Client,
    pl: &IptvPlaylist,
) -> Result<IptvCatalog, String> {
    let server = normalize_xtream_server(&pl.url);
    let ua = playlist_ua(pl);

    // One type's chain: categories, then streams parsed against them.
    // `cat_label` / `streams_label` name the type in errors, matching
    // the messages the sequential version produced exactly
    // ("live categories failed: …", "live streams failed: …",
    // "movies failed: …", "series failed: …").
    /// Parser for one catalog type's streams body, against its
    /// category-name map.
    type CatalogParser<T> = fn(&str, &HashMap<String, String>) -> Result<Vec<T>, String>;

    #[allow(clippy::too_many_arguments)] // one call per catalog type; a params struct would obscure it
    async fn fetch_type<T>(
        client: &reqwest::Client,
        server: &str,
        ua: &str,
        pl: &IptvPlaylist,
        categories_action: &str,
        streams_action: &str,
        cat_label: &str,
        streams_label: &str,
        parse: CatalogParser<T>,
    ) -> Result<Vec<T>, String> {
        let body = fetch_text(
            client,
            &xtream_api_url(server, categories_action, &pl.username, &pl.password),
            ua,
        )
        .await
        .map_err(|e| format!("{cat_label} failed: {e}"))?;
        let mut cats: HashMap<String, String> = HashMap::new();
        for (id, name) in
            parse_xtream_categories(&body).map_err(|e| format!("{cat_label} failed: {e}"))?
        {
            cats.insert(id, name);
        }
        let body = fetch_text(
            client,
            &xtream_api_url(server, streams_action, &pl.username, &pl.password),
            ua,
        )
        .await
        .map_err(|e| format!("{streams_label} failed: {e}"))?;
        parse(&body, &cats).map_err(|e| format!("{streams_label} failed: {e}"))
    }

    let live = async {
        if pl.enable_channels {
            Some(
                fetch_type(
                    client,
                    &server,
                    &ua,
                    pl,
                    "get_live_categories",
                    "get_live_streams",
                    "live categories",
                    "live streams",
                    parse_xtream_live,
                )
                .await,
            )
        } else {
            None
        }
    };
    let movies = async {
        if pl.enable_movies {
            Some(
                fetch_type(
                    client,
                    &server,
                    &ua,
                    pl,
                    "get_vod_categories",
                    "get_vod_streams",
                    "movies",
                    "movies",
                    parse_xtream_vod,
                )
                .await,
            )
        } else {
            None
        }
    };
    let series = async {
        if pl.enable_series {
            Some(
                fetch_type(
                    client,
                    &server,
                    &ua,
                    pl,
                    "get_series_categories",
                    "get_series",
                    "series",
                    "series",
                    parse_xtream_series,
                )
                .await,
            )
        } else {
            None
        }
    };
    let (live, movies, series) = tokio::join!(live, movies, series);
    // Checked in the old sequential order for stable error messages.
    Ok(IptvCatalog {
        channels: live.transpose()?.unwrap_or_default(),
        movies: movies.transpose()?.unwrap_or_default(),
        series: series.transpose()?.unwrap_or_default(),
    })
}

/// Per-type ceiling for a unioned catalog. Raised well past any real
/// playlist; when it is ever hit, appended last-good items (the tail)
/// trim first — fresh items are at the front and survive longest.
const MAX_CATALOG_ITEMS_PER_TYPE: usize = 100_000;

fn catalog_is_empty(catalog: &IptvCatalog) -> bool {
    catalog.channels.is_empty() && catalog.movies.is_empty() && catalog.series.is_empty()
}

/// Union one catalog list: fresh items first (fresh metadata/links
/// win), then every old item whose link is missing from the fresh
/// list, appended in old order. An old item is "missing" when its
/// stream URL / direct source is not among the fresh URLs, or — for
/// Xtream items, which carry no URL — when its id is not among the
/// fresh ids. A fresh item that lost its URL inherits the old URL
/// for the same id instead of duplicating the row. Appended items
/// whose id collides with a fresh id (M3U positional `ch-N` ids, a
/// reused Xtream id with a new URL) get a `#lastgood` id suffix so
/// resolve-by-id can still reach the old link. The list therefore
/// never shrinks on refresh; only the per-type cap trims, tail
/// (appended old items) first. Ported from Android `iptv.rs`.
fn union_catalog_list(old: Vec<IptvChannel>, mut new: Vec<IptvChannel>) -> Vec<IptvChannel> {
    let mut consumed: Vec<bool> = vec![false; old.len()];
    for item in new.iter_mut() {
        if !item.url.trim().is_empty() || item.id.is_empty() {
            continue;
        }
        if let Some((idx, prev)) = old.iter().enumerate().find(|(idx, prev)| {
            !consumed[*idx] && prev.id == item.id && !prev.url.trim().is_empty()
        }) {
            item.url = prev.url.clone();
            if item.user_agent.is_empty() {
                item.user_agent = prev.user_agent.clone();
            }
            if item.referrer.is_empty() {
                item.referrer = prev.referrer.clone();
            }
            if item.direct_source.is_empty() {
                item.direct_source = prev.direct_source.clone();
            }
            consumed[idx] = true;
        }
    }
    let mut seen_ids: HashSet<String> = new.iter().map(|c| c.id.clone()).collect();
    let mut seen_urls: HashSet<String> = HashSet::new();
    for item in &new {
        for url in [&item.url, &item.direct_source] {
            let url = url.trim();
            if !url.is_empty() {
                seen_urls.insert(url.to_string());
            }
        }
    }
    for (idx, prev) in old.into_iter().enumerate() {
        if consumed[idx] {
            continue;
        }
        let urls: Vec<String> = [&prev.url, &prev.direct_source]
            .iter()
            .map(|u| u.trim().to_string())
            .filter(|u| !u.is_empty())
            .collect();
        let missing = if !urls.is_empty() {
            urls.iter().all(|u| !seen_urls.contains(u))
        } else if !prev.id.is_empty() {
            !seen_ids.contains(&prev.id)
        } else {
            true
        };
        if !missing {
            continue;
        }
        let mut prev = prev;
        if !prev.id.is_empty() && seen_ids.contains(&prev.id) {
            let base = format!("{}#lastgood", prev.id);
            let mut candidate = base.clone();
            let mut n = 2;
            while seen_ids.contains(&candidate) {
                candidate = format!("{base}-{n}");
                n += 1;
            }
            prev.id = candidate;
        }
        seen_ids.insert(prev.id.clone());
        for url in urls {
            seen_urls.insert(url);
        }
        new.push(prev);
    }
    new.truncate(MAX_CATALOG_ITEMS_PER_TYPE);
    new
}

/// Merge a refreshed catalog over the last good one by UNION, per
/// type: fresh items first, old items whose id/URL vanished from
/// the refresh appended — a refresh can grow the catalog but never
/// shrink it, and an empty fresh type keeps its whole old list.
fn merge_catalog_keep_last_good(old: Option<IptvCatalog>, new: IptvCatalog) -> IptvCatalog {
    let Some(old) = old else {
        return new;
    };
    IptvCatalog {
        channels: union_catalog_list(old.channels, new.channels),
        movies: union_catalog_list(old.movies, new.movies),
        series: union_catalog_list(old.series, new.series),
    }
}

/// The currently loaded catalog for a playlist (memory, else the
/// encrypted last-good disk copy), cloned for a union merge.
fn cached_catalog_clone(state: &crate::AppState, id: &str) -> Option<IptvCatalog> {
    warm_catalog_from_disk(state, id);
    with_catalog(state, id, false, |c| c.clone())
}

fn cache_catalog(state: &crate::AppState, id: &str, catalog: IptvCatalog) -> Arc<IptvCatalog> {
    // Every successful catalog load lands here (add / edit /
    // refresh / background auto-refresh), so this is the one place
    // the encrypted last-good copy is written. The incoming catalog
    // is UNIONED over whatever is already loaded (memory or disk):
    // no caller can shrink a playlist's catalog, and an empty
    // catalog never overwrites a saved non-empty one. Returns the
    // merged catalog so callers report unioned counts. The merged
    // catalog is shared as an `Arc` between the memory cache and
    // the background persist job, so the load that fetched it
    // never waits on serialize + encrypt + fsync (an unchanged
    // catalog is hash-skipped inside `put_json`).
    let old = cached_catalog_clone(state, id);
    let catalog = Arc::new(merge_catalog_keep_last_good(old, catalog));
    if catalog_total(&catalog) > 0 {
        let (dir, id, catalog) = (
            state.cache_dir.clone(),
            id.to_string(),
            Arc::clone(&catalog),
        );
        // Captured now, not when the job runs: deleting the
        // playlist while the write is queued cancels it instead of
        // resurrecting the deleted catalog slot.
        let generation = crate::last_good::slot_generation(&dir, &catalog_last_good_name(&id));
        crate::last_good::spawn_persist(move || {
            persist_catalog_at(&dir, &id, &catalog, generation)
        });
    }
    if let Ok(mut cache) = state.iptv_catalogs.lock() {
        cache.insert(id.to_string(), (Arc::clone(&catalog), now_secs()));
    }
    catalog
}

// ---------------------------------------------------------------------------
// Last-good catalog persistence (encrypted, see last_good.rs)
// ---------------------------------------------------------------------------

/// Most items persisted for one playlist (a huge Xtream panel can
/// list tens of thousands; beyond this the catalog stays
/// memory-only rather than writing an unbounded file).
const MAX_PERSISTED_CATALOG_ITEMS: usize = 150_000;

fn catalog_total(catalog: &IptvCatalog) -> usize {
    catalog.channels.len() + catalog.movies.len() + catalog.series.len()
}

/// The on-disk slot for one playlist's catalog. The playlist id is
/// hashed into the file name so ids never shape paths.
fn catalog_last_good_name(playlist_id: &str) -> String {
    use sha2::{Digest, Sha256};
    let digest = Sha256::digest(playlist_id.as_bytes());
    format!("iptv_catalog_{}.lg", &hex::encode(digest)[..24])
}

/// One item as stored inside the encrypted catalog. A mirror of
/// `IptvChannel` with serde derives kept off the live type, so the
/// live type can never be serialized to the frontend by accident.
#[derive(Serialize, Deserialize)]
struct StoredChannel {
    id: String,
    name: String,
    logo: String,
    group: String,
    url: String,
    user_agent: String,
    referrer: String,
    stream_id: Option<i64>,
    epg_id: String,
    container_ext: String,
    direct_source: String,
    kind: String,
    #[serde(default)]
    has_archive: bool,
    #[serde(default)]
    archive_days: u32,
}

impl From<&IptvChannel> for StoredChannel {
    fn from(c: &IptvChannel) -> Self {
        Self {
            id: c.id.clone(),
            name: c.name.clone(),
            logo: c.logo.clone(),
            group: c.group.clone(),
            url: c.url.clone(),
            user_agent: c.user_agent.clone(),
            referrer: c.referrer.clone(),
            stream_id: c.stream_id,
            epg_id: c.epg_id.clone(),
            container_ext: c.container_ext.clone(),
            direct_source: c.direct_source.clone(),
            kind: c.kind.clone(),
            has_archive: c.has_archive,
            archive_days: c.archive_days,
        }
    }
}

impl From<StoredChannel> for IptvChannel {
    fn from(c: StoredChannel) -> Self {
        Self {
            id: c.id,
            name: c.name,
            logo: c.logo,
            group: c.group,
            url: c.url,
            user_agent: c.user_agent,
            referrer: c.referrer,
            stream_id: c.stream_id,
            epg_id: c.epg_id,
            container_ext: c.container_ext,
            direct_source: c.direct_source,
            kind: c.kind,
            has_archive: c.has_archive,
            archive_days: c.archive_days,
        }
    }
}

#[derive(Serialize, Deserialize)]
struct StoredCatalog {
    channels: Vec<StoredChannel>,
    movies: Vec<StoredChannel>,
    series: Vec<StoredChannel>,
}

#[cfg(test)]
fn persist_catalog(cache_dir: &Path, playlist_id: &str, catalog: &IptvCatalog) {
    let generation =
        crate::last_good::slot_generation(cache_dir, &catalog_last_good_name(playlist_id));
    persist_catalog_at(cache_dir, playlist_id, catalog, generation);
}

/// `persist_catalog` landing only if the slot was not deleted
/// since `generation` was captured (background-write path).
fn persist_catalog_at(cache_dir: &Path, playlist_id: &str, catalog: &IptvCatalog, generation: u64) {
    if catalog_is_empty(catalog) {
        return; // never persist a blank over the last good list
    }
    // Union over the stored copy too (a background persist racing
    // an import/refresh must not shrink what is on disk).
    let old = load_last_good_catalog(cache_dir, playlist_id).map(|(c, _)| c);
    let merged = merge_catalog_keep_last_good(old, catalog.clone());
    let catalog = &merged;
    if catalog_total(catalog) > MAX_PERSISTED_CATALOG_ITEMS {
        eprintln!("[vertex] IPTV catalog too large to persist as last-good, skipped");
        return;
    }
    let stored = StoredCatalog {
        channels: catalog.channels.iter().map(StoredChannel::from).collect(),
        movies: catalog.movies.iter().map(StoredChannel::from).collect(),
        series: catalog.series.iter().map(StoredChannel::from).collect(),
    };
    if let Ok(data) = serde_json::to_value(&stored) {
        crate::last_good::put_json_at_generation(
            cache_dir,
            &catalog_last_good_name(playlist_id),
            &data,
            generation,
        );
    }
}

/// The saved last-good catalog and when it was fetched, if a
/// usable non-empty copy exists.
fn load_last_good_catalog(cache_dir: &Path, playlist_id: &str) -> Option<(IptvCatalog, u64)> {
    let (data, saved_at) =
        crate::last_good::get_json(cache_dir, &catalog_last_good_name(playlist_id))?;
    let stored: StoredCatalog = serde_json::from_value(data).ok()?;
    let catalog = IptvCatalog {
        channels: stored.channels.into_iter().map(IptvChannel::from).collect(),
        movies: stored.movies.into_iter().map(IptvChannel::from).collect(),
        series: stored.series.into_iter().map(IptvChannel::from).collect(),
    };
    if catalog_total(&catalog) == 0 {
        return None;
    }
    Some((catalog, saved_at))
}

// ---------------------------------------------------------------------------
// Backup export / import of loaded data (used by `last_good.rs` commands).
// SECRET-BEARING: playlists carry Xtream passwords and catalogs carry
// stream URLs. These helpers only move the values between app-private
// storage and the caller-owned bundle; nothing here logs them.
// ---------------------------------------------------------------------------

/// All stored playlists as a JSON array (passwords included — the
/// export bundle is secret-bearing, see `last_good.rs`).
pub(crate) fn export_playlists_value(cache_dir: &Path) -> serde_json::Value {
    serde_json::to_value(load_playlists(cache_dir))
        .unwrap_or_else(|_| serde_json::Value::Array(Vec::new()))
}

/// One catalog in bundle shape: `{ fetched_at, catalog: {...} }`
/// (same envelope as Android, so bundles move between apps).
#[derive(Serialize, Deserialize)]
struct ExportStoredCatalog {
    #[serde(default)]
    fetched_at: u64,
    catalog: StoredCatalog,
}

fn catalog_export_value(catalog: &IptvCatalog, fetched_at: u64) -> Option<serde_json::Value> {
    serde_json::to_value(ExportStoredCatalog {
        fetched_at,
        catalog: StoredCatalog {
            channels: catalog.channels.iter().map(StoredChannel::from).collect(),
            movies: catalog.movies.iter().map(StoredChannel::from).collect(),
            series: catalog.series.iter().map(StoredChannel::from).collect(),
        },
    })
    .ok()
}

fn parse_export_catalog(value: &serde_json::Value) -> Option<(IptvCatalog, u64)> {
    // Envelope form first; a bare catalog object is accepted too.
    if let Ok(stored) = serde_json::from_value::<ExportStoredCatalog>(value.clone()) {
        let catalog = IptvCatalog {
            channels: stored
                .catalog
                .channels
                .into_iter()
                .map(IptvChannel::from)
                .collect(),
            movies: stored
                .catalog
                .movies
                .into_iter()
                .map(IptvChannel::from)
                .collect(),
            series: stored
                .catalog
                .series
                .into_iter()
                .map(IptvChannel::from)
                .collect(),
        };
        return Some((catalog, stored.fetched_at));
    }
    let stored: StoredCatalog = serde_json::from_value(value.clone()).ok()?;
    Some((
        IptvCatalog {
            channels: stored.channels.into_iter().map(IptvChannel::from).collect(),
            movies: stored.movies.into_iter().map(IptvChannel::from).collect(),
            series: stored.series.into_iter().map(IptvChannel::from).collect(),
        },
        0,
    ))
}

/// Every loaded catalog as `{ playlist_id: { fetched_at, catalog } }`:
/// each playlist's stored catalog unioned with its in-memory copy
/// (memory leads), plus any in-memory catalog whose playlist row is
/// gone. (Orphan encrypted catalog files cannot be enumerated —
/// their file names are hashed — so a deleted playlist's catalog
/// is not exported; manual delete is the one removal.)
pub(crate) fn export_catalogs_value(
    cache_dir: &Path,
    memory_catalogs: &[(String, Arc<IptvCatalog>, u64)],
) -> serde_json::Value {
    let mut map = serde_json::Map::new();
    let mut ids: Vec<String> = load_playlists(cache_dir)
        .iter()
        .map(|pl| pl.id.clone())
        .collect();
    for (id, _, _) in memory_catalogs {
        if !ids.contains(id) {
            ids.push(id.clone());
        }
    }
    for id in ids {
        let disk = load_last_good_catalog(cache_dir, &id);
        let memory = memory_catalogs.iter().find(|(mid, _, _)| *mid == id);
        let (catalog, fetched_at) = match (disk, memory) {
            (Some((disk_cat, disk_at)), Some((_, mem_cat, mem_at))) => (
                merge_catalog_keep_last_good(Some(disk_cat), (**mem_cat).clone()),
                disk_at.max(*mem_at),
            ),
            (Some((disk_cat, disk_at)), None) => (disk_cat, disk_at),
            (None, Some((_, mem_cat, mem_at))) => ((**mem_cat).clone(), *mem_at),
            (None, None) => continue,
        };
        if catalog_is_empty(&catalog) {
            continue;
        }
        if let Some(value) = catalog_export_value(&catalog, fetched_at) {
            map.insert(id, value);
        }
    }
    serde_json::Value::Object(map)
}

pub(crate) struct PlaylistImportCounts {
    pub added: usize,
    pub merged: usize,
    pub total: usize,
}

/// Merge imported playlists into the stored list, never deleting or
/// overwriting an existing entry: match by id, else by normalized
/// URL + username; a match only fills fields the stored entry is
/// missing (password, user-agent, EPG URLs, counts); unmatched
/// entries append. A corrupt stored file refuses the import rather
/// than being overwritten.
pub(crate) fn import_playlists_merge(
    cache_dir: &Path,
    imported: Vec<IptvPlaylist>,
) -> Result<PlaylistImportCounts, String> {
    let mut playlists = load_playlists_for_write(cache_dir)?;
    let mut counts = PlaylistImportCounts {
        added: 0,
        merged: 0,
        total: 0,
    };
    for incoming in imported {
        let existing = playlists.iter_mut().find(|p| {
            (!incoming.id.is_empty() && p.id == incoming.id)
                || (!incoming.url.trim().is_empty()
                    && normalize_playlist_url(&p.url) == normalize_playlist_url(&incoming.url)
                    && p.username.trim() == incoming.username.trim())
        });
        match existing {
            Some(slot) => {
                if slot.password.is_empty() {
                    slot.password = incoming.password.clone();
                }
                if slot.username.is_empty() {
                    slot.username = incoming.username.clone();
                }
                if slot.user_agent.is_empty() {
                    slot.user_agent = incoming.user_agent.clone();
                }
                for epg in &incoming.epg_urls {
                    if !slot.epg_urls.contains(epg) {
                        slot.epg_urls.push(epg.clone());
                    }
                }
                for fmt in &incoming.allowed_formats {
                    if !slot.allowed_formats.contains(fmt) {
                        slot.allowed_formats.push(fmt.clone());
                    }
                }
                slot.count = slot.count.max(incoming.count);
                slot.movie_count = slot.movie_count.max(incoming.movie_count);
                slot.series_count = slot.series_count.max(incoming.series_count);
                slot.updated_at = slot.updated_at.max(incoming.updated_at);
                if slot.expires_at.is_none() {
                    slot.expires_at = incoming.expires_at;
                }
                if slot.status.is_none() {
                    slot.status = incoming.status.clone();
                }
                if slot.server_timezone.is_none() {
                    slot.server_timezone = incoming.server_timezone.clone();
                }
                counts.merged += 1;
            }
            None => {
                playlists.push(incoming);
                counts.added += 1;
            }
        }
    }
    counts.total = playlists.len();
    if !save_playlists_checked(cache_dir, &playlists) {
        return Err("could not save the imported playlists".to_string());
    }
    Ok(counts)
}

pub(crate) struct CatalogImportCounts {
    pub catalogs: usize,
    pub items_added: usize,
    pub items_total: usize,
    pub skipped_empty: usize,
}

/// Shape-check every imported catalog before anything is written.
pub(crate) fn validate_catalogs_value(
    imported: &serde_json::Map<String, serde_json::Value>,
) -> Result<(), String> {
    for value in imported.values() {
        if parse_export_catalog(value).is_none() {
            return Err("the import file contains an invalid catalog".to_string());
        }
    }
    Ok(())
}

/// Merge imported catalogs over the stored ones by the same union
/// as a refresh — import can only grow a catalog. Returns the
/// counts plus the merged catalogs so the caller can refresh the
/// in-memory cache. Empty imported catalogs are skipped, never
/// written over a stored list.
pub(crate) fn import_catalogs_merge(
    cache_dir: &Path,
    imported: &serde_json::Map<String, serde_json::Value>,
) -> Result<(CatalogImportCounts, Vec<(String, Arc<IptvCatalog>, u64)>), String> {
    let mut parsed: Vec<(String, IptvCatalog, u64)> = Vec::new();
    for (id, value) in imported {
        let (catalog, fetched_at) = parse_export_catalog(value)
            .ok_or_else(|| "the import file contains an invalid catalog".to_string())?;
        parsed.push((id.clone(), catalog, fetched_at));
    }
    let mut counts = CatalogImportCounts {
        catalogs: 0,
        items_added: 0,
        items_total: 0,
        skipped_empty: 0,
    };
    let mut merged_out: Vec<(String, Arc<IptvCatalog>, u64)> = Vec::new();
    for (id, catalog, fetched_at) in parsed {
        if catalog_is_empty(&catalog) {
            counts.skipped_empty += 1;
            continue;
        }
        let old = load_last_good_catalog(cache_dir, &id);
        let old_count = old.as_ref().map(|(c, _)| catalog_total(c)).unwrap_or(0);
        let fetched_at = old
            .as_ref()
            .map(|(_, at)| (*at).max(fetched_at))
            .unwrap_or(fetched_at);
        let fetched_at = if fetched_at == 0 {
            now_secs()
        } else {
            fetched_at
        };
        // Current data leads, imported unions in behind it.
        let merged = match old {
            Some((old_cat, _)) => merge_catalog_keep_last_good(Some(catalog), old_cat),
            None => catalog,
        };
        counts.items_added += catalog_total(&merged).saturating_sub(old_count);
        counts.items_total += catalog_total(&merged);
        counts.catalogs += 1;
        let generation = crate::last_good::slot_generation(cache_dir, &catalog_last_good_name(&id));
        persist_catalog_at(cache_dir, &id, &merged, generation);
        merged_out.push((id, Arc::new(merged), fetched_at));
    }
    Ok((counts, merged_out))
}

/// Warm the in-memory catalog from the encrypted last-good copy
/// when nothing is cached yet (restart, or a refresh failure
/// before any browse). The saved fetch time is kept, so the
/// existing age/TTL logic treats it as exactly as stale as it is.
/// Returns whether a catalog is now cached.
fn warm_catalog_from_disk(state: &crate::AppState, playlist_id: &str) -> bool {
    if catalog_age_secs(state, playlist_id).is_some() {
        return true;
    }
    let Some((catalog, saved_at)) = load_last_good_catalog(&state.cache_dir, playlist_id) else {
        return false;
    };
    if let Ok(mut cache) = state.iptv_catalogs.lock() {
        cache
            .entry(playlist_id.to_string())
            .or_insert((Arc::new(catalog), saved_at));
        return true;
    }
    false
}

/// Run `f` against one playlist's cached catalog WITHOUT cloning
/// it. The catalog cache lives in `AppState` (main.rs) as
/// `HashMap<String, (Arc<IptvCatalog>, u64)>`; every reader
/// extracts only what it needs under the lock (views for browse,
/// one cloned item for resolve, hit rows for search, host names
/// for ping) and the catalog itself is never copied. `f` must be
/// quick and must not await — the cache lock is held across it.
///
/// `fresh_only` applies the catalog TTL (browse / resolve, which
/// re-fetch on a miss). Search / ping / catch-up pass `false`: a
/// stale-but-present catalog still names the right channels and
/// hosts, and those commands must not trigger a surprise re-fetch.
fn with_catalog<R>(
    state: &crate::AppState,
    id: &str,
    fresh_only: bool,
    f: impl FnOnce(&IptvCatalog) -> R,
) -> Option<R> {
    let cache = state.iptv_catalogs.lock().ok()?;
    let (cat, fetched_at) = cache.get(id)?;
    if fresh_only && now_secs().saturating_sub(*fetched_at) >= CATALOG_TTL_SECS {
        return None;
    }
    Some(f(cat))
}

/// Is a fresh (within-TTL) catalog cached for this playlist?
fn catalog_is_fresh(state: &crate::AppState, id: &str) -> bool {
    with_catalog(state, id, true, |_| ()).is_some()
}

/// Clone ONE item out of a cached catalog (resolve path) instead
/// of cloning the whole catalog to find it. `kind` selects the
/// list: "movie" -> movies, "series" -> series, anything else ->
/// live channels. `None` = no cached catalog OR no such item; the
/// caller distinguishes via `catalog_is_fresh` when it matters.
fn find_cached_item(
    state: &crate::AppState,
    id: &str,
    kind: &str,
    item_id: &str,
) -> Option<IptvChannel> {
    with_catalog(state, id, false, |cat| {
        let list = match kind {
            "movie" => &cat.movies,
            "series" => &cat.series,
            _ => &cat.channels,
        };
        list.iter().find(|c| c.id == item_id).cloned()
    })
    .flatten()
}

/// Fetch one playlist's catalog (M3U re-download, Xtream re-call)
/// and update its counts / updated time / expiry in place. Takes an
/// owned client clone so the background auto-refresh can run it
/// without holding `AppState` across the network awaits; the caller
/// owns caching the returned catalog.
async fn fetch_playlist_catalog(
    client: &reqwest::Client,
    pl: &mut IptvPlaylist,
) -> Result<IptvCatalog, String> {
    if pl.kind == "xtream" {
        let server = normalize_xtream_server(&pl.url);
        let body = fetch_text(
            client,
            &xtream_api_url(&server, "get_account_info", &pl.username, &pl.password),
            &playlist_ua(pl),
        )
        .await
        .map_err(|e| format!("account check failed: {e}"))?;
        let acct = parse_xtream_account(&body)?;
        if !acct.auth {
            return Err("invalid username or password (server reports auth failed)".to_string());
        }
        pl.expires_at = acct.exp_date;
        pl.status = Some(xtream_account_status(&acct, now_secs()));
        pl.server_timezone = if acct.timezone.is_empty() {
            None
        } else {
            Some(acct.timezone)
        };
        pl.allowed_formats = acct.allowed_formats;
        let catalog = fetch_xtream_catalog(client, pl).await?;
        pl.count = catalog.channels.len();
        pl.movie_count = catalog.movies.len();
        pl.series_count = catalog.series.len();
        pl.updated_at = now_secs();
        Ok(catalog)
    } else {
        let (channels, epg_urls, _skipped) = fetch_m3u_channels(client, pl).await?;
        pl.count = channels.len();
        pl.epg_urls = epg_urls;
        pl.updated_at = now_secs();
        Ok(IptvCatalog {
            channels,
            movies: Vec::new(),
            series: Vec::new(),
        })
    }
}

/// Re-fetch one playlist's catalog and refresh the in-memory cache.
/// Used by manual refresh and by the browse/resolve cold path, where
/// the caller genuinely has nothing cached to show yet.
async fn refresh_playlist_catalog(
    state: &crate::AppState,
    pl: &mut IptvPlaylist,
) -> Result<(), String> {
    let catalog = fetch_playlist_catalog(&state.api.client(), pl).await?;
    // An emptied upstream list must not replace a working catalog:
    // report it like a refresh failure so callers serve last-good.
    if catalog_total(&catalog) == 0
        && (catalog_age_secs(state, &pl.id).is_some()
            || load_last_good_catalog(&state.cache_dir, &pl.id).is_some())
    {
        return Err("the playlist came back empty, keeping the last loaded channels".to_string());
    }
    let merged = cache_catalog(state, &pl.id.clone(), catalog);
    pl.count = merged.channels.len();
    pl.movie_count = merged.movies.len();
    pl.series_count = merged.series.len();
    Ok(())
}

/// Is a playlist due an auto-refresh? Enabled, has an update
/// interval, and either never fetched (`updated_at == 0` — a seeded
/// preset before its first fetch, or after an offline first launch)
/// or the interval has elapsed since the last fetch. User-added
/// playlists always carry a real `updated_at` from their add-time
/// fetch, so the never-fetched case only ever fires for presets. A failed fetch leaves `updated_at` at 0, so the next
/// list/browse open tries once more — user-driven, never a loop.
pub fn refresh_due(pl: &IptvPlaylist, now: u64) -> bool {
    pl.enabled
        && update_interval_secs(&pl.update_interval)
            .is_some_and(|secs| pl.updated_at == 0 || now.saturating_sub(pl.updated_at) >= secs)
}

/// Ids of playlists with a background auto-refresh already running,
/// so repeated list/browse opens never stack duplicate fetches of
/// the same playlist (the daily presets would otherwise re-fetch on
/// every open until the first one lands).
fn auto_refresh_in_flight() -> &'static std::sync::Mutex<HashSet<String>> {
    static IN_FLIGHT: std::sync::OnceLock<std::sync::Mutex<HashSet<String>>> =
        std::sync::OnceLock::new();
    IN_FLIGHT.get_or_init(|| std::sync::Mutex::new(HashSet::new()))
}

/// Claim one playlist for background refresh; `false` = already
/// running, the caller must not spawn a second fetch.
fn claim_auto_refresh(id: &str) -> bool {
    auto_refresh_in_flight()
        .lock()
        .map(|mut set| set.insert(id.to_string()))
        .unwrap_or(false)
}

fn release_auto_refresh(id: &str) {
    if let Ok(mut set) = auto_refresh_in_flight().lock() {
        set.remove(id);
    }
}

/// Playlists due an auto-refresh right now (stale-while-revalidate
/// selection for the list view).
fn due_playlists(playlists: &[IptvPlaylist], now: u64) -> Vec<IptvPlaylist> {
    playlists
        .iter()
        .filter(|pl| refresh_due(pl, now))
        .cloned()
        .collect()
}

/// Has the stored playlist's identity (everything a fetch depends
/// on, plus on/off) changed since `original` was snapshotted? A
/// background refresh that lands after an edit/delete must not
/// overwrite the newer stored state or resurrect a deleted row.
fn playlist_identity_unchanged(original: &IptvPlaylist, stored: &IptvPlaylist) -> bool {
    original.kind == stored.kind
        && original.url == stored.url
        && original.username == stored.username
        && original.password == stored.password
        && original.enabled == stored.enabled
        && original.use_default_ua == stored.use_default_ua
        && original.user_agent == stored.user_agent
        && original.update_interval == stored.update_interval
        && original.enable_channels == stored.enable_channels
        && original.enable_movies == stored.enable_movies
        && original.enable_series == stored.enable_series
        && original.stream_type == stored.stream_type
        && original.load_epg == stored.load_epg
}

/// Stale-while-revalidate auto-refresh: fetch each selected playlist
/// in the BACKGROUND (one task per playlist, so the three daily
/// presets refresh in parallel instead of serially blocking the
/// IPTV page), then persist counts/updated time, warm the catalog
/// cache and tell the frontend (`iptv:playlists-updated`, payload =
/// playlist id) so it can repaint counts in place. Best-effort: a
/// failed refresh keeps the old data, emits nothing (no retry loop)
/// and the next list/browse open tries again, exactly as before —
/// it just never blocks the page anymore.
fn spawn_background_refresh(
    app: &tauri::AppHandle,
    state: &crate::AppState,
    selected: Vec<IptvPlaylist>,
) {
    for original in selected {
        // Pasted-text M3U playlists have no URL to refetch: their
        // last-good catalog is the copy, never a refresh target.
        if original.kind == "m3u" && original.url.trim().is_empty() {
            continue;
        }
        if !claim_auto_refresh(&original.id) {
            continue;
        }
        let app = app.clone();
        let client = state.api.client();
        let cache_dir = state.cache_dir.clone();
        tauri::async_runtime::spawn(async move {
            let id = original.id.clone();
            let mut trial = original.clone();
            // An emptied fetch never lands over a saved catalog.
            let fetched = fetch_playlist_catalog(&client, &mut trial).await;
            let fetched = match fetched {
                Ok(catalog)
                    if catalog_total(&catalog) == 0
                        && load_last_good_catalog(&cache_dir, &id).is_some() =>
                {
                    Err("empty catalog".to_string())
                }
                other => other,
            };
            if let Ok(catalog) = fetched {
                // Re-read the stored list: only land the result if
                // the playlist still exists unchanged (no edit or
                // delete raced us). Counts/updated time persist;
                // the catalog warms the in-memory cache so opening
                // the playlist paints instantly.
                let mut all = load_playlists(&cache_dir);
                let landed = match all.iter_mut().find(|p| p.id == id) {
                    Some(slot) if playlist_identity_unchanged(&original, slot) => {
                        *slot = trial;
                        true
                    }
                    _ => false,
                };
                if landed {
                    let state = app.state::<crate::AppState>();
                    let merged = cache_catalog(&state, &id, catalog);
                    if let Some(slot) = all.iter_mut().find(|p| p.id == id) {
                        slot.count = merged.channels.len();
                        slot.movie_count = merged.movies.len();
                        slot.series_count = merged.series.len();
                    }
                    save_playlists(&cache_dir, &all);
                    let _ = app.emit("iptv:playlists-updated", id.clone());
                }
            }
            release_auto_refresh(&id);
        });
    }
}

/// Kick off background refresh for every due playlist. Called by
/// the list and browse commands, which return their cached/stored
/// data immediately instead of awaiting the network.
fn spawn_due_auto_refresh(
    app: &tauri::AppHandle,
    state: &crate::AppState,
    playlists: &[IptvPlaylist],
) {
    spawn_background_refresh(app, state, due_playlists(playlists, now_secs()));
}

/// Age (seconds) of a playlist's cached catalog, or `None` when
/// nothing is cached (cold start, no last-good copy either).
fn catalog_age_secs(state: &crate::AppState, id: &str) -> Option<u64> {
    let cache = state.iptv_catalogs.lock().ok()?;
    let (_, fetched_at) = cache.get(id)?;
    Some(now_secs().saturating_sub(*fetched_at))
}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

/// Saved playlists (newest first), without passwords. Returns the
/// stored list immediately (disk read only); due playlists refresh
/// in the background and repaint via `iptv:playlists-updated` —
/// opening the IPTV page never waits on the network.
#[tauri::command]
pub async fn iptv_list_playlists(
    app: tauri::AppHandle,
    state: State<'_, crate::AppState>,
) -> Result<Vec<IptvPlaylistView>, String> {
    let mut playlists = load_playlists(&state.cache_dir);
    spawn_due_auto_refresh(&app, &state, &playlists);
    playlists.sort_by_key(|p| std::cmp::Reverse(p.created_at));
    Ok(playlists.iter().map(|p| p.to_public()).collect())
}

/// The form the frontend sends for a new Xtream Codes playlist —
// all of the user's screenshot fields.
#[derive(Debug, Clone, Deserialize)]
pub struct XtreamForm {
    pub title: String,
    pub username: String,
    pub password: String,
    pub server: String,
    #[serde(default = "default_true")]
    pub use_default_ua: bool,
    #[serde(default = "default_true")]
    pub enabled: bool,
    #[serde(default)]
    pub update_interval: String,
    #[serde(default = "default_true")]
    pub enable_channels: bool,
    #[serde(default = "default_true")]
    pub enable_movies: bool,
    #[serde(default = "default_true")]
    pub enable_series: bool,
    #[serde(default)]
    pub stream_type: String,
    #[serde(default)]
    pub archive_duration: String,
    #[serde(default = "default_true")]
    pub load_epg: bool,
    #[serde(default = "default_true")]
    pub use_all_guides: bool,
}

/// Build the edited copy of an M3U playlist from the edit form.
/// Identity and everything the form does not show (id, kind, update
/// interval, counts, created time) carry over from the stored
/// playlist; name / URL / User-Agent / on-off ("Turn on playlist",
/// the row checkbox's replacement) come from the form. Pure — the caller
/// re-validates the copy (fetch + parse) before persisting it, so a
/// failed edit never touches the stored playlist. Editing a preset's
/// URL away from the preset URL makes `playlist_preset_key` stop
/// matching it, so its restore row may reappear — intended, same as
/// deleting it.
fn apply_m3u_edit(
    existing: &IptvPlaylist,
    title: &str,
    url: &str,
    user_agent: Option<&str>,
    enabled: bool,
) -> Result<IptvPlaylist, String> {
    if existing.kind != "m3u" {
        return Err("that playlist is not an M3U playlist".to_string());
    }
    let title = title.trim().to_string();
    let url = url.trim().to_string();
    if title.is_empty() {
        return Err("give the playlist a name".to_string());
    }
    if url.is_empty() {
        return Err("give the M3U URL".to_string());
    }
    if !(url.to_ascii_lowercase().starts_with("http://")
        || url.to_ascii_lowercase().starts_with("https://"))
    {
        return Err("M3U URL must start with http:// or https://".to_string());
    }
    let user_agent = user_agent.unwrap_or("").trim().to_string();
    let mut pl = existing.clone();
    pl.title = title;
    pl.url = url;
    pl.use_default_ua = user_agent.is_empty();
    pl.user_agent = user_agent;
    pl.enabled = enabled;
    Ok(pl)
}

/// Build the edited copy of an Xtream playlist from the edit form.
/// The stored password is never sent to the frontend, so the form's
/// password field starts blank: blank (after trimming, like the add
/// path) keeps the stored password, a filled field replaces it.
/// Identity and unshown fields (id, kind, custom User-Agent, counts,
/// created time, EPG URLs) carry over; every form field is applied.
/// Pure — the caller re-validates the copy (`get_account_info` +
/// catalog fetch) before persisting it.
fn apply_xtream_edit(existing: &IptvPlaylist, form: &XtreamForm) -> Result<IptvPlaylist, String> {
    if existing.kind != "xtream" {
        return Err("that playlist is not an Xtream Codes playlist".to_string());
    }
    let title = form.title.trim().to_string();
    let username = form.username.trim().to_string();
    let server = normalize_xtream_server(&form.server);
    if title.is_empty() {
        return Err("give the playlist a name".to_string());
    }
    if username.is_empty() {
        return Err("username is required".to_string());
    }
    if server.is_empty() {
        return Err("give the server address".to_string());
    }
    let mut pl = existing.clone();
    pl.title = title;
    pl.username = username;
    // Blank = keep the stored password; filled = replace it.
    let password = form.password.trim().to_string();
    if !password.is_empty() {
        pl.password = password;
    }
    if pl.password.is_empty() {
        return Err("password is required".to_string());
    }
    pl.url = server;
    pl.enabled = form.enabled;
    pl.use_default_ua = form.use_default_ua;
    pl.update_interval = if form.update_interval.is_empty() {
        "daily".to_string()
    } else {
        form.update_interval.clone()
    };
    pl.enable_channels = form.enable_channels;
    pl.enable_movies = form.enable_movies;
    pl.enable_series = form.enable_series;
    pl.stream_type = if form.stream_type.is_empty() {
        "ts".to_string()
    } else {
        form.stream_type.clone()
    };
    pl.archive_duration = if form.archive_duration.is_empty() {
        "auto".to_string()
    } else {
        form.archive_duration.clone()
    };
    pl.load_epg = form.load_epg;
    pl.use_all_guides = form.use_all_guides;
    Ok(pl)
}

/// Validate an Xtream playlist against the live panel
/// (`get_account_info`) and fold the account facts (expiry, status,
/// timezone, allowed formats) into it. Shared by add and edit so both
/// refuse bad credentials / an unreachable server the same way, before
/// anything is stored. Errors never carry the password (`net_err`
/// strips the request URL).
async fn validate_xtream_account(
    client: &reqwest::Client,
    pl: &mut IptvPlaylist,
    now: u64,
) -> Result<(), String> {
    let server = normalize_xtream_server(&pl.url);
    let body = fetch_text(
        client,
        &xtream_api_url(&server, "get_account_info", &pl.username, &pl.password),
        &playlist_ua(pl),
    )
    .await
    .map_err(|e| {
        if e.contains("HTTP 401") || e.contains("HTTP 403") {
            "server rejected the request (HTTP 401/403) — check the server address".to_string()
        } else if e.contains("could not reach") {
            "could not reach the server — check the server address and your connection".to_string()
        } else {
            format!("account check failed: {e}")
        }
    })?;
    let acct = parse_xtream_account(&body)?;
    if !acct.auth {
        return Err("invalid username or password (server reports auth failed)".to_string());
    }
    pl.expires_at = acct.exp_date;
    pl.status = Some(xtream_account_status(&acct, now));
    pl.server_timezone = if acct.timezone.is_empty() {
        None
    } else {
        Some(acct.timezone)
    };
    pl.allowed_formats = acct.allowed_formats;
    Ok(())
}

/// Add an M3U playlist by URL: fetch + parse in Rust, store the
/// playlist (count + updated time), cache the channels in memory.
#[tauri::command]
pub async fn iptv_add_m3u(
    state: State<'_, crate::AppState>,
    title: String,
    url: String,
    user_agent: Option<String>,
    enabled: bool,
) -> Result<IptvPlaylistView, String> {
    let title = title.trim().to_string();
    let url = url.trim().to_string();
    if title.is_empty() {
        return Err("give the playlist a name".to_string());
    }
    if url.is_empty() {
        return Err("give the M3U URL".to_string());
    }
    if !(url.to_ascii_lowercase().starts_with("http://")
        || url.to_ascii_lowercase().starts_with("https://"))
    {
        return Err("M3U URL must start with http:// or https://".to_string());
    }
    let now = now_secs();
    let mut pl = IptvPlaylist {
        id: new_uuid(),
        kind: "m3u".to_string(),
        title,
        url,
        username: String::new(),
        password: String::new(),
        enabled,
        use_default_ua: user_agent.as_deref().unwrap_or("").trim().is_empty(),
        user_agent: user_agent.unwrap_or_default().trim().to_string(),
        update_interval: "daily".to_string(),
        enable_channels: true,
        enable_movies: false,
        enable_series: false,
        stream_type: "m3u8".to_string(),
        archive_duration: "auto".to_string(),
        load_epg: true,
        use_all_guides: true,
        count: 0,
        movie_count: 0,
        series_count: 0,
        updated_at: 0,
        created_at: now,
        expires_at: None,
        status: None,
        epg_urls: Vec::new(),
        server_timezone: None,
        allowed_formats: Vec::new(),
    };
    let (channels, epg_urls, skipped) = fetch_m3u_channels(&state.api.client(), &pl).await?;
    if channels.is_empty() {
        return Err(format!(
            "the M3U parsed to no playable channels{}",
            if skipped > 0 {
                format!(" ({skipped} entries had no stream URL)")
            } else {
                String::new()
            }
        ));
    }
    pl.count = channels.len();
    pl.epg_urls = epg_urls;
    pl.updated_at = now;
    cache_catalog(
        &state,
        &pl.id.clone(),
        IptvCatalog {
            channels,
            movies: Vec::new(),
            series: Vec::new(),
        },
    );
    let mut playlists = load_playlists(&state.cache_dir);
    playlists.push(pl.clone());
    save_playlists(&state.cache_dir, &playlists);
    Ok(pl.to_public())
}

/// Add an M3U playlist from pasted / picked file text (no URL fetch).
/// Same parse + store as `iptv_add_m3u`; the origin URL is empty.
#[tauri::command]
pub async fn iptv_add_m3u_text(
    state: State<'_, crate::AppState>,
    title: String,
    text: String,
    user_agent: Option<String>,
    enabled: bool,
) -> Result<IptvPlaylistView, String> {
    let title = title.trim().to_string();
    if title.is_empty() {
        return Err("give the playlist a name".to_string());
    }
    if text.trim().is_empty() {
        return Err("the M3U file is empty".to_string());
    }
    let now = now_secs();
    let (channels, epg_urls, skipped) = parse_m3u_full(&text);
    if channels.is_empty() {
        return Err(format!(
            "the M3U parsed to no playable channels{}",
            if skipped > 0 {
                format!(" ({skipped} entries had no stream URL)")
            } else {
                String::new()
            }
        ));
    }
    let pl = IptvPlaylist {
        id: new_uuid(),
        kind: "m3u".to_string(),
        title,
        url: String::new(),
        username: String::new(),
        password: String::new(),
        enabled,
        use_default_ua: user_agent.as_deref().unwrap_or("").trim().is_empty(),
        user_agent: user_agent.unwrap_or_default().trim().to_string(),
        update_interval: "daily".to_string(),
        enable_channels: true,
        enable_movies: false,
        enable_series: false,
        stream_type: "m3u8".to_string(),
        archive_duration: "auto".to_string(),
        load_epg: true,
        use_all_guides: true,
        count: channels.len(),
        movie_count: 0,
        series_count: 0,
        updated_at: now,
        created_at: now,
        expires_at: None,
        status: None,
        epg_urls,
        server_timezone: None,
        allowed_formats: Vec::new(),
    };
    cache_catalog(
        &state,
        &pl.id.clone(),
        IptvCatalog {
            channels,
            movies: Vec::new(),
            series: Vec::new(),
        },
    );
    let mut playlists = load_playlists(&state.cache_dir);
    playlists.push(pl.clone());
    save_playlists(&state.cache_dir, &playlists);
    Ok(pl.to_public())
}

/// Presets missing from the user's playlists, in preset order.
/// The IPTV page renders one restore row per entry; Rust owns the
/// preset list, so names/descriptions never live in the frontend.
/// A corrupt playlist file reports every preset missing for display
/// only — `iptv_restore_preset` still refuses to write over it.
#[tauri::command]
pub async fn iptv_missing_presets(
    state: State<'_, crate::AppState>,
) -> Result<Vec<PresetView>, String> {
    let playlists = load_playlists(&state.cache_dir);
    Ok(missing_presets(&playlists)
        .into_iter()
        .map(|preset| PresetView {
            key: preset.key.to_string(),
            title: preset.title.to_string(),
            description: preset.description.to_string(),
        })
        .collect())
}

/// Restore one sports preset on the user's explicit click (the IPTV
/// page shows a row only while that preset is absent). Re-adds
/// exactly what the seed created — ordinary M3U playlist, daily
/// update, turned on — and refreshes it right away so the channel
/// count populates. The refresh is best-effort: offline, the entry
/// is still restored with `updated_at: 0`, so the next playlist-list
/// open auto-refreshes it (`refresh_due`), same as an offline first
/// launch. Idempotent: if a playlist with the preset URL already
/// exists (renamed copy included) it is returned unchanged and
/// nothing is duplicated. The seed flags are deliberately untouched
/// — seed-once stays seed-once, deleting a restored copy never
/// auto-reseeds, and restore is never automatic. A corrupt playlist
/// file is never overwritten: the restore is refused instead.
#[tauri::command]
pub async fn iptv_restore_preset(
    state: State<'_, crate::AppState>,
    key: String,
) -> Result<IptvPlaylistView, String> {
    let preset = preset_by_key(&key).ok_or_else(|| "unknown preset".to_string())?;
    let playlists = match load_playlists_strict(&state.cache_dir) {
        PlaylistLoad::Ok(list) => list,
        PlaylistLoad::Missing => Vec::new(),
        PlaylistLoad::Corrupt => {
            return Err(
                "your saved playlists could not be read, so nothing was changed".to_string(),
            )
        }
    };
    if let Some(existing) = find_preset(&playlists, preset) {
        return Ok(existing.to_public());
    }
    let mut pl = preset_playlist(preset, now_secs());
    let _ = refresh_playlist_catalog(&state, &mut pl).await;
    // Reload before saving: the refresh awaited, so re-check for a
    // copy added in the meantime rather than duplicating it.
    let mut playlists = match load_playlists_strict(&state.cache_dir) {
        PlaylistLoad::Ok(list) => list,
        PlaylistLoad::Missing => Vec::new(),
        PlaylistLoad::Corrupt => {
            return Err(
                "your saved playlists could not be read, so nothing was changed".to_string(),
            )
        }
    };
    if let Some(existing) = find_preset(&playlists, preset) {
        return Ok(existing.to_public());
    }
    playlists.push(pl.clone());
    if !save_playlists_checked(&state.cache_dir, &playlists) {
        return Err("could not save the restored playlist".to_string());
    }
    Ok(pl.to_public())
}

/// Add an Xtream Codes playlist: validate by calling
/// `get_account_info` (bad credentials / unreachable server are a
/// clear error, never a stored playlist), then fetch the enabled
/// catalogs. Expiry / status / allowed formats come from the account
/// response and are shown on the playlist row.
#[tauri::command]
pub async fn iptv_add_xtream(
    state: State<'_, crate::AppState>,
    form: XtreamForm,
) -> Result<IptvPlaylistView, String> {
    let title = form.title.trim().to_string();
    let username = form.username.trim().to_string();
    let password = form.password.trim().to_string();
    let server = normalize_xtream_server(&form.server);
    if title.is_empty() {
        return Err("give the playlist a name".to_string());
    }
    if username.is_empty() || password.is_empty() {
        return Err("username and password are required".to_string());
    }
    if server.is_empty() {
        return Err("give the server address".to_string());
    }
    let now = now_secs();
    let mut pl = IptvPlaylist {
        id: new_uuid(),
        kind: "xtream".to_string(),
        title,
        url: server.clone(),
        username: username.clone(),
        password: password.clone(),
        enabled: form.enabled,
        use_default_ua: form.use_default_ua,
        user_agent: String::new(),
        update_interval: if form.update_interval.is_empty() {
            "daily".to_string()
        } else {
            form.update_interval
        },
        enable_channels: form.enable_channels,
        enable_movies: form.enable_movies,
        enable_series: form.enable_series,
        stream_type: if form.stream_type.is_empty() {
            "ts".to_string()
        } else {
            form.stream_type
        },
        archive_duration: if form.archive_duration.is_empty() {
            "auto".to_string()
        } else {
            form.archive_duration
        },
        load_epg: form.load_epg,
        use_all_guides: form.use_all_guides,
        count: 0,
        movie_count: 0,
        series_count: 0,
        updated_at: 0,
        created_at: now,
        expires_at: None,
        status: None,
        epg_urls: Vec::new(),
        server_timezone: None,
        allowed_formats: Vec::new(),
    };
    // Validate against the live panel before storing anything.
    validate_xtream_account(&state.api.client(), &mut pl, now).await?;
    let catalog = fetch_xtream_catalog(&state.api.client(), &pl).await?;
    pl.count = catalog.channels.len();
    pl.movie_count = catalog.movies.len();
    pl.series_count = catalog.series.len();
    pl.updated_at = now;
    cache_catalog(&state, &pl.id.clone(), catalog);
    let mut playlists = load_playlists(&state.cache_dir);
    playlists.push(pl.clone());
    save_playlists(&state.cache_dir, &playlists);
    Ok(pl.to_public())
}

/// Edit an M3U playlist: same validation as add (fetch + parse the
/// new URL with the new User-Agent) on a trial copy, and only a
/// successful fetch replaces the stored playlist — a validation
/// failure leaves the stored entry, its counts and its cached
/// catalog untouched. Counts / EPG URLs / updated time refresh from
/// the fetch; the channel browser reads the refreshed catalog.
#[tauri::command]
pub async fn iptv_update_m3u(
    state: State<'_, crate::AppState>,
    id: String,
    title: String,
    url: String,
    user_agent: Option<String>,
    enabled: bool,
) -> Result<IptvPlaylistView, String> {
    let playlists = load_playlists(&state.cache_dir);
    let existing = playlists
        .iter()
        .find(|p| p.id == id)
        .ok_or_else(|| "no playlist with that id".to_string())?;
    let mut pl = apply_m3u_edit(existing, &title, &url, user_agent.as_deref(), enabled)?;
    let (channels, epg_urls, skipped) = fetch_m3u_channels(&state.api.client(), &pl).await?;
    if channels.is_empty() {
        return Err(format!(
            "the M3U parsed to no playable channels{}",
            if skipped > 0 {
                format!(" ({skipped} entries had no stream URL)")
            } else {
                String::new()
            }
        ));
    }
    pl.epg_urls = epg_urls;
    pl.updated_at = now_secs();
    // Validation passed: union the fetched catalog over the loaded
    // one (never-delete) and report the merged counts.
    let merged = cache_catalog(
        &state,
        &pl.id.clone(),
        IptvCatalog {
            channels,
            movies: Vec::new(),
            series: Vec::new(),
        },
    );
    pl.count = merged.channels.len();
    pl.movie_count = merged.movies.len();
    pl.series_count = merged.series.len();
    // Reload before saving: the fetch awaited, so replace the slot in
    // the current list rather than saving a stale copy of it.
    let mut playlists = load_playlists(&state.cache_dir);
    let slot = playlists
        .iter_mut()
        .find(|p| p.id == id)
        .ok_or_else(|| "no playlist with that id".to_string())?;
    *slot = pl.clone();
    save_playlists(&state.cache_dir, &playlists);
    Ok(pl.to_public())
}

/// Edit an Xtream Codes playlist: same validation as add
/// (`get_account_info`, then the enabled catalogs) on a trial copy,
/// and only a successful validation replaces the stored playlist — a
/// failure leaves the stored entry and its cached catalog untouched.
/// A blank form password keeps the stored password (it is never sent
/// to the frontend, so the edit form cannot prefill it); a filled one
/// replaces it. Expiry / status / counts / updated time refresh from
/// the panel; the channel browser reads the refreshed catalog.
#[tauri::command]
pub async fn iptv_update_xtream(
    state: State<'_, crate::AppState>,
    id: String,
    form: XtreamForm,
) -> Result<IptvPlaylistView, String> {
    let playlists = load_playlists(&state.cache_dir);
    let existing = playlists
        .iter()
        .find(|p| p.id == id)
        .ok_or_else(|| "no playlist with that id".to_string())?;
    let mut pl = apply_xtream_edit(existing, &form)?;
    let now = now_secs();
    validate_xtream_account(&state.api.client(), &mut pl, now).await?;
    let catalog = fetch_xtream_catalog(&state.api.client(), &pl).await?;
    pl.updated_at = now;
    // Validation passed: union over the loaded catalog
    // (never-delete) and report the merged counts. A failed edit
    // reaches neither the stored entry nor the catalog.
    let merged = cache_catalog(&state, &pl.id.clone(), catalog);
    pl.count = merged.channels.len();
    pl.movie_count = merged.movies.len();
    pl.series_count = merged.series.len();
    // Reload before saving (validation awaited).
    let mut playlists = load_playlists(&state.cache_dir);
    let slot = playlists
        .iter_mut()
        .find(|p| p.id == id)
        .ok_or_else(|| "no playlist with that id".to_string())?;
    *slot = pl.clone();
    save_playlists(&state.cache_dir, &playlists);
    Ok(pl.to_public())
}

/// Delete a saved playlist (and drop its cached catalog and its
/// encrypted last-good catalog file).
#[tauri::command]
pub async fn iptv_delete_playlist(
    state: State<'_, crate::AppState>,
    id: String,
) -> Result<(), String> {
    let mut playlists = load_playlists(&state.cache_dir);
    let before = playlists.len();
    playlists.retain(|p| p.id != id);
    if playlists.len() == before {
        return Err("no playlist with that id".to_string());
    }
    save_playlists(&state.cache_dir, &playlists);
    if let Ok(mut cache) = state.iptv_catalogs.lock() {
        cache.remove(&id);
    }
    crate::last_good::delete_blob(&state.cache_dir, &catalog_last_good_name(&id));
    Ok(())
}

/// Turn a playlist on/off ("Turn on playlist"). A disabled playlist
/// stays listed but is not auto-refreshed and its channels do not play.
#[tauri::command]
pub async fn iptv_set_playlist_enabled(
    state: State<'_, crate::AppState>,
    id: String,
    enabled: bool,
) -> Result<IptvPlaylistView, String> {
    let mut playlists = load_playlists(&state.cache_dir);
    let pl = playlists
        .iter_mut()
        .find(|p| p.id == id)
        .ok_or_else(|| "no playlist with that id".to_string())?;
    pl.enabled = enabled;
    let view = pl.to_public();
    save_playlists(&state.cache_dir, &playlists);
    Ok(view)
}

/// Re-fetch one playlist now (manual Refresh): M3U re-download or
/// Xtream account + catalog re-call. Returns the updated playlist.
/// A failed (or emptied) refetch with a last-good catalog saved
/// returns the stored playlist marked `stale` instead of an
/// error — the channels still show and play; only a failure with
/// nothing saved is an error.
#[tauri::command]
pub async fn iptv_refresh_playlist(
    state: State<'_, crate::AppState>,
    id: String,
) -> Result<IptvPlaylistView, String> {
    let mut playlists = load_playlists(&state.cache_dir);
    let idx = playlists
        .iter()
        .position(|p| p.id == id)
        .ok_or_else(|| "no playlist with that id".to_string())?;
    let mut pl = playlists[idx].clone();
    if let Err(e) = refresh_playlist_catalog(&state, &mut pl).await {
        if warm_catalog_from_disk(&state, &id) {
            eprintln!("[vertex] IPTV refresh failed, serving last-good catalog: {e}");
            let mut view = playlists[idx].to_public();
            view.stale = true;
            return Ok(view);
        }
        return Err(e);
    }
    playlists[idx] = pl.clone();
    save_playlists(&state.cache_dir, &playlists);
    Ok(pl.to_public())
}

/// What the channel browser shows for one playlist: the playlist
/// itself, the live channels (views, no URLs) grouped with counts,
/// and the movies / series lists when the playlist has them.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct IptvBrowse {
    pub playlist: IptvPlaylistView,
    pub groups: Vec<(String, usize)>,
    pub channels: Vec<IptvChannelView>,
    pub movies: Vec<IptvChannelView>,
    pub series: Vec<IptvChannelView>,
    pub total: usize,
    /// True when the catalog shown is past its TTL (last-good copy
    /// revalidating in the background, additive field).
    #[serde(default)]
    pub stale: bool,
}

#[tauri::command]
pub async fn iptv_browse(
    app: tauri::AppHandle,
    state: State<'_, crate::AppState>,
    id: String,
) -> Result<IptvBrowse, String> {
    let playlists = load_playlists(&state.cache_dir);
    let mut pl = playlists
        .iter()
        .find(|p| p.id == id)
        .ok_or_else(|| "no playlist with that id".to_string())?
        .clone();
    if !pl.enabled {
        return Err("this playlist is turned off — turn it on to browse it".to_string());
    }
    // Restart / cold start: warm from the encrypted last-good
    // catalog first, so channels paint instantly and a failed
    // revalidation still shows them (stale-while-revalidate below
    // refreshes a past-TTL copy in the background). This is also
    // what keeps pasted-text M3U playlists alive across restarts:
    // their catalog is the only copy.
    warm_catalog_from_disk(&state, &id);
    // Stale-while-revalidate: due playlists refresh in the
    // background (never blocking this open — previously EVERY due
    // playlist was awaited serially before one channel painted).
    match catalog_age_secs(&state, &id) {
        // Cached catalog (fresh or stale): paint it now. A stale
        // one (past the catalog TTL, or the playlist's update
        // interval elapsed) revalidates in the background; the
        // refreshed catalog lands in the cache + an
        // `iptv:playlists-updated` event, and the next open (or the
        // frontend's silent re-browse) shows it.
        Some(age) => {
            spawn_due_auto_refresh(&app, &state, &playlists);
            if age >= CATALOG_TTL_SECS {
                // Claim-guarded: a no-op when the due-refresh above
                // already claimed this playlist.
                spawn_background_refresh(&app, &state, vec![pl.clone()]);
            }
        }
        // Nothing cached and no last-good copy on disk: this one
        // playlist must be fetched before there is anything to
        // show. Only it is awaited, never the rest.
        None => {
            // Other due playlists still refresh behind this open;
            // this one is fetched in the foreground below, so it is
            // excluded here to avoid a duplicate concurrent fetch.
            let others: Vec<IptvPlaylist> =
                playlists.iter().filter(|p| p.id != id).cloned().collect();
            spawn_due_auto_refresh(&app, &state, &others);
            // If the list-open background refresh is already
            // fetching this playlist, wait for that one fetch to
            // land instead of starting a duplicate (bounded: the
            // fetch itself times out at 30 s; past the bound, or if
            // it failed and released its claim, fetch here).
            let mut claimed = claim_auto_refresh(&id);
            if !claimed {
                for _ in 0..350 {
                    tokio::time::sleep(std::time::Duration::from_millis(100)).await;
                    if catalog_age_secs(&state, &id).is_some() {
                        break;
                    }
                    if claim_auto_refresh(&id) {
                        claimed = true;
                        break;
                    }
                }
            }
            if catalog_age_secs(&state, &id).is_some() {
                // The background fetch landed: pick up its counts.
                if let Some(stored) = load_playlists(&state.cache_dir)
                    .into_iter()
                    .find(|p| p.id == id)
                {
                    pl = stored;
                }
            } else {
                let mut trial = pl.clone();
                let fetched = refresh_playlist_catalog(&state, &mut trial).await;
                if claimed {
                    release_auto_refresh(&id);
                }
                fetched?;
                let mut all = load_playlists(&state.cache_dir);
                if let Some(slot) = all.iter_mut().find(|p| p.id == id) {
                    *slot = trial.clone();
                }
                save_playlists(&state.cache_dir, &all);
                pl = trial;
                // Claim already released above; skip the release
                // below by clearing the flag.
                claimed = false;
            }
            if claimed {
                release_auto_refresh(&id);
            }
        }
    }
    // Build the views under the cache lock — only the view rows
    // (no stream URLs) are cloned out, never the whole catalog.
    let (groups, channels, movies, series, total) = with_catalog(&state, &id, false, |catalog| {
        (
            group_channels(&catalog.channels),
            catalog.channels.iter().map(|c| c.to_view()).collect(),
            catalog.movies.iter().map(|c| c.to_view()).collect(),
            catalog.series.iter().map(|c| c.to_view()).collect(),
            catalog.channels.len(),
        )
    })
    .unwrap_or_default();
    let stale = catalog_age_secs(&state, &id).is_some_and(|age| age >= CATALOG_TTL_SECS);
    Ok(IptvBrowse {
        playlist: pl.to_public(),
        groups,
        channels,
        movies,
        series,
        total,
        stale,
    })
}

/// Episodes of one series (Xtream `get_series_info`), playable rows.
#[tauri::command]
pub async fn iptv_series_episodes(
    state: State<'_, crate::AppState>,
    playlist_id: String,
    series_id: String,
) -> Result<Vec<SeriesEpisode>, String> {
    let playlists = load_playlists(&state.cache_dir);
    let pl = playlists
        .iter()
        .find(|p| p.id == playlist_id)
        .ok_or_else(|| "no playlist with that id".to_string())?;
    if pl.kind != "xtream" {
        return Err("series episodes need an Xtream playlist".to_string());
    }
    let sid = series_id
        .trim_start_matches("series-")
        .parse::<i64>()
        .map_err(|_| "bad series id".to_string())?;
    let server = normalize_xtream_server(&pl.url);
    let mut url = xtream_api_url(&server, "get_series_info", &pl.username, &pl.password);
    url.push_str(&format!("&series_id={sid}"));
    let body = fetch_text(&state.api.client(), &url, &playlist_ua(pl)).await?;
    parse_series_episodes(&body)
}

/// Now/next guide for one channel (Xtream `get_short_epg`, limit 10).
/// M3U playlists have no portal EPG: the XMLTV files from the M3U
/// header are listed on the playlist but not parsed in v0.3.3 (see
/// the report), so this returns an empty list for them.
#[tauri::command]
pub async fn iptv_epg(
    state: State<'_, crate::AppState>,
    playlist_id: String,
    channel_id: String,
) -> Result<Vec<EpgProgram>, String> {
    let playlists = load_playlists(&state.cache_dir);
    let pl = playlists
        .iter()
        .find(|p| p.id == playlist_id)
        .ok_or_else(|| "no playlist with that id".to_string())?;
    if pl.kind != "xtream" || !pl.load_epg {
        return Ok(Vec::new());
    }
    let sid = channel_id
        .trim_start_matches("live-")
        .parse::<i64>()
        .map_err(|_| "bad channel id".to_string())?;
    let server = normalize_xtream_server(&pl.url);
    let mut url = xtream_api_url(&server, "get_short_epg", &pl.username, &pl.password);
    url.push_str(&format!("&stream_id={sid}&limit=10"));
    let body = fetch_text(&state.api.client(), &url, &playlist_ua(pl)).await?;
    parse_short_epg(&body)
}

/// Resolve one imported-playlist item to a loopback proxy URL, in the
/// existing player. `kind` is "live" | "movie" | "series"; for series
/// `item_id` is the episode id (`ep-<n>`). M3U channels play by direct
/// URL through the proxy (with the channel's own User-Agent /
/// Referer when the playlist carries them); Xtream live channels use
/// `{server}/live/{u}/{p}/{id}.{ext}` with the playlist's stream type
/// resolved against the panel's advertised formats.
#[tauri::command]
pub async fn iptv_resolve_channel(
    state: State<'_, crate::AppState>,
    playlist_id: String,
    item_id: String,
    kind: String,
) -> Result<crate::resolve::ResolveResult, String> {
    let playlists = load_playlists(&state.cache_dir);
    let pl = playlists
        .iter()
        .find(|p| p.id == playlist_id)
        .ok_or_else(|| "no playlist with that id".to_string())?
        .clone();
    if !pl.enabled {
        return Err("this playlist is turned off — turn it on to play it".to_string());
    }
    // The item must be findable in the catalog. A cold start warms
    // it from the encrypted last-good copy; a past-TTL catalog
    // re-fetches, but a failed (or emptied) refetch falls back to
    // the last-good catalog instead of failing playback. Only the
    // one item is cloned out of the cache, never the whole
    // catalog. A series episode needs no catalog row (its URL is
    // built from the episode id), so it skips the fetch entirely.
    let needs_item = !(pl.kind == "xtream" && kind == "series");
    let item = if needs_item {
        warm_catalog_from_disk(&state, &playlist_id);
        if !catalog_is_fresh(&state, &playlist_id) {
            let mut trial = pl.clone();
            if let Err(e) = refresh_playlist_catalog(&state, &mut trial).await {
                if catalog_age_secs(&state, &playlist_id).is_none() {
                    return Err(e);
                }
                eprintln!("[vertex] IPTV catalog refresh failed, playing from last-good: {e}");
            }
        }
        // M3U items all live in the channels list, whatever `kind`
        // the caller sent (the old whole-catalog lookup did the same).
        let lookup_kind = if pl.kind == "xtream" { &kind } else { "live" };
        find_cached_item(&state, &playlist_id, lookup_kind, &item_id)
    } else {
        None
    };
    let (url, headers, title, stream_type, ext_hint) = if pl.kind == "xtream" {
        let server = normalize_xtream_server(&pl.url);
        let format = resolve_xtream_format(&pl.allowed_formats, &pl.stream_type);
        match kind.as_str() {
            "movie" => {
                let item = item.ok_or_else(|| "movie not found in this playlist".to_string())?;
                let sid = item
                    .stream_id
                    .ok_or_else(|| "movie has no stream id".to_string())?;
                let ext = if item.container_ext.is_empty() {
                    "mp4".to_string()
                } else {
                    item.container_ext
                };
                let url = if item.direct_source.starts_with("http") {
                    item.direct_source
                } else {
                    xtream_movie_url(&server, &pl.username, &pl.password, sid, &ext)
                };
                (url, HashMap::new(), item.name, "movie".to_string(), ext)
            }
            "series" => {
                let ep_id = item_id
                    .trim_start_matches("ep-")
                    .parse::<i64>()
                    .map_err(|_| "bad episode id".to_string())?;
                // Episode extension: look it up from the series info
                // would cost a call; the stored catalog has no episode
                // rows, so default mp4 and let the sniff correct it.
                let url = xtream_series_url(&server, &pl.username, &pl.password, ep_id, "mp4");
                (
                    url,
                    HashMap::new(),
                    format!("Episode {ep_id}"),
                    "series".to_string(),
                    "mp4".to_string(),
                )
            }
            _ => {
                let item = item.ok_or_else(|| "channel not found in this playlist".to_string())?;
                let sid = item
                    .stream_id
                    .ok_or_else(|| "channel has no stream id".to_string())?;
                let url = if item.direct_source.starts_with("http") {
                    item.direct_source
                } else {
                    xtream_live_url(&server, &pl.username, &pl.password, sid, &format)
                };
                let mut headers = HashMap::new();
                headers.insert("User-Agent".to_string(), playlist_ua(&pl));
                (url, headers, item.name, "live".to_string(), format)
            }
        }
    } else {
        let item = item.ok_or_else(|| "channel not found in this playlist".to_string())?;
        if item.url.trim().is_empty() {
            return Err("this channel has no stream URL".to_string());
        }
        let mut headers = HashMap::new();
        let ua = if item.user_agent.is_empty() {
            playlist_ua(&pl)
        } else {
            item.user_agent
        };
        headers.insert("User-Agent".to_string(), ua);
        if !item.referrer.is_empty() {
            headers.insert("Referer".to_string(), item.referrer);
        }
        let ext = item
            .url
            .split(['?', '#'])
            .next()
            .unwrap_or("")
            .rsplit('.')
            .next()
            .unwrap_or("")
            .to_ascii_lowercase();
        (item.url, headers, item.name, "live".to_string(), ext)
    };
    let (url, drm) = crate::resolve::extract_drm(&url);
    // Kind by extension first (Xtream .ts / M3U .ts need the mpegts
    // engine, not hls.js), else the ranged sniff.
    let kind = if ext_hint.eq_ignore_ascii_case("ts") {
        StreamKind::Ts
    } else if ext_hint.eq_ignore_ascii_case("m3u8") {
        StreamKind::Hls
    } else if ext_hint.eq_ignore_ascii_case("mp4") {
        StreamKind::Mp4
    } else {
        crate::resolve::sniff_kind(&state.api.client(), &url, &headers, &stream_type).await
    };
    let (proxy_url, _token) =
        hls::register_session(&state.proxy, url, headers, kind.clone(), drm.clone());
    Ok(crate::resolve::ResolveResult {
        proxy_url,
        title,
        stream_type,
        kind: kind.as_str().to_string(),
        drm,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE_M3U: &str = "#EXTM3U x-tvg-url=\"https://example.invalid/epg.xml,https://example.invalid/epg2.xml\"\n\
        #EXTINF:-1 tvg-id=\"sky1\" tvg-name=\"Sky One\" tvg-logo=\"https://example.invalid/l.png\" group-title=\"Sports\" catchup=\"default\" http-user-agent=\"UA/1\",Sky Sports 1\n\
        https://example.invalid/sky1.m3u8\n\
        #EXTINF:-1 tvg-id=\"news1\" group-title=\"News;World\",News One\n\
        https://example.invalid/n1.m3u8|User-Agent=CustomUA/2&Referer=https://example.invalid/\n\
        #EXTINF:-1 tvg-id=\"\" group-title=\"\",Nameless\n\
        https://example.invalid/n2.ts\n\
        #EXTINF:-1 tvg-id=\"dead\" group-title=\"Sports\",Dead Entry\n\
        #EXTINF:-1 tvg-id=\"vlc1\" group-title=\"Sports\",VLC UA\n\
        #EXTVLCOPT:http-user-agent=VLCUA/3\n\
        https://example.invalid/vlc.m3u8\n";

    #[test]
    fn m3u_full_parse_groups_pipe_vlcopt_and_epg_header() {
        let (chans, epg_urls, skipped) = parse_m3u_full(SAMPLE_M3U);
        // The entry with no URL line is skipped, not kept.
        assert_eq!(skipped, 1);
        assert_eq!(chans.len(), 4);
        assert_eq!(chans[0].id, "sky1");
        assert_eq!(chans[0].name, "Sky Sports 1");
        assert_eq!(chans[0].group, "Sports");
        assert_eq!(chans[0].logo, "https://example.invalid/l.png");
        assert_eq!(chans[0].user_agent, "UA/1");
        assert_eq!(chans[0].url, "https://example.invalid/sky1.m3u8");
        // Pipe params: URL cut at `|`, UA + referer captured.
        assert_eq!(chans[1].id, "news1");
        assert_eq!(chans[1].group, "News"); // first of "News;World"
        assert_eq!(chans[1].url, "https://example.invalid/n1.m3u8");
        assert_eq!(chans[1].user_agent, "CustomUA/2");
        assert_eq!(chans[1].referrer, "https://example.invalid/");
        // Missing id + group: generated id, "Ungrouped".
        assert_eq!(chans[2].id, "ch-2");
        assert_eq!(chans[2].name, "Nameless");
        assert_eq!(chans[2].group, "Ungrouped");
        // #EXTVLCOPT UA applies to the pending entry.
        assert_eq!(chans[3].user_agent, "VLCUA/3");
        // Header EPG URLs harvested.
        assert_eq!(
            epg_urls,
            vec![
                "https://example.invalid/epg.xml".to_string(),
                "https://example.invalid/epg2.xml".to_string()
            ]
        );
        // Grouping counts, first-seen order.
        let groups = group_channels(&chans);
        assert_eq!(
            groups,
            vec![
                ("Sports".to_string(), 2),
                ("News".to_string(), 1),
                ("Ungrouped".to_string(), 1),
            ]
        );
        assert!(parse_m3u_full("#EXTM3U\n").0.is_empty());
    }

    #[test]
    fn extinf_name_ignores_commas_inside_quoted_attrs() {
        // Regression (v0.3.3 VM check): the DMAX entry's http-user-agent
        // contains "(KHTML, like Gecko)" — a naive first-comma split
        // named the channel "like Gecko) Chrome/156.0.0.0 …".
        let text = "#EXTM3U\n#EXTINF:-1 tvg-id=\"dmax\" tvg-logo=\"https://example.invalid/d.png\" http-user-agent=\"Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/156.0.0.0 Safari/537.36\" group-title=\"Lifestyle\",DMAX (Spain)\nhttps://example.invalid/dmax.m3u8\n";
        let (chans, _, _) = parse_m3u_full(text);
        assert_eq!(chans.len(), 1);
        assert_eq!(chans[0].name, "DMAX (Spain)");
        assert_eq!(chans[0].group, "Lifestyle");
        assert!(chans[0].user_agent.contains("like Gecko"));
        assert_eq!(
            extinf_display_name("-1 tvg-id=\"x\",Plain Name"),
            "Plain Name"
        );
        assert_eq!(extinf_display_name("-1"), "");
    }

    #[test]
    fn pipe_params_without_known_keys_keep_the_url() {
        let (url, ua, referer) = split_pipe_params("https://example.invalid/x.m3u8|Foo=bar");
        assert_eq!(url, "https://example.invalid/x.m3u8|Foo=bar");
        assert!(ua.is_empty() && referer.is_empty());
        let (url, ua, _) = split_pipe_params("https://example.invalid/x.ts|User-Agent=A%20B");
        assert_eq!(url, "https://example.invalid/x.ts");
        assert_eq!(ua, "A%20B");
    }

    #[test]
    fn xtream_server_normalisation() {
        assert_eq!(
            normalize_xtream_server("  example.com:8080/ "),
            "http://example.com:8080"
        );
        assert_eq!(
            normalize_xtream_server("https://panel.example.com/player_api.php"),
            "https://panel.example.com"
        );
        assert_eq!(
            normalize_xtream_server("http://host/panel_api.php"),
            "http://host"
        );
        assert_eq!(
            normalize_xtream_server("http://host/sub/get.php"),
            "http://host/sub"
        );
        assert_eq!(normalize_xtream_server(""), "");
    }

    #[test]
    fn xtream_url_building_and_format_rule() {
        let server = "http://panel.example.com";
        assert_eq!(
            xtream_api_url(server, "get_account_info", "user", "p@ss"),
            "http://panel.example.com/player_api.php?action=get_account_info&username=user&password=p%40ss"
        );
        assert_eq!(
            xtream_live_url(server, "user", "p@ss", 42, "m3u8"),
            "http://panel.example.com/live/user/p%40ss/42.m3u8"
        );
        assert_eq!(
            xtream_movie_url(server, "u", "p", 7, "mkv"),
            "http://panel.example.com/movie/u/p/7.mkv"
        );
        assert_eq!(
            xtream_movie_url(server, "u", "p", 7, ""),
            "http://panel.example.com/movie/u/p/7.mp4"
        );
        assert_eq!(
            xtream_series_url(server, "u", "p", 99, "mp4"),
            "http://panel.example.com/series/u/p/99.mp4"
        );
        // Format rule: auto prefers m3u8, then ts, then first advertised.
        assert_eq!(
            resolve_xtream_format(&["m3u8".to_string(), "ts".to_string()], "auto"),
            "m3u8"
        );
        assert_eq!(resolve_xtream_format(&["ts".to_string()], "auto"), "ts");
        assert_eq!(resolve_xtream_format(&["mp4".to_string()], "auto"), "mp4");
        assert_eq!(resolve_xtream_format(&[], "auto"), "m3u8");
        // Manual choice honoured when advertised, else first advertised.
        assert_eq!(
            resolve_xtream_format(&["m3u8".to_string(), "ts".to_string()], "ts"),
            "ts"
        );
        assert_eq!(resolve_xtream_format(&["m3u8".to_string()], "ts"), "m3u8");
    }

    #[test]
    fn xtream_account_parse_and_status() {
        let body = serde_json::json!({
            "user_info": {
                "auth": 1, "status": "Active", "exp_date": "1893456000",
                "username": "user", "max_connections": "2",
                "allowed_output_formats": ["m3u8", "ts"]
            },
            "server_info": {"timezone": "Europe/London", "url": "http://panel.example.com"}
        })
        .to_string();
        let acct = parse_xtream_account(&body).expect("parses");
        assert!(acct.auth);
        assert_eq!(acct.exp_date, Some(1893456000));
        assert_eq!(acct.timezone, "Europe/London");
        assert_eq!(acct.allowed_formats, vec!["m3u8", "ts"]);
        assert_eq!(xtream_account_status(&acct, 1764600000), "active");
        // Past expiry beats an "Active" status text.
        let mut expired = acct.clone();
        expired.exp_date = Some(1000000000);
        assert_eq!(xtream_account_status(&expired, 1764600000), "expired");
        // auth 0 -> inactive even with a future expiry.
        let mut inactive = acct.clone();
        inactive.auth = false;
        assert_eq!(xtream_account_status(&inactive, 1764600000), "inactive");
        // exp_date 0 / missing = no expiry.
        let body =
            serde_json::json!({"user_info": {"auth": 1, "status": "Active", "exp_date": "0"}})
                .to_string();
        let acct = parse_xtream_account(&body).expect("parses");
        assert_eq!(acct.exp_date, None);
        // Missing user_info is an error naming the step.
        assert!(parse_xtream_account(r#"{"server_info": {}}"#).is_err());
        // Non-JSON is an error.
        assert!(parse_xtream_account("not json").is_err());
    }

    #[test]
    fn xtream_catalog_parsing() {
        let cats = serde_json::json!([
            {"category_id": "1", "category_name": "Sports"},
            {"category_id": 2, "category_name": "News"}
        ])
        .to_string();
        let parsed = parse_xtream_categories(&cats).expect("parses");
        assert_eq!(parsed.len(), 2);
        assert!(parse_xtream_categories(r#"{"error": "x"}"#).is_err());
        let mut map: HashMap<String, String> = HashMap::new();
        for (id, name) in parsed {
            map.insert(id, name);
        }
        let live = serde_json::json!([
            {"num": 1, "name": "Sky 1", "stream_type": "live", "stream_id": 42,
             "stream_icon": "https://example.invalid/i.png", "category_id": "1",
             "epg_channel_id": "sky1", "direct_source": ""},
            {"num": 2, "name": "NoCat", "stream_type": "live", "stream_id": 43,
             "stream_icon": "", "category_id": "99", "epg_channel_id": ""}
        ])
        .to_string();
        let chans = parse_xtream_live(&live, &map).expect("parses");
        assert_eq!(chans.len(), 2);
        assert_eq!(chans[0].id, "live-42");
        assert_eq!(chans[0].group, "Sports");
        assert_eq!(chans[0].epg_id, "sky1");
        assert_eq!(chans[1].group, "All"); // unknown category -> All
        let vod = serde_json::json!([
            {"name": "Film", "stream_id": 7, "category_id": 2, "container_extension": "mkv",
             "stream_icon": "", "direct_source": "https://cdn.example.invalid/f.mp4"}
        ])
        .to_string();
        let movies = parse_xtream_vod(&vod, &map).expect("parses");
        assert_eq!(movies[0].id, "movie-7");
        assert_eq!(movies[0].container_ext, "mkv");
        assert_eq!(movies[0].direct_source, "https://cdn.example.invalid/f.mp4");
        let series = serde_json::json!([
            {"name": "Show", "series_id": 9, "category_id": "1", "cover": ""}
        ])
        .to_string();
        let shows = parse_xtream_series(&series, &map).expect("parses");
        assert_eq!(shows[0].id, "series-9");
        assert_eq!(shows[0].kind, "series");
    }

    #[test]
    fn series_episodes_and_short_epg_parsing() {
        let body = serde_json::json!({
            "seasons": [{"season_number": 1, "episodes": [
                {"id": 101, "title": "Pilot", "episode_num": 1, "container_extension": "mp4"},
                {"id": 102, "title": "Second", "episode_num": 2, "container_extension": "mkv"}
            ]}]
        })
        .to_string();
        let eps = parse_series_episodes(&body).expect("parses");
        assert_eq!(eps.len(), 2);
        assert_eq!(eps[0].id, "ep-101");
        assert_eq!(eps[1].container_ext, "mkv");
        // get_short_epg titles/descriptions are base64.
        let title = B64.encode("Evening News");
        let desc = B64.encode("Top stories");
        let epg = serde_json::json!({"epg_listings": [
            {"title": title, "description": desc, "start": "2026-12-04 18:00:00",
             "end": "2026-12-04 19:00:00", "start_timestamp": 1764871200, "end_timestamp": 1764874800},
            {"title": "Plain Title", "description": "", "start": "", "end": "",
             "start_timestamp": 1764874800, "end_timestamp": 1764878400}
        ]})
        .to_string();
        let progs = parse_short_epg(&epg).expect("parses");
        assert_eq!(progs.len(), 2);
        assert_eq!(progs[0].title, "Evening News");
        assert_eq!(progs[0].description, "Top stories");
        assert_eq!(progs[1].title, "Plain Title");
    }

    #[test]
    fn catalog_last_good_round_trip_encrypted() {
        let dir = std::env::temp_dir().join("vertex-iptv-catalog-last-good-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let channel = IptvChannel {
            id: "live-1".to_string(),
            name: "Chan One".to_string(),
            logo: String::new(),
            group: "Sports".to_string(),
            url: "https://example.invalid/secret-stream.m3u8".to_string(),
            user_agent: "UA/1.0".to_string(),
            referrer: String::new(),
            stream_id: Some(1),
            epg_id: String::new(),
            container_ext: String::new(),
            direct_source: String::new(),
            kind: "live".to_string(),
            has_archive: true,
            archive_days: 7,
        };
        let catalog = IptvCatalog {
            channels: vec![channel],
            movies: Vec::new(),
            series: Vec::new(),
        };
        persist_catalog(&dir, "pl-1", &catalog);
        // On disk the catalog is encrypted: no stream URL visible,
        // and the file name carries no playlist id.
        let name = catalog_last_good_name("pl-1");
        assert!(!name.contains("pl-1"));
        let raw = std::fs::read(dir.join(&name)).unwrap();
        assert!(!raw.windows(7).any(|w| w == b"example"));
        assert!(!raw.windows(7).any(|w| w == b"secret-"));
        // Round trip preserves the playable fields.
        let (loaded, saved_at) = load_last_good_catalog(&dir, "pl-1").unwrap();
        assert!(saved_at > 0);
        assert_eq!(loaded.channels.len(), 1);
        assert_eq!(
            loaded.channels[0].url,
            "https://example.invalid/secret-stream.m3u8"
        );
        assert_eq!(loaded.channels[0].stream_id, Some(1));
        assert!(loaded.channels[0].has_archive);
        assert_eq!(loaded.channels[0].archive_days, 7);
        // Another playlist has no saved catalog; deleting the slot
        // (playlist delete) removes it.
        assert!(load_last_good_catalog(&dir, "pl-2").is_none());
        crate::last_good::delete_blob(&dir, &name);
        assert!(load_last_good_catalog(&dir, "pl-1").is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn update_intervals_and_playlist_persistence_roundtrip() {
        assert_eq!(update_interval_secs("daily"), Some(86_400));
        assert_eq!(update_interval_secs("3days"), Some(3 * 86_400));
        assert_eq!(update_interval_secs("weekly"), Some(7 * 86_400));
        assert_eq!(update_interval_secs("monthly"), Some(30 * 86_400));
        assert_eq!(update_interval_secs("never"), None);
        assert_eq!(update_interval_secs("bogus"), None);
        // Persist + reload: credentials survive, the public view
        // never carries the password.
        let dir = std::env::temp_dir().join("vertex-iptv-persist-test");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let pl = IptvPlaylist {
            id: "pl-1".to_string(),
            kind: "xtream".to_string(),
            title: "Test".to_string(),
            url: "http://panel.example.com".to_string(),
            username: "user".to_string(),
            password: "s3cret".to_string(),
            enabled: true,
            use_default_ua: true,
            user_agent: String::new(),
            update_interval: "daily".to_string(),
            enable_channels: true,
            enable_movies: true,
            enable_series: false,
            stream_type: "ts".to_string(),
            archive_duration: "auto".to_string(),
            load_epg: true,
            use_all_guides: true,
            count: 214,
            movie_count: 12,
            series_count: 0,
            updated_at: 1764600000,
            created_at: 1764600000,
            expires_at: Some(1893456000),
            status: Some("active".to_string()),
            epg_urls: vec![],
            server_timezone: Some("Europe/London".to_string()),
            allowed_formats: vec!["m3u8".to_string(), "ts".to_string()],
        };
        // Legacy fallback (v0.4.0 rename): a pre-rename krira_iptv.json
        // with no vertex_iptv.json beside it still loads.
        let _ = std::fs::write(
            dir.join(LEGACY_IPTV_FILE),
            serde_json::to_string(std::slice::from_ref(&pl)).expect("playlist serializes"),
        );
        let legacy_loaded = load_playlists(&dir);
        assert_eq!(legacy_loaded.len(), 1);
        assert_eq!(legacy_loaded[0].id, "pl-1");
        // Saving writes the new name; the legacy file is left untouched.
        save_playlists(&dir, std::slice::from_ref(&pl));
        assert!(dir.join(IPTV_FILE).exists());
        let loaded = load_playlists(&dir);
        assert_eq!(loaded.len(), 1);
        assert_eq!(loaded[0].password, "s3cret");
        assert_eq!(loaded[0].count, 214);
        assert_eq!(loaded[0].stream_type, "ts");
        let view = loaded[0].to_public();
        let view_json = serde_json::to_string(&view).expect("view serializes");
        assert!(
            !view_json.contains("s3cret"),
            "password must not leak into the view"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn seed_test_dir(tag: &str) -> std::path::PathBuf {
        let dir = std::env::temp_dir().join(format!("vertex-iptv-seed-test-{tag}"));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).expect("seed test dir");
        dir
    }

    fn user_playlist() -> IptvPlaylist {
        let mut pl = preset_playlist(&SPORTS_PRESETS[0], 1_764_600_000);
        pl.id = "pl-user".to_string();
        pl.title = "My Playlist".to_string();
        pl.url = "https://example.invalid/mine.m3u".to_string();
        pl.count = 42;
        pl.updated_at = 1_764_600_000;
        pl
    }

    #[test]
    fn fresh_install_seeds_all_presets_once_and_deletion_is_permanent() {
        let dir = seed_test_dir("fresh");
        assert_eq!(ensure_preset_seeds(&dir, false), SeedAction::Seed);
        let playlists = load_playlists(&dir);
        assert_eq!(playlists.len(), 3);
        // Preset order, ordinary M3U fields, never fetched yet
        // (count fills on first list open via refresh_due).
        for (pl, preset) in playlists.iter().zip(SPORTS_PRESETS.iter()) {
            assert_eq!(pl.title, preset.title);
            assert_eq!(pl.kind, "m3u");
            assert_eq!(pl.url, preset.url);
            assert!(pl.enabled);
            assert!(pl.enable_channels);
            assert!(!pl.enable_movies);
            assert!(!pl.enable_series);
            assert!(pl.load_epg);
            assert_eq!(pl.stream_type, "m3u8");
            assert_eq!(pl.update_interval, "daily");
            assert_eq!(pl.count, 0);
            assert_eq!(pl.updated_at, 0);
            assert_eq!(pl.to_public().preset_key.as_deref(), Some(preset.key));
        }
        assert!(dir.join(SEED_FILE).exists());
        assert!(dir.join(SPORTS_PRESETS_SEED_FILE).exists());
        assert!(missing_presets(&playlists).is_empty());
        // Relaunch: no duplicates.
        assert_eq!(ensure_preset_seeds(&dir, false), SeedAction::Nothing);
        assert_eq!(load_playlists(&dir).len(), 3);
        // User deletes every preset: relaunch must not bring any back.
        save_playlists(&dir, &[]);
        assert_eq!(ensure_preset_seeds(&dir, false), SeedAction::Nothing);
        assert!(load_playlists(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn existing_user_gets_new_presets_appended_once_order_preserved() {
        // v0.4.3 user: Free IPTV seed flag set, own playlist first,
        // Free IPTV second. Upgrade appends the two new presets
        // after them, existing entries and order untouched.
        let dir = seed_test_dir("existing-append");
        let free = preset_playlist(&SPORTS_PRESETS[0], 1_764_600_000);
        save_playlists(&dir, &[user_playlist(), free]);
        std::fs::write(dir.join(SEED_FILE), "{}").unwrap();
        assert_eq!(
            ensure_preset_seeds(&dir, true),
            SeedAction::AppendPresets(2)
        );
        let playlists = load_playlists(&dir);
        let titles: Vec<&str> = playlists.iter().map(|p| p.title.as_str()).collect();
        assert_eq!(
            titles,
            [
                "My Playlist",
                "Free IPTV",
                "Streamline Sports",
                "FreeSports"
            ]
        );
        assert_eq!(playlists[0].count, 42);
        assert!(dir.join(SPORTS_PRESETS_SEED_FILE).exists());
        // Second launch adds nothing.
        assert_eq!(ensure_preset_seeds(&dir, true), SeedAction::Nothing);
        assert_eq!(load_playlists(&dir).len(), 4);
        // Deleting the new presets afterwards is permanent.
        save_playlists(&dir, &[user_playlist()]);
        assert_eq!(ensure_preset_seeds(&dir, true), SeedAction::Nothing);
        assert_eq!(load_playlists(&dir).len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn existing_user_who_deleted_free_iptv_does_not_get_it_back() {
        // Deleted Free IPTV before the upgrade: only the two new
        // presets are appended, Free IPTV stays deleted (manual
        // restore only).
        let dir = seed_test_dir("existing-deleted-free");
        save_playlists(&dir, &[user_playlist()]);
        std::fs::write(dir.join(SEED_FILE), "{}").unwrap();
        assert_eq!(
            ensure_preset_seeds(&dir, true),
            SeedAction::AppendPresets(2)
        );
        let playlists = load_playlists(&dir);
        assert!(find_preset(&playlists, &SPORTS_PRESETS[0]).is_none());
        assert_eq!(missing_presets(&playlists).len(), 1);
        assert_eq!(missing_presets(&playlists)[0].key, "free-iptv");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn pre_seed_existing_user_appends_new_presets_without_free_iptv() {
        // Playlists exist but no seed flags at all (pre-v0.4.0 user):
        // no surprise Free IPTV, the two new presets append once,
        // both flags are recorded.
        let dir = seed_test_dir("pre-seed-existing");
        save_playlists(&dir, &[user_playlist()]);
        assert_eq!(
            ensure_preset_seeds(&dir, true),
            SeedAction::AppendPresets(2)
        );
        let playlists = load_playlists(&dir);
        assert_eq!(playlists.len(), 3);
        assert!(find_preset(&playlists, &SPORTS_PRESETS[0]).is_none());
        assert!(dir.join(SEED_FILE).exists());
        assert!(dir.join(SPORTS_PRESETS_SEED_FILE).exists());
        assert_eq!(ensure_preset_seeds(&dir, true), SeedAction::Nothing);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn renamed_same_url_preset_is_not_duplicated_on_upgrade() {
        // User already added Streamline by hand under another name:
        // only FreeSports is appended.
        let dir = seed_test_dir("renamed-preset");
        let mut mine = preset_playlist(&SPORTS_PRESETS[1], 1_764_600_000);
        mine.title = "My Sports".to_string();
        mine.url = "HTTPS://CDN.JSDELIVR.NET/gh/streamline-iptv/iptv-playlists@dist/categories/sports.m3u/".to_string();
        save_playlists(&dir, &[user_playlist(), mine]);
        std::fs::write(dir.join(SEED_FILE), "{}").unwrap();
        assert_eq!(
            ensure_preset_seeds(&dir, true),
            SeedAction::AppendPresets(1)
        );
        let playlists = load_playlists(&dir);
        assert_eq!(playlists.len(), 3);
        assert_eq!(playlists[1].title, "My Sports");
        assert_eq!(playlists[2].title, "FreeSports");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn prior_empty_state_still_gets_new_presets_once() {
        // State file present, list empty (deleted everything before
        // this feature): the new presets still append once — that is
        // the upgrade offer — then deletion is permanent.
        let dir = seed_test_dir("prior-empty");
        std::fs::write(dir.join(IPTV_FILE), "[]").unwrap();
        std::fs::write(dir.join(SEED_FILE), "{}").unwrap();
        assert_eq!(
            ensure_preset_seeds(&dir, false),
            SeedAction::AppendPresets(2)
        );
        assert_eq!(load_playlists(&dir).len(), 2);
        save_playlists(&dir, &[]);
        assert_eq!(ensure_preset_seeds(&dir, false), SeedAction::Nothing);
        assert!(load_playlists(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_state_is_never_overwritten_and_no_flag_recorded() {
        let dir = seed_test_dir("prior-corrupt");
        std::fs::write(dir.join(IPTV_FILE), "{not json").unwrap();
        assert_eq!(ensure_preset_seeds(&dir, true), SeedAction::Nothing);
        assert_eq!(
            std::fs::read_to_string(dir.join(IPTV_FILE)).unwrap(),
            "{not json"
        );
        // No flags: once the user repairs the file, seeding can run.
        assert!(!dir.join(SEED_FILE).exists());
        assert!(!dir.join(SPORTS_PRESETS_SEED_FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn legacy_state_appends_presets_preserving_legacy_entries() {
        // Pre-rename file in the app-data dir (migration normally
        // copies it across first; the read fallback covers the rest).
        let dir = seed_test_dir("legacy");
        std::fs::write(
            dir.join(LEGACY_IPTV_FILE),
            serde_json::to_string(&[user_playlist()]).unwrap(),
        )
        .unwrap();
        assert_eq!(
            ensure_preset_seeds(&dir, true),
            SeedAction::AppendPresets(2)
        );
        let playlists = load_playlists(&dir);
        assert_eq!(playlists.len(), 3);
        assert_eq!(playlists[0].title, "My Playlist");
        let _ = std::fs::remove_dir_all(&dir);
        // Legacy state exists elsewhere but migration has not copied
        // it into this dir (main reports prior state, dir is empty):
        // create nothing and record no flag, so a later successful
        // migration is not blocked and the append still happens then.
        let dir = seed_test_dir("legacy-blocked");
        assert_eq!(ensure_preset_seeds(&dir, true), SeedAction::Nothing);
        assert!(!dir.join(IPTV_FILE).exists());
        assert!(!dir.join(SEED_FILE).exists());
        assert!(!dir.join(SPORTS_PRESETS_SEED_FILE).exists());
        assert!(load_playlists(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn corrupt_seed_flags_count_as_seeded() {
        let dir = seed_test_dir("corrupt-flag");
        std::fs::write(dir.join(SEED_FILE), "garbage").unwrap();
        std::fs::write(dir.join(SPORTS_PRESETS_SEED_FILE), "garbage").unwrap();
        assert_eq!(ensure_preset_seeds(&dir, false), SeedAction::Nothing);
        assert!(load_playlists(&dir).is_empty());
        assert!(!dir.join(IPTV_FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn unwritable_app_data_neither_crashes_nor_sets_flags() {
        // cache_dir is a regular file: every write under it fails.
        let dir = seed_test_dir("unwritable");
        let file_dir = dir.join("not-a-dir");
        std::fs::write(&file_dir, "x").unwrap();
        assert_eq!(ensure_preset_seeds(&file_dir, false), SeedAction::Nothing);
        assert!(!file_dir.join(SEED_FILE).exists());
        assert!(!file_dir.join(SPORTS_PRESETS_SEED_FILE).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn preset_identification_matches_url_not_name() {
        for preset in SPORTS_PRESETS {
            let seeded = preset_playlist(preset, 1_764_600_000);
            assert_eq!(playlist_preset_key(&seeded), Some(preset.key));
            assert_eq!(seeded.to_public().preset_key.as_deref(), Some(preset.key));
            // Renamed copy: still present, restore must not duplicate.
            let mut renamed = seeded.clone();
            renamed.title = "Sports (mine)".to_string();
            assert_eq!(playlist_preset_key(&renamed), Some(preset.key));
            // Name alone is not identity.
            let mut named_only = user_playlist();
            named_only.title = preset.title.to_string();
            assert_eq!(playlist_preset_key(&named_only), None);
            assert_eq!(named_only.to_public().preset_key, None);
            // An Xtream entry never counts, whatever its server URL.
            let mut xtream = seeded.clone();
            xtream.kind = "xtream".to_string();
            assert_eq!(playlist_preset_key(&xtream), None);
        }
        // URL variants a user might paste by hand still count:
        // trailing slash, scheme/host case, default port, padding.
        let seeded = preset_playlist(&SPORTS_PRESETS[0], 1_764_600_000);
        for url in [
            "https://iptv-org.github.io/iptv/categories/sports.m3u/",
            "HTTPS://IPTV-ORG.GITHUB.IO/iptv/categories/sports.m3u",
            "https://iptv-org.github.io:443/iptv/categories/sports.m3u",
            "  https://iptv-org.github.io/iptv/categories/sports.m3u  ",
        ] {
            let mut pl = seeded.clone();
            pl.url = url.to_string();
            assert_eq!(
                playlist_preset_key(&pl),
                Some("free-iptv"),
                "variant should match: {url}"
            );
        }
        // Different path case / scheme / query: different entry.
        for url in [
            "https://iptv-org.github.io/iptv/categories/Sports.m3u",
            "http://iptv-org.github.io/iptv/categories/sports.m3u",
            "https://iptv-org.github.io/iptv/categories/sports.m3u?x=1",
            "https://iptv-org.github.io/iptv/index.m3u",
            "",
        ] {
            let mut pl = seeded.clone();
            pl.url = url.to_string();
            assert_eq!(playlist_preset_key(&pl), None, "should not match: {url}");
        }
        // missing_presets over mixed lists, in preset order.
        assert_eq!(missing_presets(&[]).len(), 3);
        assert_eq!(missing_presets(&[user_playlist()]).len(), 3);
        let mut renamed = preset_playlist(&SPORTS_PRESETS[2], 1_764_600_000);
        renamed.title = "Mine".to_string();
        let missing = missing_presets(&[user_playlist(), renamed]);
        let keys: Vec<&str> = missing.iter().map(|p| p.key).collect();
        assert_eq!(keys, ["free-iptv", "streamline-sports"]);
        assert!(preset_by_key("freesports").is_some());
        assert!(preset_by_key("nope").is_none());
    }

    #[test]
    fn restore_recreates_preset_fields_and_stays_seed_once() {
        // The restored entry is field-for-field the seed (the command
        // builds it with preset_playlist), for every preset, and
        // restoring does not touch the seed flags: after delete +
        // restore + delete, a relaunch still does not reseed.
        let dir = seed_test_dir("restore");
        assert_eq!(ensure_preset_seeds(&dir, false), SeedAction::Seed);
        save_playlists(&dir, &[]); // user deletes every preset
        for preset in SPORTS_PRESETS {
            let restored = preset_playlist(preset, now_secs());
            assert_eq!(restored.title, preset.title);
            assert_eq!(restored.kind, "m3u");
            assert_eq!(restored.url, preset.url);
            assert!(restored.enabled);
            assert_eq!(restored.update_interval, "daily");
            assert_eq!(restored.count, 0);
            assert_eq!(restored.updated_at, 0);
            save_playlists(&dir, std::slice::from_ref(&restored));
            assert!(find_preset(&load_playlists(&dir), preset).is_some());
            assert_eq!(missing_presets(&load_playlists(&dir)).len(), 2);
        }
        save_playlists(&dir, &[]); // deleted again
        assert_eq!(ensure_preset_seeds(&dir, false), SeedAction::Nothing);
        assert!(load_playlists(&dir).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn xtream_playlist() -> IptvPlaylist {
        let mut pl = preset_playlist(&SPORTS_PRESETS[0], 1_764_600_000);
        pl.id = "pl-xt".to_string();
        pl.kind = "xtream".to_string();
        pl.title = "My Xtream".to_string();
        pl.url = "http://panel.example.com:8080".to_string();
        pl.username = "user1".to_string();
        pl.password = "stored-secret".to_string();
        pl.update_interval = "weekly".to_string();
        pl.enable_movies = true;
        pl.enable_series = true;
        pl.stream_type = "ts".to_string();
        pl.count = 214;
        pl.movie_count = 12;
        pl.series_count = 3;
        pl.updated_at = 1_764_600_000;
        pl
    }

    fn xtream_form(password: &str) -> XtreamForm {
        XtreamForm {
            title: "Renamed Xtream".to_string(),
            username: "user2".to_string(),
            password: password.to_string(),
            server: "panel2.example.com:9000/".to_string(),
            use_default_ua: false,
            enabled: false,
            update_interval: "monthly".to_string(),
            enable_channels: true,
            enable_movies: false,
            enable_series: true,
            stream_type: "m3u8".to_string(),
            archive_duration: "7".to_string(),
            load_epg: false,
            use_all_guides: false,
        }
    }

    #[test]
    fn xtream_edit_blank_password_keeps_stored_filled_replaces() {
        let existing = xtream_playlist();
        // Blank password (the edit form always starts blank — the
        // stored password never reaches the frontend): kept, while
        // every other form field is applied.
        let kept = apply_xtream_edit(&existing, &xtream_form("")).expect("blank keeps");
        assert_eq!(kept.password, "stored-secret");
        assert_eq!(kept.title, "Renamed Xtream");
        assert_eq!(kept.username, "user2");
        assert_eq!(kept.url, "http://panel2.example.com:9000");
        assert!(!kept.use_default_ua);
        assert!(!kept.enabled);
        assert_eq!(kept.update_interval, "monthly");
        assert!(kept.enable_channels);
        assert!(!kept.enable_movies);
        assert!(kept.enable_series);
        assert_eq!(kept.stream_type, "m3u8");
        assert_eq!(kept.archive_duration, "7");
        assert!(!kept.load_epg);
        assert!(!kept.use_all_guides);
        // Identity and unshown state carry over.
        assert_eq!(kept.id, existing.id);
        assert_eq!(kept.kind, "xtream");
        assert_eq!(kept.created_at, existing.created_at);
        assert_eq!(kept.count, existing.count);
        // Whitespace-only is blank too (the add path trims).
        let kept_ws = apply_xtream_edit(&existing, &xtream_form("   ")).expect("ws keeps");
        assert_eq!(kept_ws.password, "stored-secret");
        // A filled password replaces the stored one.
        let replaced =
            apply_xtream_edit(&existing, &xtream_form("new-secret")).expect("filled replaces");
        assert_eq!(replaced.password, "new-secret");
        // Neither password ever appears in the frontend-bound view —
        // no password field at all, and no value leak.
        for pl in [&existing, &kept, &replaced] {
            let view_json = serde_json::to_string(&pl.to_public()).expect("view serializes");
            assert!(
                !view_json.contains("stored-secret") && !view_json.contains("new-secret"),
                "password must not leak into the view"
            );
            assert!(
                !view_json.contains("\"password\""),
                "view must have no password field"
            );
        }
        // Validation still applies on edit: empty name / username /
        // server are refused, and editing the wrong kind is refused.
        let mut form = xtream_form("");
        form.title = "  ".to_string();
        assert!(apply_xtream_edit(&existing, &form).is_err());
        let mut form = xtream_form("");
        form.username = String::new();
        assert!(apply_xtream_edit(&existing, &form).is_err());
        let mut form = xtream_form("");
        form.server = String::new();
        assert!(apply_xtream_edit(&existing, &form).is_err());
        assert!(apply_xtream_edit(&user_playlist(), &xtream_form("")).is_err());
    }

    #[test]
    fn m3u_edit_applies_form_and_preserves_the_rest() {
        // Free IPTV renamed only: still the Free IPTV preset
        // (matched by URL), daily interval and identity preserved.
        let seeded = preset_playlist(&SPORTS_PRESETS[0], 1_764_600_000);
        let renamed = apply_m3u_edit(&seeded, "Sports (mine)", FREE_IPTV_URL, None, true)
            .expect("rename edits");
        assert_eq!(renamed.title, "Sports (mine)");
        assert_eq!(renamed.id, seeded.id);
        assert_eq!(renamed.created_at, seeded.created_at);
        assert_eq!(renamed.update_interval, "daily");
        assert!(renamed.enabled);
        assert_eq!(playlist_preset_key(&renamed), Some("free-iptv"));
        // URL edited away: no longer Free IPTV, so Restore may
        // reappear (acceptable, by design) — and a custom User-Agent
        // turns the default-UA flag off, clearing it turns it back on.
        let moved = apply_m3u_edit(
            &seeded,
            "Other sports",
            "https://example.invalid/other.m3u",
            Some("MyPlayer/1.0"),
            true,
        )
        .expect("url edits");
        assert_eq!(moved.url, "https://example.invalid/other.m3u");
        assert_eq!(moved.user_agent, "MyPlayer/1.0");
        assert!(!moved.use_default_ua);
        assert_eq!(playlist_preset_key(&moved), None);
        let cleared = apply_m3u_edit(&moved, "Other sports", &moved.url.clone(), Some(""), false)
            .expect("ua clears");
        assert!(cleared.user_agent.is_empty());
        assert!(cleared.use_default_ua);
        // "Turn on playlist" off in the edit form turns it off.
        assert!(!cleared.enabled);
        // Same validation as add; wrong kind refused.
        assert!(apply_m3u_edit(&seeded, "", FREE_IPTV_URL, None, true).is_err());
        assert!(apply_m3u_edit(&seeded, "Name", "", None, true).is_err());
        assert!(apply_m3u_edit(&seeded, "Name", "ftp://x/y.m3u", None, true).is_err());
        assert!(apply_m3u_edit(&xtream_playlist(), "Name", FREE_IPTV_URL, None, true).is_err());
    }

    #[test]
    fn refresh_due_rules() {
        let now = 1_800_000_000;
        let mut pl = preset_playlist(&SPORTS_PRESETS[0], now);
        // Never fetched (seeded, possibly offline first launch): due.
        assert!(refresh_due(&pl, now));
        // Fetched just now, weekly interval: not due.
        pl.update_interval = "weekly".to_string();
        pl.updated_at = now;
        assert!(!refresh_due(&pl, now));
        assert!(!refresh_due(&pl, now + 6 * 86_400));
        // Interval elapsed: due.
        assert!(refresh_due(&pl, now + 7 * 86_400));
        // Turned off: never auto-refreshes, even if never fetched.
        pl.enabled = false;
        pl.updated_at = 0;
        assert!(!refresh_due(&pl, now));
        // "never" interval: not due even if never fetched.
        pl.enabled = true;
        pl.update_interval = "never".to_string();
        assert!(!refresh_due(&pl, now));
    }

    #[test]
    fn due_playlists_selects_only_due() {
        let now = 1_800_000_000;
        let mut fresh = preset_playlist(&SPORTS_PRESETS[0], now);
        fresh.id = "fresh".to_string();
        fresh.updated_at = now;
        let mut due = preset_playlist(&SPORTS_PRESETS[1], now);
        due.id = "due".to_string();
        due.updated_at = now - 86_400;
        let mut off = preset_playlist(&SPORTS_PRESETS[2], now);
        off.id = "off".to_string();
        off.enabled = false;
        off.updated_at = 0;
        let selected = due_playlists(&[fresh, due, off], now);
        assert_eq!(selected.len(), 1);
        assert_eq!(selected[0].id, "due");
    }

    #[test]
    fn auto_refresh_claim_is_exclusive_until_released() {
        let id = "claim-test-playlist";
        assert!(claim_auto_refresh(id));
        assert!(!claim_auto_refresh(id), "second claim must not stack");
        release_auto_refresh(id);
        assert!(claim_auto_refresh(id), "claim works again after release");
        release_auto_refresh(id);
    }

    #[test]
    fn playlist_identity_guard_catches_edits() {
        let now = 1_800_000_000;
        let original = preset_playlist(&SPORTS_PRESETS[0], now);
        let mut stored = original.clone();
        // Counts/updated time moving is the refresh landing itself.
        stored.count = 523;
        stored.updated_at = now;
        assert!(playlist_identity_unchanged(&original, &stored));
        stored.url = "https://example.invalid/other.m3u".to_string();
        assert!(!playlist_identity_unchanged(&original, &stored));
        let mut disabled = original.clone();
        disabled.enabled = false;
        assert!(!playlist_identity_unchanged(&original, &disabled));
    }
}

// ---------------------------------------------------------------------------
// Catch-up (Xtream tv_archive / timeshift), per-item ping, global search.
//
// Catch-up: a live channel whose panel entry carries `tv_archive`
// (parsed in `parse_xtream_live`, exposed to the frontend as
// `hasArchive` / `archiveDays`) can list past programmes
// (`iptv_catchup_programs`) and play one from its start
// (`iptv_resolve_catchup`) through the standard Xtream timeshift
// URL. Credentials never leave Rust: the timeshift URL is built
// here and handed to the loopback proxy, exactly like
// `iptv_resolve_channel`; errors never carry the URL (`net_err`).
//
// Ping: TCP-connect timing to the stream host — never an HTTP GET
// of the stream, which would consume an Xtream connection slot.
// Search: substring scan of the in-memory catalogs only.
// ---------------------------------------------------------------------------

/// One catch-up (archive) programme, camelCase on the JS side:
/// `{ title, startUtc, endUtc, description }` (unix seconds, UTC).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CatchupProgram {
    pub title: String,
    pub start_utc: i64,
    pub end_utc: i64,
    pub description: String,
}

/// One global-search hit inside an imported playlist, camelCase:
/// `{ playlistId, playlistName, itemId, kind, name, group }`.
/// `kind` is `"live"` | `"movie"` | `"series"`, matching the browse
/// tabs; `itemId` is the catalog id `iptv_resolve_channel` takes.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct IptvSearchHit {
    pub playlist_id: String,
    pub playlist_name: String,
    pub item_id: String,
    pub kind: String,
    pub name: String,
    pub group: String,
}

/// Accept a stream id as the frontend may send it: the catalog id
/// (`"live-42"`, as `iptv_epg` takes) or the bare number (`"42"`).
fn parse_stream_id_arg(raw: &str) -> Result<i64, String> {
    raw.trim()
        .trim_start_matches("live-")
        .parse::<i64>()
        .map_err(|_| "bad channel id".to_string())
}

/// How far back catch-up programmes may start, in days. The
/// channel's `tv_archive_duration` (panel truth) and the playlist's
/// archive-duration setting (user's display cap, when numeric) both
/// bound it — the smaller known value wins. `None` = neither is
/// known ("auto" + a panel that omits the duration): the panel's
/// own EPG retention is then the only bound, and whatever past
/// programmes it returns are shown.
fn archive_window_days(pl: &IptvPlaylist, channel: Option<&IptvChannel>) -> Option<u32> {
    let from_channel = channel.map(|c| c.archive_days).filter(|d| *d > 0);
    let from_setting = pl
        .archive_duration
        .trim()
        .parse::<u32>()
        .ok()
        .filter(|d| *d > 0);
    match (from_channel, from_setting) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

// ---------------------------------------------------------------------------
// Server-timezone conversion for timeshift URLs.
//
// The timeshift URL carries the programme start as wall-clock time
// in the PANEL's timezone (`server_timezone` from `get_account_info`,
// an IANA name like "Europe/London"), so a UTC start must be
// converted. There is no tz-database crate among the direct
// dependencies (and Cargo.toml is not this module's to change), so
// the common panel timezones are handled here directly: fixed-offset
// zones, the EU/UK, US, AU/NZ, Chile, Israel and Egypt DST rules,
// and explicit offset forms ("UTC+6", "+06:00", "Etc/GMT-3").
// An unrecognised name falls back to UTC — the programme may then
// start at the wrong wall time on exotic panels; that limit is
// documented rather than hidden. Rules are the current ones;
// historical changes (pre-2020s) are not modelled, which cannot
// matter for an archive that reaches back days, not years.
// ---------------------------------------------------------------------------

/// Days since 1970-01-01 -> (year, month, day). Howard Hinnant's
/// civil-from-days algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = z - era * 146_097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100); // [0, 365]
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32; // [1, 31]
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32; // [1, 12]
    (if m <= 2 { y + 1 } else { y }, m, d)
}

/// (year, month, day) -> days since 1970-01-01 (inverse of above).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = if m > 2 { m - 3 } else { m + 9 } as i64; // [0, 11]
    let doy = (153 * mp + 2) / 5 + d as i64 - 1; // [0, 365]
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Weekday of a day count, 0 = Sunday (1970-01-01 was a Thursday).
fn weekday_from_days(days: i64) -> i64 {
    (days + 4).rem_euclid(7)
}

/// Unix time of `hour_utc` on the n-th `weekday` (0 = Sunday) of a
/// month; `n` = -1 means the last one.
fn weekday_of_month_unix(year: i64, month: u32, weekday: i64, n: i64, hour_utc: i64) -> i64 {
    let first = days_from_civil(year, month, 1);
    let delta = (weekday - weekday_from_days(first)).rem_euclid(7);
    let day = if n > 0 {
        first + delta + 7 * (n - 1)
    } else {
        // Last: step to the first of next month, walk back.
        let (ny, nm) = if month == 12 {
            (year + 1, 1)
        } else {
            (year, month + 1)
        };
        let next_first = days_from_civil(ny, nm, 1);
        let back = (weekday_from_days(next_first - 1) - weekday).rem_euclid(7);
        next_first - 1 - back
    };
    day * 86_400 + hour_utc * 3600
}

fn year_of_unix(unix: i64) -> i64 {
    civil_from_days(unix.div_euclid(86_400)).0
}

/// EU/UK rule: DST (+1h) from the last Sunday of March 01:00 UTC
/// to the last Sunday of October 01:00 UTC.
fn eu_offset(std_secs: i64, unix: i64) -> i64 {
    let y = year_of_unix(unix);
    let start = weekday_of_month_unix(y, 3, 0, -1, 1);
    let end = weekday_of_month_unix(y, 10, 0, -1, 1);
    if unix >= start && unix < end {
        std_secs + 3600
    } else {
        std_secs
    }
}

/// US rule: DST (+1h) from the second Sunday of March 02:00 local
/// standard time to the first Sunday of November 02:00 local
/// daylight time.
fn us_offset(std_secs: i64, unix: i64) -> i64 {
    let y = year_of_unix(unix);
    let start = weekday_of_month_unix(y, 3, 0, 2, 2) - std_secs;
    let end = weekday_of_month_unix(y, 11, 0, 1, 2) - (std_secs + 3600);
    if unix >= start && unix < end {
        std_secs + 3600
    } else {
        std_secs
    }
}

/// Australia rule: DST (+1h) from the first Sunday of October
/// 02:00 local standard to the first Sunday of April 03:00 local
/// daylight (southern hemisphere — DST spans the new year).
fn au_offset(std_secs: i64, unix: i64) -> i64 {
    let y = year_of_unix(unix);
    let start = weekday_of_month_unix(y, 10, 0, 1, 2) - std_secs;
    let end = weekday_of_month_unix(y, 4, 0, 1, 3) - (std_secs + 3600);
    if unix >= start || unix < end {
        std_secs + 3600
    } else {
        std_secs
    }
}

/// New Zealand rule: DST (+1h) from the last Sunday of September
/// 02:00 local standard to the first Sunday of April 03:00 local
/// daylight.
fn nz_offset(std_secs: i64, unix: i64) -> i64 {
    let y = year_of_unix(unix);
    let start = weekday_of_month_unix(y, 9, 0, -1, 2) - std_secs;
    let end = weekday_of_month_unix(y, 4, 0, 1, 3) - (std_secs + 3600);
    if unix >= start || unix < end {
        std_secs + 3600
    } else {
        std_secs
    }
}

/// Chile rule (approximated to the Sunday boundary): DST (+1h)
/// from the first Saturday of September 24:00 local standard to
/// the first Saturday of April 24:00 local daylight.
fn cl_offset(std_secs: i64, unix: i64) -> i64 {
    let y = year_of_unix(unix);
    // First Saturday 24:00 == the following Sunday 00:00.
    let start = weekday_of_month_unix(y, 9, 6, 1, 24) - std_secs;
    let end = weekday_of_month_unix(y, 4, 6, 1, 24) - (std_secs + 3600);
    if unix >= start || unix < end {
        std_secs + 3600
    } else {
        std_secs
    }
}

/// Israel rule: DST (+1h) from the Friday before the last Sunday
/// of March 02:00 local standard to the last Sunday of October
/// 02:00 local daylight.
fn il_offset(std_secs: i64, unix: i64) -> i64 {
    let y = year_of_unix(unix);
    let start = weekday_of_month_unix(y, 3, 5, -1, 2) - std_secs;
    let end = weekday_of_month_unix(y, 10, 0, -1, 2) - (std_secs + 3600);
    if unix >= start && unix < end {
        std_secs + 3600
    } else {
        std_secs
    }
}

/// Egypt rule (reintroduced 2023, approximated to the day
/// boundary): DST (+1h) from the last Friday of April to the last
/// Thursday of October.
fn eg_offset(std_secs: i64, unix: i64) -> i64 {
    let y = year_of_unix(unix);
    let start = weekday_of_month_unix(y, 4, 5, -1, 0) - std_secs;
    let end = weekday_of_month_unix(y, 10, 4, -1, 24) - (std_secs + 3600);
    if unix >= start && unix < end {
        std_secs + 3600
    } else {
        std_secs
    }
}

/// Parse an explicit offset form: "UTC+6", "GMT-05:30", "+06:00",
/// "-5". Returns seconds east of UTC. `etc_gmt` inverts the sign
/// (the POSIX-style `Etc/GMT+6` means UTC-6).
fn parse_offset_form(s: &str, etc_gmt: bool) -> Option<i64> {
    let s = s.trim();
    let (sign, rest) = match s.strip_prefix('+') {
        Some(r) => (1i64, r),
        None => (-1i64, s.strip_prefix('-')?),
    };
    let (h, m) = match rest.split_once(':') {
        Some((h, m)) => (h.parse::<i64>().ok()?, m.parse::<i64>().ok()?),
        None => (rest.parse::<i64>().ok()?, 0),
    };
    if !(0..=14).contains(&h) || !(0..60).contains(&m) {
        return None;
    }
    let secs = sign * (h * 3600 + m * 60);
    Some(if etc_gmt { -secs } else { secs })
}

/// UTC offset (seconds) of a panel `server_timezone` at a unix
/// instant, or `None` for a name this module does not know (the
/// caller falls back to UTC). See the section comment for scope.
fn timezone_offset_secs(name: &str, unix: i64) -> Option<i64> {
    let raw = name.trim();
    if raw.is_empty() {
        return None;
    }
    let lower = raw.to_ascii_lowercase();
    // Explicit offset forms first.
    if matches!(
        lower.as_str(),
        "utc" | "gmt" | "etc/utc" | "etc/gmt" | "z" | "etc/zulu"
    ) {
        return Some(0);
    }
    if let Some(rest) = lower.strip_prefix("etc/gmt") {
        return parse_offset_form(rest, true);
    }
    for prefix in ["utc", "gmt"] {
        if let Some(rest) = lower.strip_prefix(prefix) {
            return parse_offset_form(rest, false);
        }
    }
    if lower.starts_with('+') || lower.starts_with('-') {
        return parse_offset_form(&lower, false);
    }
    const H: i64 = 3600;
    // Fixed-offset zones (no DST under current rules).
    Some(match lower.as_str() {
        "asia/dhaka" | "asia/bishkek" | "asia/omsk" => 6 * H,
        "asia/kolkata" | "asia/calcutta" | "asia/colombo" => 5 * H + 1800,
        "asia/karachi" | "asia/tashkent" | "asia/almaty" | "asia/yekaterinburg" => 5 * H,
        "asia/kathmandu" | "asia/katmandu" => 5 * H + 2700,
        "asia/bangkok" | "asia/jakarta" | "asia/ho_chi_minh" | "asia/saigon"
        | "asia/krasnoyarsk" | "asia/novosibirsk" => 7 * H,
        "asia/singapore" | "asia/kuala_lumpur" | "asia/manila" | "asia/taipei"
        | "asia/shanghai" | "asia/hong_kong" | "asia/chongqing" | "asia/ulaanbaatar"
        | "asia/irkutsk" | "australia/perth" => 8 * H,
        "asia/tokyo" | "asia/seoul" | "asia/yakutsk" => 9 * H,
        "asia/dubai" | "asia/baku" | "asia/tbilisi" | "asia/yerevan" => 4 * H,
        "asia/tehran" => 3 * H + 1800,
        "asia/kabul" => 4 * H + 1800,
        "asia/yangon" | "asia/rangoon" => 6 * H + 1800,
        "asia/baghdad" | "asia/riyadh" | "asia/qatar" | "asia/kuwait" | "europe/moscow"
        | "europe/minsk" | "europe/istanbul" | "asia/istanbul" | "africa/nairobi" => 3 * H,
        "europe/kaliningrad" | "africa/johannesburg" => 2 * H,
        "asia/vladivostok" | "australia/brisbane" | "pacific/port_moresby" => 10 * H,
        "asia/magadan" => 11 * H,
        "asia/kamchatka" | "pacific/fiji" => 12 * H,
        "pacific/tongatapu" | "pacific/apia" => 13 * H,
        "australia/darwin" => 9 * H + 1800,
        // Morocco is UTC+1 except during Ramadan (UTC+0); +1 is the
        // better approximation for most of the year.
        "africa/lagos" | "africa/algiers" | "africa/tunis" | "africa/casablanca" => H,
        "africa/accra" => 0,
        "america/sao_paulo"
        | "america/argentina/buenos_aires"
        | "america/buenos_aires"
        | "america/montevideo"
        | "america/asuncion" => -3 * H,
        "america/caracas"
        | "america/la_paz"
        | "america/guyana"
        | "america/puerto_rico"
        | "america/santo_domingo" => -4 * H,
        "america/bogota" | "america/lima" | "america/panama" => -5 * H,
        "america/mexico_city"
        | "america/monterrey"
        | "america/guatemala"
        | "america/tegucigalpa"
        | "america/managua"
        | "america/el_salvador"
        | "america/costa_rica" => -6 * H,
        "america/phoenix" => -7 * H,
        "pacific/honolulu" => -10 * H,
        _ => return dst_zone_offset(&lower, unix),
    })
}

/// DST-observing zones, by rule family. Split from
/// `timezone_offset_secs` so the fixed table stays readable.
fn dst_zone_offset(lower: &str, unix: i64) -> Option<i64> {
    const H: i64 = 3600;
    let offset = match lower {
        // EU/UK rule, standard UTC+0.
        "europe/london" | "europe/dublin" | "europe/lisbon" | "europe/jersey"
        | "europe/guernsey" | "europe/isle_of_man" | "atlantic/faroe" | "atlantic/canary" => {
            eu_offset(0, unix)
        }
        // EU rule, standard UTC+1.
        "europe/paris" | "europe/berlin" | "europe/madrid" | "europe/rome" | "europe/amsterdam"
        | "europe/brussels" | "europe/vienna" | "europe/warsaw" | "europe/prague"
        | "europe/bratislava" | "europe/budapest" | "europe/stockholm" | "europe/oslo"
        | "europe/copenhagen" | "europe/zurich" | "europe/luxembourg" | "europe/monaco"
        | "europe/andorra" | "europe/gibraltar" | "europe/malta" | "europe/belgrade"
        | "europe/zagreb" | "europe/ljubljana" | "europe/sarajevo" | "europe/skopje"
        | "europe/podgorica" | "europe/tirana" => eu_offset(H, unix),
        // EU rule, standard UTC+2 (Beirut follows similar dates).
        "europe/athens" | "europe/bucharest" | "europe/helsinki" | "europe/sofia"
        | "europe/kyiv" | "europe/kiev" | "europe/tallinn" | "europe/riga" | "europe/vilnius"
        | "asia/nicosia" | "asia/beirut" => eu_offset(2 * H, unix),
        // US rule by standard offset.
        "america/new_york"
        | "america/toronto"
        | "america/detroit"
        | "america/montreal"
        | "america/nassau"
        | "america/port-au-prince"
        | "america/havana"
        | "america/indianapolis" => us_offset(-5 * H, unix),
        "america/chicago" | "america/winnipeg" => us_offset(-6 * H, unix),
        "america/denver" | "america/edmonton" | "america/ciudad_juarez" => us_offset(-7 * H, unix),
        "america/los_angeles" | "america/vancouver" | "america/tijuana" => us_offset(-8 * H, unix),
        "america/anchorage" | "america/juneau" => us_offset(-9 * H, unix),
        "america/adak" => us_offset(-10 * H, unix),
        "america/halifax" => us_offset(-4 * H, unix),
        "america/st_johns" => us_offset(-3 * H - 1800, unix),
        // Southern hemisphere.
        "australia/sydney" | "australia/melbourne" | "australia/canberra" | "australia/hobart" => {
            au_offset(10 * H, unix)
        }
        "australia/adelaide" => au_offset(9 * H + 1800, unix),
        "pacific/auckland" => nz_offset(12 * H, unix),
        "america/santiago" => cl_offset(-4 * H, unix),
        // Single-country rules.
        "asia/jerusalem" | "asia/tel_aviv" => il_offset(2 * H, unix),
        "africa/cairo" => eg_offset(2 * H, unix),
        _ => return None,
    };
    Some(offset)
}

/// Format a unix instant as the timeshift wall-clock segment
/// `YYYY-MM-DD:HH-MM` in the panel's timezone (UTC when the panel
/// timezone is missing or unrecognised).
fn format_server_time(start_utc: i64, timezone: Option<&str>) -> String {
    let offset = timezone
        .and_then(|tz| timezone_offset_secs(tz, start_utc))
        .unwrap_or(0);
    let local = start_utc + offset;
    let days = local.div_euclid(86_400);
    let secs = local.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}:{:02}-{:02}",
        secs / 3600,
        (secs % 3600) / 60
    )
}

/// Parse a panel EPG wall-clock string ("YYYY-MM-DD HH:MM[:SS]", in
/// the panel's timezone) to unix UTC. Only a fallback for panels
/// that omit `start_timestamp` / `end_timestamp`.
fn parse_server_local(raw: &str, timezone: Option<&str>) -> Option<i64> {
    let raw = raw.trim();
    let (date, time) = raw.split_once([' ', 'T'])?;
    let mut dp = date.split('-');
    let (y, mo, d) = (
        dp.next()?.parse::<i64>().ok()?,
        dp.next()?.parse::<u32>().ok()?,
        dp.next()?.parse::<u32>().ok()?,
    );
    let mut tp = time.split(':');
    let (h, mi) = (
        tp.next()?.parse::<i64>().ok()?,
        tp.next()?.parse::<i64>().ok()?,
    );
    let s = tp.next().and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    let naive = days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s;
    // Offset at the naive instant, refined once at the UTC instant
    // (matters only within an hour of a DST transition).
    let offset = timezone
        .and_then(|tz| timezone_offset_secs(tz, naive))
        .unwrap_or(0);
    let utc = naive - offset;
    let offset = timezone
        .and_then(|tz| timezone_offset_secs(tz, utc))
        .unwrap_or(0);
    Some(naive - offset)
}

/// The standard Xtream timeshift URL:
/// `{server}/timeshift/{u}/{p}/{duration_mins}/{YYYY-MM-DD:HH-MM}/{id}.{ext}`
/// with the start in the panel's timezone. Credentials are encoded
/// like the live URL's and the result must never be logged or sent
/// to the frontend — it goes to the loopback proxy only.
#[allow(clippy::too_many_arguments)] // mirrors xtream_live_url plus duration/start/timezone
fn xtream_timeshift_url(
    server: &str,
    username: &str,
    password: &str,
    duration_mins: u32,
    start_utc: i64,
    timezone: Option<&str>,
    stream_id: i64,
    ext: &str,
) -> String {
    format!(
        "{server}/timeshift/{}/{}/{duration_mins}/{}/{stream_id}.{ext}",
        enc(username),
        enc(password),
        format_server_time(start_utc, timezone)
    )
}

/// The panel timezone for a playlist: the stored `server_timezone`
/// (filled by add / edit / refresh), else one best-effort
/// `get_account_info` fetch for playlists stored before it was
/// recorded. Failure is not fatal — the caller falls back to UTC.
/// The fetched value is not persisted here; the next refresh stores
/// it through the normal path.
async fn playlist_timezone(client: &reqwest::Client, pl: &IptvPlaylist) -> Option<String> {
    if let Some(tz) = pl.server_timezone.as_deref() {
        if !tz.trim().is_empty() {
            return Some(tz.to_string());
        }
    }
    let server = normalize_xtream_server(&pl.url);
    let body = fetch_text(
        client,
        &xtream_api_url(&server, "get_account_info", &pl.username, &pl.password),
        &playlist_ua(pl),
    )
    .await
    .ok()?;
    let acct = parse_xtream_account(&body).ok()?;
    if acct.timezone.trim().is_empty() {
        None
    } else {
        Some(acct.timezone)
    }
}

/// Parse a catch-up EPG body. `get_simple_data_table` normally
/// returns the same `{"epg_listings": [...]}` shape as
/// `get_short_epg` (base64 title/description included); a few
/// panels return the bare array. Both are accepted.
fn parse_catchup_body(body: &str) -> Result<Vec<EpgProgram>, String> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|_| "server did not return a valid guide".to_string())?;
    if let Some(arr) = value.as_array() {
        return Ok(epg_programs_from_listings(arr));
    }
    parse_short_epg(body)
}

/// Convert raw EPG programmes to catch-up rows: past (already
/// started, including the programme currently airing — playing it
/// from its start is the point of catch-up), inside the archive
/// window, newest first. Missing timestamps fall back to the
/// wall-clock strings; a missing end falls back to the next
/// programme's start, then to one hour. Duplicates (panels repeat
/// rows across the simple-table / short-EPG boundary) collapse.
fn catchup_from_epg(
    progs: Vec<EpgProgram>,
    now_utc: i64,
    window_days: Option<u32>,
    timezone: Option<&str>,
) -> Vec<CatchupProgram> {
    let mut rows: Vec<CatchupProgram> = progs
        .into_iter()
        .filter_map(|p| {
            let start = if p.start_timestamp > 0 {
                p.start_timestamp
            } else {
                parse_server_local(&p.start, timezone)?
            };
            let end = if p.end_timestamp > 0 {
                p.end_timestamp
            } else {
                parse_server_local(&p.end, timezone).unwrap_or(0)
            };
            Some(CatchupProgram {
                title: p.title,
                start_utc: start,
                end_utc: end,
                description: p.description,
            })
        })
        .collect();
    rows.sort_by_key(|r| (r.start_utc, r.end_utc));
    // Fill a missing/implausible end from the next start.
    for i in 0..rows.len() {
        if rows[i].end_utc <= rows[i].start_utc {
            let next = rows.get(i + 1).map(|r| r.start_utc).unwrap_or(0);
            rows[i].end_utc = if next > rows[i].start_utc {
                next
            } else {
                rows[i].start_utc + 3600
            };
        }
    }
    let cutoff = window_days.map(|d| now_utc - i64::from(d) * 86_400);
    let mut out: Vec<CatchupProgram> = Vec::new();
    for row in rows {
        if row.start_utc >= now_utc {
            continue; // not started yet — not catch-up
        }
        if let Some(cutoff) = cutoff {
            if row.start_utc < cutoff {
                continue; // older than the archive window
            }
        }
        if out.iter().any(|r: &CatchupProgram| {
            r.start_utc == row.start_utc && r.end_utc == row.end_utc && r.title == row.title
        }) {
            continue;
        }
        out.push(row);
    }
    out.sort_by_key(|r| (std::cmp::Reverse(r.start_utc), std::cmp::Reverse(r.end_utc)));
    // A simple data table can carry weeks of rows; the UI list
    // only needs the most recent stretch.
    out.truncate(500);
    out
}

/// Fetch past programmes for one channel: `get_simple_data_table`
/// first (the full guide table, past included), falling back to
/// `get_short_epg` with a large limit on panels that do not serve
/// the simple table (HTTP error, unparseable body, or an empty
/// listing). If the simple table answered with data it is
/// authoritative even when every row filters out (all future /
/// all older than the window). Both failing is an error; the
/// simple table succeeding empty while the fallback fails is an
/// empty list, not an error.
async fn fetch_catchup_programs(
    client: &reqwest::Client,
    pl: &IptvPlaylist,
    stream_id: i64,
    now_utc: i64,
    window_days: Option<u32>,
) -> Result<Vec<CatchupProgram>, String> {
    let server = normalize_xtream_server(&pl.url);
    let ua = playlist_ua(pl);
    let timezone = playlist_timezone(client, pl).await;
    let tz = timezone.as_deref();

    let mut url = xtream_api_url(&server, "get_simple_data_table", &pl.username, &pl.password);
    url.push_str(&format!("&stream_id={stream_id}"));
    let simple = match fetch_text(client, &url, &ua).await {
        Ok(body) => parse_catchup_body(&body),
        Err(e) => Err(e),
    };
    match simple {
        Ok(progs) if !progs.is_empty() => Ok(catchup_from_epg(progs, now_utc, window_days, tz)),
        Ok(_) => {
            // Empty listing: try the fallback, but an empty guide
            // is a valid answer if the fallback also fails.
            match fetch_short_epg_large(client, &server, &ua, pl, stream_id).await {
                Ok(progs) => Ok(catchup_from_epg(progs, now_utc, window_days, tz)),
                Err(_) => Ok(Vec::new()),
            }
        }
        Err(_) => {
            let progs = fetch_short_epg_large(client, &server, &ua, pl, stream_id)
                .await
                .map_err(|e| format!("catch-up guide failed: {e}"))?;
            Ok(catchup_from_epg(progs, now_utc, window_days, tz))
        }
    }
}

/// `get_short_epg` with a limit large enough to reach back into
/// the archive on panels that honour it (the now/next call uses
/// limit=10; panels that cap the limit simply return what they
/// return, and the window filter still applies).
async fn fetch_short_epg_large(
    client: &reqwest::Client,
    server: &str,
    ua: &str,
    pl: &IptvPlaylist,
    stream_id: i64,
) -> Result<Vec<EpgProgram>, String> {
    let mut url = xtream_api_url(server, "get_short_epg", &pl.username, &pl.password);
    url.push_str(&format!("&stream_id={stream_id}&limit=200"));
    let body = fetch_text(client, &url, ua).await?;
    parse_catchup_body(&body)
}

/// Past programmes for one archive channel, newest first:
/// `[{ title, startUtc, endUtc, description }]`. M3U playlists have
/// no panel archive and return an empty list (not an error), as
/// does a channel the panel marks `tv_archive` off. `stream_id`
/// accepts the catalog id (`"live-42"`) or the bare number.
#[tauri::command]
pub async fn iptv_catchup_programs(
    state: State<'_, crate::AppState>,
    playlist_id: String,
    stream_id: String,
) -> Result<Vec<CatchupProgram>, String> {
    let playlists = load_playlists(&state.cache_dir);
    let pl = playlists
        .iter()
        .find(|p| p.id == playlist_id)
        .ok_or_else(|| "no playlist with that id".to_string())?
        .clone();
    if pl.kind != "xtream" {
        return Ok(Vec::new());
    }
    if !pl.enabled {
        return Err("this playlist is turned off — turn it on to use catch-up".to_string());
    }
    let sid = parse_stream_id_arg(&stream_id)?;
    // Channel archive facts from the cached catalog when present:
    // a channel the panel says has no archive returns empty
    // without an API call. A cold catalog (restart race) still
    // tries the panel — the frontend only offers catch-up on
    // `hasArchive` rows it saw in browse.
    warm_catalog_from_disk(&state, &playlist_id);
    let channel = find_cached_item(&state, &playlist_id, "live", &format!("live-{sid}"));
    if let Some(ch) = &channel {
        if !ch.has_archive {
            return Ok(Vec::new());
        }
    }
    let window = archive_window_days(&pl, channel.as_ref());
    fetch_catchup_programs(&state.api.client(), &pl, sid, now_secs() as i64, window).await
}

/// Play one catch-up programme from `start_utc` for
/// `duration_mins`: builds the panel timeshift URL (start in the
/// panel's timezone, extension from the playlist's stream type
/// resolved against the panel's advertised formats) and registers
/// a loopback proxy session exactly like `iptv_resolve_channel`.
/// The kind comes from the extension only — sniffing would GET
/// the timeshift stream and burn a connection slot before the
/// player even opens. Returns the same snake_case `ResolveResult`
/// shape, with `stream_type: "catchup"`.
#[tauri::command]
pub async fn iptv_resolve_catchup(
    state: State<'_, crate::AppState>,
    playlist_id: String,
    stream_id: String,
    start_utc: i64,
    duration_mins: u32,
) -> Result<crate::resolve::ResolveResult, String> {
    let playlists = load_playlists(&state.cache_dir);
    let pl = playlists
        .iter()
        .find(|p| p.id == playlist_id)
        .ok_or_else(|| "no playlist with that id".to_string())?
        .clone();
    if pl.kind != "xtream" {
        return Err("catch-up needs an Xtream Codes playlist".to_string());
    }
    if !pl.enabled {
        return Err("this playlist is turned off — turn it on to play it".to_string());
    }
    let sid = parse_stream_id_arg(&stream_id)?;
    if duration_mins == 0 {
        return Err("catch-up programme has no duration".to_string());
    }
    if start_utc <= 0 || start_utc > now_secs() as i64 {
        return Err("that programme has not started yet".to_string());
    }
    let client = state.api.client();
    let timezone = playlist_timezone(&client, &pl).await;
    let server = normalize_xtream_server(&pl.url);
    let ext = resolve_xtream_format(&pl.allowed_formats, &pl.stream_type);
    let url = xtream_timeshift_url(
        &server,
        &pl.username,
        &pl.password,
        duration_mins,
        start_utc,
        timezone.as_deref(),
        sid,
        &ext,
    );
    let kind = if ext.eq_ignore_ascii_case("m3u8") {
        StreamKind::Hls
    } else if ext.eq_ignore_ascii_case("mp4") || ext.eq_ignore_ascii_case("mkv") {
        StreamKind::Mp4
    } else {
        // "ts" and anything else a panel advertises for live:
        // timeshift serves the same raw TS as the live endpoint.
        StreamKind::Ts
    };
    warm_catalog_from_disk(&state, &playlist_id);
    let title = find_cached_item(&state, &playlist_id, "live", &format!("live-{sid}"))
        .map(|ch| ch.name)
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| "Catch-up".to_string());
    let mut headers = HashMap::new();
    headers.insert("User-Agent".to_string(), playlist_ua(&pl));
    let (proxy_url, _token) = hls::register_session(&state.proxy, url, headers, kind.clone(), None);
    Ok(crate::resolve::ResolveResult {
        proxy_url,
        title,
        stream_type: "catchup".to_string(),
        kind: kind.as_str().to_string(),
        drm: None,
    })
}

// ---------------------------------------------------------------------------
// Per-item latency + host health (iptv_ping).
//
// One TCP connect per distinct stream host:port, timed. No bytes
// are sent and the socket is dropped immediately, so no HTTP
// request reaches the panel and no Xtream connection slot is
// consumed (slots count stream sessions, not bare TCP connects).
// Xtream items all share the panel host, so a whole playlist is
// one measurement; M3U items measure their own stream URL's host.
// Health is host-level only: a completed connect is `online`, a
// connection refused by every resolved address is `offline`, and
// DNS failures / timeouts stay `unknown` (inconclusive — a slow or
// filtered host is not proof the channel is dead, and the channel
// itself is never fetched). Results (including unknowns) are
// cached for five minutes so re-rendering a channel list does not
// re-probe. The probe is a direct TCP connect and does not follow
// the app's proxy settings, so with a user proxy enabled it does
// not run at all and reports unknown rather than false-offlining
// every channel on a proxy-only network.
// ---------------------------------------------------------------------------

/// A stream endpoint to probe: (host, port). Dedupe is by
/// host:port — the same host on another port is another endpoint.
type PingEndpoint = (String, u16);

const PING_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(2);
const PING_CACHE_TTL: std::time::Duration = std::time::Duration::from_secs(300);
/// Max endpoint connects at once across ALL calls. Endpoints are
/// deduped by host:port, so this is 16 DISTINCT hosts — no single
/// host ever sees more than one bare connect from a batch.
const PING_CONCURRENCY: usize = 16;

/// The shared ping budget (see [`PING_CONCURRENCY`]): visible rows
/// and background prefetch queue on the same FIFO budget instead
/// of each call spawning its own 16.
fn ping_budget() -> &'static std::sync::Arc<tokio::sync::Semaphore> {
    static BUDGET: std::sync::OnceLock<std::sync::Arc<tokio::sync::Semaphore>> =
        std::sync::OnceLock::new();
    BUDGET.get_or_init(|| std::sync::Arc::new(tokio::sync::Semaphore::new(PING_CONCURRENCY)))
}
/// Upper bound on ids measured per call; ids past it come back
/// unknown. The UI asks for visible rows, so this only guards a
/// pathological caller.
const PING_MAX_IDS: usize = 2000;

/// (host, port) of a stream/server URL, with the scheme's default
/// port when none is written. `None` for an unparseable URL or a
/// URL with no host.
fn endpoint_of_url(raw: &str) -> Option<PingEndpoint> {
    let url = url::Url::parse(raw.trim()).ok()?;
    // `host_str` keeps the brackets on an IPv6 literal ("[::1]");
    // the resolver wants the bare address.
    let host = url
        .host_str()?
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_string();
    let port = url.port_or_known_default()?;
    Some((host, port))
}

/// Distinct endpoints across the requested items, first-seen
/// order — the dedupe that makes an Xtream playlist one probe.
fn dedupe_endpoints(items: &[(String, Option<PingEndpoint>)]) -> Vec<PingEndpoint> {
    let mut out: Vec<PingEndpoint> = Vec::new();
    for (_, ep) in items {
        if let Some(ep) = ep {
            if !out.contains(ep) {
                out.push(ep.clone());
            }
        }
    }
    out
}

type PingCache = HashMap<PingEndpoint, (std::time::Instant, Option<u32>, crate::net::Health)>;

fn ping_cache() -> &'static std::sync::Mutex<PingCache> {
    static CACHE: std::sync::OnceLock<std::sync::Mutex<PingCache>> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(HashMap::new()))
}

/// Cached (latency, health) for an endpoint inside the TTL,
/// `None` on a miss/expiry.
fn ping_cache_lookup(
    cache: &mut PingCache,
    ep: &PingEndpoint,
    now: std::time::Instant,
) -> Option<(Option<u32>, crate::net::Health)> {
    let (at, ms, health) = cache.get(ep).copied()?;
    if now.duration_since(at) < PING_CACHE_TTL {
        Some((ms, health))
    } else {
        cache.remove(ep);
        None
    }
}

fn ping_cache_store(
    cache: &mut PingCache,
    ep: PingEndpoint,
    ms: Option<u32>,
    health: crate::net::Health,
    now: std::time::Instant,
) {
    // Bound growth from one-off M3U hosts: sweep expired entries
    // once the cache is large.
    if cache.len() > 512 {
        cache.retain(|_, (at, _, _)| now.duration_since(*at) < PING_CACHE_TTL);
    }
    cache.insert(ep, (now, ms, health));
}

/// Time one TCP connect to an endpoint and classify host health.
/// DNS is resolved first and not timed (the badge is connect
/// latency, not resolver speed); each resolved address is tried
/// in order. The whole probe — DNS included — is capped at
/// `PING_TIMEOUT`. No bytes are sent. Connected = online;
/// refused by every address = offline; anything else (DNS
/// failure, timeout, other errors) = unknown.
async fn measure_endpoint(ep: PingEndpoint) -> (Option<u32>, crate::net::Health) {
    use crate::net::Health;
    let probe = async {
        let addrs: Vec<std::net::SocketAddr> =
            match tokio::net::lookup_host((ep.0.as_str(), ep.1)).await {
                Ok(addrs) => addrs.collect(),
                Err(_) => return (None, Health::Unknown),
            };
        if addrs.is_empty() {
            return (None, Health::Unknown);
        }
        let started = std::time::Instant::now();
        let mut all_refused = true;
        for addr in addrs {
            match tokio::net::TcpStream::connect(addr).await {
                Ok(_stream) => {
                    let ms = started.elapsed().as_millis() as u32;
                    // Sub-millisecond (loopback/LAN) reads as 1, not
                    // a badge that looks broken at "0 ms".
                    return (Some(ms.max(1)), Health::Online);
                }
                Err(e) if e.kind() == std::io::ErrorKind::ConnectionRefused => continue,
                Err(_) => all_refused = false,
            }
        }
        if all_refused {
            (None, Health::Offline)
        } else {
            (None, Health::Unknown)
        }
    };
    tokio::time::timeout(PING_TIMEOUT, probe)
        .await
        .unwrap_or((None, Health::Unknown))
}

/// Latency + host health per requested item id, in request order
/// (duplicates included): `[{ id, ms, health, streams: [] }]`,
/// `health: "unknown"` / `ms: null` when inconclusive — the probe
/// timed out, or (M3U) the item is not in the cached catalog /
/// its URL has no host, or a user proxy is enabled (direct TCP
/// would bypass it). Xtream items probe the panel host (no
/// catalog needed); M3U items probe their stream URL's host (so
/// the catalog must be cached, which browse guarantees; a cold
/// catalog yields unknown, never a surprise re-fetch).
#[tauri::command]
pub async fn iptv_ping(
    app: tauri::AppHandle,
    state: State<'_, crate::AppState>,
    playlist_id: String,
    item_ids: Vec<String>,
) -> Result<Vec<crate::net::ChannelLatency>, String> {
    let playlists = load_playlists(&state.cache_dir);
    let pl = playlists
        .iter()
        .find(|p| p.id == playlist_id)
        .ok_or_else(|| "no playlist with that id".to_string())?
        .clone();

    // Endpoint per requested id (past PING_MAX_IDS: unknown).
    let mut items: Vec<(String, Option<PingEndpoint>)> = Vec::with_capacity(item_ids.len());
    if pl.kind == "xtream" {
        let ep = endpoint_of_url(&normalize_xtream_server(&pl.url));
        for (i, id) in item_ids.iter().enumerate() {
            items.push((id.clone(), if i < PING_MAX_IDS { ep.clone() } else { None }));
        }
    } else {
        warm_catalog_from_disk(&state, &playlist_id);
        let wanted: std::collections::HashSet<&str> = item_ids
            .iter()
            .take(PING_MAX_IDS)
            .map(|s| s.as_str())
            .collect();
        let by_id: HashMap<String, Option<PingEndpoint>> =
            with_catalog(&state, &playlist_id, false, |cat| {
                cat.channels
                    .iter()
                    .filter(|c| wanted.contains(c.id.as_str()))
                    .map(|c| (c.id.clone(), endpoint_of_url(&c.url)))
                    .collect()
            })
            .unwrap_or_default();
        for (i, id) in item_ids.iter().enumerate() {
            let ep = if i < PING_MAX_IDS {
                by_id.get(id).cloned().flatten()
            } else {
                None
            };
            items.push((id.clone(), ep));
        }
    }

    // One measurement per distinct endpoint, cache first.
    let endpoints = dedupe_endpoints(&items);
    // A user proxy makes direct-TCP classification meaningless
    // (it bypasses the proxy): report unknown without probing.
    if crate::net::proxy_enabled(&state.cache_dir) {
        return Ok(item_ids
            .into_iter()
            .map(|id| crate::net::ChannelLatency::host(id, None, crate::net::Health::Unknown))
            .collect());
    }
    let mut results: HashMap<PingEndpoint, (Option<u32>, crate::net::Health)> = HashMap::new();
    let mut misses: Vec<PingEndpoint> = Vec::new();
    {
        let now = std::time::Instant::now();
        if let Ok(mut cache) = ping_cache().lock() {
            for ep in &endpoints {
                match ping_cache_lookup(&mut cache, ep, now) {
                    Some(outcome) => {
                        results.insert(ep.clone(), outcome);
                    }
                    None => misses.push(ep.clone()),
                }
            }
        } else {
            misses = endpoints.clone();
        }
    }
    // Stream every verdict the moment it lands (cache hits first,
    // then each endpoint as its connect finishes) so a row's chip
    // never waits for the slowest host in the batch. All items
    // sharing the endpoint get the same event payload id-by-id.
    let emit_endpoint = |ep: &PingEndpoint, ms: Option<u32>, health: crate::net::Health| {
        for (id, item_ep) in &items {
            if item_ep.as_ref() == Some(ep) {
                crate::net::emit_latency_result(
                    &app,
                    "iptv",
                    &playlist_id,
                    crate::net::ChannelLatency::host(id.clone(), ms, health),
                );
            }
        }
    };
    for (ep, (ms, health)) in &results {
        emit_endpoint(ep, *ms, *health);
    }
    if !misses.is_empty() {
        let mut tasks = tokio::task::JoinSet::new();
        for ep in misses {
            let semaphore = ping_budget().clone();
            tasks.spawn(async move {
                // A closed semaphore cannot happen (never closed);
                // if it did, measuring anyway beats no badge.
                let _permit = semaphore.acquire_owned().await.ok();
                let outcome = measure_endpoint(ep.clone()).await;
                (ep, outcome)
            });
        }
        while let Some(joined) = tasks.join_next().await {
            if let Ok((ep, (ms, health))) = joined {
                if let Ok(mut cache) = ping_cache().lock() {
                    ping_cache_store(
                        &mut cache,
                        ep.clone(),
                        ms,
                        health,
                        std::time::Instant::now(),
                    );
                }
                emit_endpoint(&ep, ms, health);
                results.insert(ep, (ms, health));
            }
        }
    }

    Ok(items
        .into_iter()
        .map(|(id, ep)| {
            let (ms, health) = ep
                .and_then(|ep| results.get(&ep).copied())
                .unwrap_or((None, crate::net::Health::Unknown));
            crate::net::ChannelLatency::host(id, ms, health)
        })
        .collect())
}

// ---------------------------------------------------------------------------
// Global search across imported playlists (search_iptv).
// ---------------------------------------------------------------------------

/// Case-insensitive substring test. `needle_lower` must already be
/// lowercased. The common case (ASCII query) scans bytes without
/// allocating — ASCII bytes never occur inside a multi-byte UTF-8
/// sequence, so byte windows are safe on any haystack. A non-ASCII
/// query falls back to lowercasing the haystack.
fn contains_ci(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_empty() {
        return true;
    }
    if needle_lower.is_ascii() {
        let h = haystack.as_bytes();
        let n = needle_lower.as_bytes();
        if n.len() > h.len() {
            return false;
        }
        h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
    } else {
        haystack.to_lowercase().contains(needle_lower)
    }
}

/// Case-insensitive prefix test (same rules as `contains_ci`).
fn starts_with_ci(haystack: &str, needle_lower: &str) -> bool {
    if needle_lower.is_ascii() {
        haystack
            .as_bytes()
            .get(..needle_lower.len())
            .is_some_and(|w| w.eq_ignore_ascii_case(needle_lower.as_bytes()))
    } else {
        haystack.to_lowercase().starts_with(needle_lower)
    }
}

const SEARCH_MAX_HITS: usize = 50;

/// Scan catalogs for a name substring, case-insensitive. Prefix
/// matches rank before mid-name matches; within a tier, playlist
/// order then catalog order (channels, movies, series) is kept.
/// Capped at 50 hits. Pure over the given catalogs so it is
/// unit-testable without `AppState`.
fn search_in_catalogs(catalogs: &[(&str, &str, &IptvCatalog)], query: &str) -> Vec<IptvSearchHit> {
    let needle = query.trim().to_lowercase();
    if needle.is_empty() {
        return Vec::new();
    }
    let mut prefix: Vec<IptvSearchHit> = Vec::new();
    let mut substring: Vec<IptvSearchHit> = Vec::new();
    'outer: for (playlist_id, playlist_name, catalog) in catalogs {
        for item in catalog
            .channels
            .iter()
            .chain(catalog.movies.iter())
            .chain(catalog.series.iter())
        {
            if starts_with_ci(&item.name, &needle) {
                if prefix.len() < SEARCH_MAX_HITS {
                    prefix.push(IptvSearchHit {
                        playlist_id: playlist_id.to_string(),
                        playlist_name: playlist_name.to_string(),
                        item_id: item.id.clone(),
                        kind: item.kind.clone(),
                        name: item.name.clone(),
                        group: item.group.clone(),
                    });
                    if prefix.len() >= SEARCH_MAX_HITS {
                        break 'outer;
                    }
                }
            } else if substring.len() < SEARCH_MAX_HITS && contains_ci(&item.name, &needle) {
                substring.push(IptvSearchHit {
                    playlist_id: playlist_id.to_string(),
                    playlist_name: playlist_name.to_string(),
                    item_id: item.id.clone(),
                    kind: item.kind.clone(),
                    name: item.name.clone(),
                    group: item.group.clone(),
                });
            }
        }
    }
    prefix.extend(substring);
    prefix.truncate(SEARCH_MAX_HITS);
    prefix
}

/// Search every imported playlist's cached catalog (channels +
/// movies + series) by name substring, case-insensitive, cap 50,
/// prefix matches first. Only catalogs already in memory are
/// scanned — a playlist that has not been browsed/refreshed since
/// launch (or whose catalog was never fetched) is skipped rather
/// than fetched, so search stays instant and never surprises the
/// panel; opening the playlist once makes it searchable. Disabled
/// playlists are skipped (their hits could not play). A stale
/// catalog (past the browse TTL) still counts: the names are
/// right, and resolve re-fetches before playing.
#[tauri::command]
pub async fn search_iptv(
    state: State<'_, crate::AppState>,
    query: String,
) -> Result<Vec<IptvSearchHit>, String> {
    if query.trim().is_empty() {
        return Ok(Vec::new());
    }
    let playlists = load_playlists(&state.cache_dir);
    // Warm from the encrypted last-good catalogs so search works
    // after a restart without browsing each playlist first (disk
    // read only for playlists not already in memory; still no
    // network fetch, so search stays instant and panel-polite).
    for pl in playlists.iter().filter(|pl| pl.enabled) {
        warm_catalog_from_disk(&state, &pl.id);
    }
    let cache = match state.iptv_catalogs.lock() {
        Ok(c) => c,
        Err(_) => return Ok(Vec::new()),
    };
    // Playlist (stored) order, enabled only, cached catalogs only;
    // the scan runs under the lock and clones only the hit rows.
    let catalogs: Vec<(&str, &str, &IptvCatalog)> = playlists
        .iter()
        .filter(|pl| pl.enabled)
        .filter_map(|pl| {
            cache
                .get(&pl.id)
                .map(|(cat, _)| (pl.id.as_str(), pl.title.as_str(), &**cat))
        })
        .collect();
    Ok(search_in_catalogs(&catalogs, &query))
}

#[cfg(test)]
mod catchup_ping_search_tests {
    use super::*;
    use std::io::{Read as _, Write as _};
    use std::sync::{Arc, Mutex};

    fn item(id: &str, name: &str, kind: &str, group: &str) -> IptvChannel {
        IptvChannel {
            id: id.to_string(),
            name: name.to_string(),
            logo: String::new(),
            group: group.to_string(),
            url: String::new(),
            user_agent: String::new(),
            referrer: String::new(),
            stream_id: None,
            epg_id: String::new(),
            container_ext: String::new(),
            direct_source: String::new(),
            kind: kind.to_string(),
            has_archive: false,
            archive_days: 0,
        }
    }

    #[test]
    fn archive_fields_parse_from_live_streams() {
        let live = serde_json::json!([
            {"name": "A", "stream_id": 1, "category_id": "1",
             "tv_archive": 1, "tv_archive_duration": 7},
            {"name": "B", "stream_id": 2, "category_id": "1",
             "tv_archive": "1", "tv_archive_duration": "3"},
            {"name": "C", "stream_id": 3, "category_id": "1",
             "tv_archive": true, "tv_archive_duration": 14.0},
            {"name": "D", "stream_id": 4, "category_id": "1",
             "tv_archive": 0, "tv_archive_duration": 7},
            {"name": "E", "stream_id": 5, "category_id": "1",
             "tv_archive": "false", "tv_archive_duration": -2},
            {"name": "F", "stream_id": 6, "category_id": "1"},
            {"name": "G", "stream_id": 7, "category_id": "1",
             "tv_archive": 1, "tv_archive_duration": 999}
        ])
        .to_string();
        let chans = parse_xtream_live(&live, &HashMap::new()).expect("parses");
        let got: Vec<(bool, u32)> = chans
            .iter()
            .map(|c| (c.has_archive, c.archive_days))
            .collect();
        assert_eq!(
            got,
            vec![
                (true, 7),
                (true, 3),
                (true, 14),
                (false, 7),
                (false, 0),  // negative duration clamps to unknown
                (false, 0),  // fields absent entirely
                (true, 365)  // absurd duration clamps
            ]
        );
        // The frontend view carries the camelCase contract names.
        let view = serde_json::to_value(chans[0].to_view()).expect("view serializes");
        assert_eq!(view["hasArchive"], serde_json::json!(true));
        assert_eq!(view["archiveDays"], serde_json::json!(7));
        // Movies / series / M3U items never claim an archive.
        let vod = serde_json::json!([
            {"name": "Film", "stream_id": 7, "category_id": "1",
             "container_extension": "mp4", "tv_archive": 1, "tv_archive_duration": 7}
        ])
        .to_string();
        let movies = parse_xtream_vod(&vod, &HashMap::new()).expect("parses");
        assert!(!movies[0].has_archive && movies[0].archive_days == 0);
    }

    #[test]
    fn archive_window_takes_the_smaller_known_bound() {
        let mut pl = preset_playlist(&SPORTS_PRESETS[0], 0);
        pl.kind = "xtream".to_string();
        let mut ch = item("live-1", "A", "live", "Sports");
        ch.has_archive = true;
        // Neither known ("auto" + panel silent): unbounded.
        pl.archive_duration = "auto".to_string();
        ch.archive_days = 0;
        assert_eq!(archive_window_days(&pl, Some(&ch)), None);
        // Channel only / setting only.
        ch.archive_days = 7;
        assert_eq!(archive_window_days(&pl, Some(&ch)), Some(7));
        pl.archive_duration = "3".to_string();
        ch.archive_days = 0;
        assert_eq!(archive_window_days(&pl, Some(&ch)), Some(3));
        // Both known: the smaller wins either way round.
        ch.archive_days = 7;
        assert_eq!(archive_window_days(&pl, Some(&ch)), Some(3));
        pl.archive_duration = "14".to_string();
        assert_eq!(archive_window_days(&pl, Some(&ch)), Some(7));
        // No channel row (cold catalog): the setting alone bounds.
        assert_eq!(archive_window_days(&pl, None), Some(14));
    }

    #[test]
    fn stream_id_arg_accepts_catalog_id_and_bare_number() {
        assert_eq!(parse_stream_id_arg("live-42").unwrap(), 42);
        assert_eq!(parse_stream_id_arg("42").unwrap(), 42);
        assert_eq!(parse_stream_id_arg(" 42 ").unwrap(), 42);
        assert!(parse_stream_id_arg("live-").is_err());
        assert!(parse_stream_id_arg("sky1").is_err());
    }

    #[test]
    fn civil_date_roundtrip() {
        for (y, m, d) in [
            (1970, 1, 1),
            (2024, 2, 29),
            (2026, 12, 4),
            (2000, 3, 1),
            (1999, 12, 31),
        ] {
            assert_eq!(civil_from_days(days_from_civil(y, m, d)), (y, m, d));
        }
        assert_eq!(days_from_civil(1970, 1, 1), 0);
        assert_eq!(weekday_from_days(0), 4); // Thursday
    }

    #[test]
    fn timezone_offsets_and_dst_rules() {
        // 2026-12-04 12:00 UTC and 2026-07-04 12:00 UTC.
        let winter = 1_796_385_600;
        let summer = 1_783_166_400;
        // Fixed zones.
        assert_eq!(timezone_offset_secs("Asia/Dhaka", winter), Some(6 * 3600));
        assert_eq!(
            timezone_offset_secs("Asia/Kathmandu", winter),
            Some(5 * 3600 + 2700)
        );
        assert_eq!(timezone_offset_secs("UTC", winter), Some(0));
        assert_eq!(timezone_offset_secs("UTC+6", winter), Some(6 * 3600));
        assert_eq!(
            timezone_offset_secs("GMT-05:30", winter),
            Some(-(5 * 3600 + 1800))
        );
        assert_eq!(timezone_offset_secs("+06:00", winter), Some(6 * 3600));
        // Etc/GMT signs are inverted (POSIX style).
        assert_eq!(timezone_offset_secs("Etc/GMT-3", winter), Some(3 * 3600));
        assert_eq!(timezone_offset_secs("Etc/GMT+5", winter), Some(-5 * 3600));
        // EU/UK DST.
        assert_eq!(timezone_offset_secs("Europe/London", winter), Some(0));
        assert_eq!(timezone_offset_secs("Europe/London", summer), Some(3600));
        assert_eq!(timezone_offset_secs("Europe/Paris", winter), Some(3600));
        assert_eq!(timezone_offset_secs("Europe/Paris", summer), Some(2 * 3600));
        // 2026-03-29: clocks go forward 01:00 UTC in London.
        assert_eq!(
            timezone_offset_secs("Europe/London", 1_774_744_200),
            Some(0)
        );
        assert_eq!(
            timezone_offset_secs("Europe/London", 1_774_747_800),
            Some(3600)
        );
        // US DST, incl. the 2026-03-08 spring-forward morning
        // (06:30 UTC = 01:30 EST, 07:30 UTC = 03:30 EDT).
        assert_eq!(
            timezone_offset_secs("America/New_York", winter),
            Some(-5 * 3600)
        );
        assert_eq!(
            timezone_offset_secs("America/New_York", summer),
            Some(-4 * 3600)
        );
        assert_eq!(
            timezone_offset_secs("America/New_York", 1_772_951_400),
            Some(-5 * 3600)
        );
        assert_eq!(
            timezone_offset_secs("America/New_York", 1_772_955_000),
            Some(-4 * 3600)
        );
        // Southern hemisphere: Sydney is on DST in December.
        assert_eq!(
            timezone_offset_secs("Australia/Sydney", winter),
            Some(11 * 3600)
        );
        assert_eq!(
            timezone_offset_secs("Australia/Sydney", summer),
            Some(10 * 3600)
        );
        assert_eq!(
            timezone_offset_secs("Pacific/Auckland", winter),
            Some(13 * 3600)
        );
        // Unknown names are reported, not guessed.
        assert_eq!(timezone_offset_secs("Mars/Olympus", winter), None);
        assert_eq!(timezone_offset_secs("", winter), None);
    }

    #[test]
    fn timeshift_url_uses_server_timezone_wall_clock() {
        // 2026-12-04 12:00 UTC.
        let start = 1_796_385_600;
        let url = xtream_timeshift_url(
            "http://panel.example.com:8080",
            "u@x",
            "p@ss",
            60,
            start,
            Some("Asia/Dhaka"),
            42,
            "ts",
        );
        assert_eq!(
            url,
            "http://panel.example.com:8080/timeshift/u%40x/p%40ss/60/2026-12-04:18-00/42.ts"
        );
        // London in summer is UTC+1; in winter UTC.
        assert_eq!(
            format_server_time(1_783_166_400, Some("Europe/London")),
            "2026-07-04:13-00"
        );
        assert_eq!(
            format_server_time(start, Some("Europe/London")),
            "2026-12-04:12-00"
        );
        // Date rolls over east of UTC late in the day.
        assert_eq!(
            format_server_time(start, Some("Pacific/Auckland")),
            "2026-12-05:01-00"
        );
        // Missing / unknown timezone falls back to UTC.
        assert_eq!(format_server_time(start, None), "2026-12-04:12-00");
        assert_eq!(
            format_server_time(start, Some("Mars/Olympus")),
            "2026-12-04:12-00"
        );
        // Wall-clock strings parse back to the same instant.
        assert_eq!(
            parse_server_local("2026-07-04 13:00:00", Some("Europe/London")),
            Some(1_783_166_400)
        );
        assert_eq!(
            parse_server_local("2026-12-04 18:00", Some("Asia/Dhaka")),
            Some(start)
        );
        assert_eq!(parse_server_local("not a date", None), None);
    }

    #[test]
    fn catchup_conversion_filters_sorts_and_dedupes() {
        let now = 1_796_385_600; // 2026-12-04 12:00 UTC
        let prog = |title: &str, start: i64, end: i64| EpgProgram {
            title: title.to_string(),
            description: String::new(),
            start: String::new(),
            end: String::new(),
            start_timestamp: start,
            end_timestamp: end,
        };
        let rows = catchup_from_epg(
            vec![
                prog("Future", now + 3600, now + 7200),
                prog("Too old", now - 10 * 86_400, now - 10 * 86_400 + 3600),
                prog("Earlier", now - 7200, now - 3600),
                prog("Current", now - 1800, now + 1800),
                prog("Earlier", now - 7200, now - 3600), // duplicate row
                prog("No end", now - 10_800, 0),
            ],
            now,
            Some(7),
            Some("UTC"),
        );
        let titles: Vec<&str> = rows.iter().map(|r| r.title.as_str()).collect();
        // Newest first; future + out-of-window dropped; the
        // currently-airing programme is included; duplicates gone.
        assert_eq!(titles, vec!["Current", "Earlier", "No end"]);
        // Missing end filled from the next programme's start.
        assert_eq!(rows[2].end_utc, now - 7200);
        // No window bound: the old programme survives.
        let rows = catchup_from_epg(
            vec![prog("Too old", now - 10 * 86_400, now - 10 * 86_400 + 3600)],
            now,
            None,
            None,
        );
        assert_eq!(rows.len(), 1);
        // Missing timestamps fall back to wall-clock strings in the
        // panel timezone (18:00 Dhaka = 12:00 UTC = `now` - 2h here
        // is 16:00 Dhaka).
        let mut p = prog("String times", 0, 0);
        p.start = "2026-12-04 16:00:00".to_string();
        p.end = "2026-12-04 17:00:00".to_string();
        let rows = catchup_from_epg(vec![p], now, Some(7), Some("Asia/Dhaka"));
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].start_utc, now - 7200);
        assert_eq!(rows[0].end_utc, now - 3600);
    }

    // -- Fake panel -------------------------------------------------
    //
    // A loopback HTTP server answering `player_api.php` actions from
    // a script. Fake credentials only; nothing here touches a real
    // panel or a stored playlist.

    fn fake_panel(script: Vec<(&'static str, u16, String)>) -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind fake panel");
        let port = listener.local_addr().unwrap().port();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let seen = Arc::clone(&requests);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let Ok(mut sock) = stream else { break };
                let mut buf = [0u8; 8192];
                let n = sock.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]).to_string();
                let line = req.lines().next().unwrap_or("").to_string();
                seen.lock().unwrap().push(line.clone());
                let (status, body) = script
                    .iter()
                    .find(|(needle, _, _)| line.contains(needle))
                    .map(|(_, status, body)| (*status, body.clone()))
                    .unwrap_or((404, "{}".to_string()));
                let resp = format!(
                    "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                let _ = sock.write_all(resp.as_bytes());
            }
        });
        (format!("http://127.0.0.1:{port}"), requests)
    }

    fn fake_xtream_playlist(server: &str) -> IptvPlaylist {
        let mut pl = preset_playlist(&SPORTS_PRESETS[0], 0);
        pl.kind = "xtream".to_string();
        pl.url = server.to_string();
        pl.username = "fake-user".to_string();
        pl.password = "fake-pass".to_string();
        pl.archive_duration = "auto".to_string();
        pl.server_timezone = Some("Europe/London".to_string());
        pl
    }

    fn epg_body(now: i64) -> String {
        serde_json::json!({"epg_listings": [
            {"title": B64.encode("Match Replay"),
             "description": B64.encode("Full match"),
             "start": "", "end": "",
             "start_timestamp": now - 7200, "end_timestamp": now - 3600},
            {"title": B64.encode("Future Show"),
             "description": "",
             "start": "", "end": "",
             "start_timestamp": now + 3600, "end_timestamp": now + 7200},
            {"title": "Ancient Show",
             "description": "",
             "start": "", "end": "",
             "start_timestamp": now - 10 * 86_400,
             "end_timestamp": now - 10 * 86_400 + 3600}
        ]})
        .to_string()
    }

    fn test_client() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("test client builds")
    }

    #[tokio::test]
    async fn catchup_programs_from_fake_panel_simple_table() {
        let now = 1_796_385_600;
        let (server, requests) =
            fake_panel(vec![("action=get_simple_data_table", 200, epg_body(now))]);
        let pl = fake_xtream_playlist(&server);
        let rows = fetch_catchup_programs(&test_client(), &pl, 42, now, Some(7))
            .await
            .expect("programs fetch");
        // Base64 decoded; future + out-of-window rows filtered.
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Match Replay");
        assert_eq!(rows[0].description, "Full match");
        assert_eq!(rows[0].start_utc, now - 7200);
        assert_eq!(rows[0].end_utc, now - 3600);
        let seen = requests.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        assert!(
            seen[0].contains("action=get_simple_data_table"),
            "{}",
            seen[0]
        );
        assert!(seen[0].contains("stream_id=42"), "{}", seen[0]);
    }

    #[tokio::test]
    async fn catchup_programs_fall_back_to_short_epg() {
        let now = 1_796_385_600;
        // Panel does not serve the simple table (404); the large-
        // limit short EPG answers instead.
        let (server, requests) = fake_panel(vec![
            ("action=get_simple_data_table", 404, "{}".to_string()),
            ("action=get_short_epg", 200, epg_body(now)),
        ]);
        let pl = fake_xtream_playlist(&server);
        let rows = fetch_catchup_programs(&test_client(), &pl, 42, now, Some(7))
            .await
            .expect("fallback fetch");
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].title, "Match Replay");
        let seen = requests.lock().unwrap().clone();
        assert_eq!(seen.len(), 2);
        assert!(seen[1].contains("action=get_short_epg"), "{}", seen[1]);
        assert!(seen[1].contains("limit=200"), "{}", seen[1]);
    }

    #[tokio::test]
    async fn catchup_programs_errors_never_carry_credentials() {
        let now = 1_796_385_600;
        let (server, _requests) = fake_panel(vec![
            ("action=get_simple_data_table", 500, "{}".to_string()),
            ("action=get_short_epg", 500, "{}".to_string()),
        ]);
        let pl = fake_xtream_playlist(&server);
        let err = fetch_catchup_programs(&test_client(), &pl, 42, now, Some(7))
            .await
            .expect_err("both failing is an error");
        assert!(err.contains("catch-up guide failed"), "{err}");
        assert!(!err.contains("fake-pass"), "password leaked: {err}");
        assert!(!err.contains("127.0.0.1"), "panel URL leaked: {err}");
        // Simple table empty + fallback failing = empty list.
        let (server, _requests) = fake_panel(vec![
            (
                "action=get_simple_data_table",
                200,
                "{\"epg_listings\": []}".to_string(),
            ),
            ("action=get_short_epg", 500, "{}".to_string()),
        ]);
        let pl = fake_xtream_playlist(&server);
        let rows = fetch_catchup_programs(&test_client(), &pl, 42, now, Some(7))
            .await
            .expect("empty guide is not an error");
        assert!(rows.is_empty());
    }

    #[test]
    fn ping_endpoint_parsing_and_dedupe() {
        assert_eq!(
            endpoint_of_url("https://cdn.example.com/live/x.m3u8"),
            Some(("cdn.example.com".to_string(), 443))
        );
        assert_eq!(
            endpoint_of_url("http://panel.example.com:8080"),
            Some(("panel.example.com".to_string(), 8080))
        );
        assert_eq!(
            endpoint_of_url("http://[::1]:8080/x.ts"),
            Some(("::1".to_string(), 8080))
        );
        assert_eq!(endpoint_of_url("not a url"), None);
        assert_eq!(endpoint_of_url(""), None);
        let a = ("a.example.com".to_string(), 8080);
        let b = ("b.example.com".to_string(), 80);
        let items = vec![
            ("live-1".to_string(), Some(a.clone())),
            ("live-2".to_string(), Some(a.clone())),
            ("live-3".to_string(), Some(b.clone())),
            ("live-4".to_string(), None),
            ("live-5".to_string(), Some(a.clone())),
        ];
        // Same host:port measured once, first-seen order kept.
        assert_eq!(dedupe_endpoints(&items), vec![a, b]);
    }

    #[test]
    fn ping_cache_hits_expires_and_caches_failures() {
        use crate::net::Health;
        let mut cache: PingCache = HashMap::new();
        let ep = ("a.example.com".to_string(), 8080);
        let t0 = std::time::Instant::now();
        assert_eq!(ping_cache_lookup(&mut cache, &ep, t0), None);
        ping_cache_store(&mut cache, ep.clone(), Some(42), Health::Online, t0);
        assert_eq!(
            ping_cache_lookup(&mut cache, &ep, t0),
            Some((Some(42), Health::Online))
        );
        let later = t0 + PING_CACHE_TTL + std::time::Duration::from_secs(1);
        assert_eq!(ping_cache_lookup(&mut cache, &ep, later), None);
        // Offline/unknown outcomes are cached too (no re-probe
        // storm on a dead host), then expire for the refresh.
        ping_cache_store(&mut cache, ep.clone(), None, Health::Offline, t0);
        assert_eq!(
            ping_cache_lookup(&mut cache, &ep, t0),
            Some((None, Health::Offline))
        );
        assert_eq!(ping_cache_lookup(&mut cache, &ep, later), None);
    }

    #[tokio::test]
    async fn ping_measures_tcp_connect_without_http() {
        // A listening socket completes the TCP handshake from its
        // backlog; the probe sends nothing and drops the socket.
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let port = listener.local_addr().unwrap().port();
        let (ms, health) = measure_endpoint(("127.0.0.1".to_string(), port)).await;
        assert!(ms.is_some_and(|v| v >= 1), "loopback connect: {ms:?}");
        assert_eq!(health, crate::net::Health::Online);
        drop(listener);
        // Nothing listening any more: refused = host offline, and
        // no fake latency number.
        let (ms, health) = measure_endpoint(("127.0.0.1".to_string(), port)).await;
        assert_eq!(ms, None);
        assert_eq!(health, crate::net::Health::Offline);
    }

    #[test]
    fn search_matches_prefix_first_across_kinds_and_playlists() {
        let cat_a = IptvCatalog {
            channels: vec![
                item("live-1", "Sky Sports 1", "live", "Sports"),
                item("live-2", "sky news", "live", "News"),
                item("live-3", "Discovery", "live", "Docs"),
            ],
            movies: vec![item("movie-1", "The Sky Movie", "movie", "Films")],
            series: vec![item("series-1", "Skyline", "series", "Drama")],
        };
        let cat_b = IptvCatalog {
            channels: vec![item("live-9", "Sky Arts", "live", "Arts")],
            movies: Vec::new(),
            series: Vec::new(),
        };
        let catalogs = vec![("pl-a", "Panel A", &cat_a), ("pl-b", "Panel B", &cat_b)];
        let hits = search_in_catalogs(&catalogs, "SKY");
        let names: Vec<&str> = hits.iter().map(|h| h.name.as_str()).collect();
        // Prefix matches first (playlist + catalog order), then
        // mid-name matches; case-insensitive throughout.
        assert_eq!(
            names,
            vec![
                "Sky Sports 1",
                "sky news",
                "Skyline",
                "Sky Arts",
                "The Sky Movie"
            ]
        );
        assert_eq!(hits[0].playlist_id, "pl-a");
        assert_eq!(hits[0].playlist_name, "Panel A");
        assert_eq!(hits[0].item_id, "live-1");
        assert_eq!(hits[0].kind, "live");
        assert_eq!(hits[0].group, "Sports");
        assert_eq!(hits[4].kind, "movie");
        // Empty / blank query and no-match query are empty, and a
        // group name alone does not match (name search only).
        assert!(search_in_catalogs(&catalogs, "").is_empty());
        assert!(search_in_catalogs(&catalogs, "   ").is_empty());
        assert!(search_in_catalogs(&catalogs, "zzz").is_empty());
        assert!(search_in_catalogs(&catalogs, "Docs").is_empty());
        // Non-ASCII query matches case-insensitively too.
        let cat_c = IptvCatalog {
            channels: vec![item("live-1", "Café Life", "live", "Docs")],
            movies: Vec::new(),
            series: Vec::new(),
        };
        let hits = search_in_catalogs(&[("pl-c", "Panel C", &cat_c)], "café");
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn search_caps_at_fifty_hits() {
        let cat = IptvCatalog {
            channels: (0..60)
                .map(|i| item(&format!("live-{i}"), &format!("Show {i}"), "live", "All"))
                .collect(),
            movies: Vec::new(),
            series: Vec::new(),
        };
        let hits = search_in_catalogs(&[("pl", "Panel", &cat)], "show");
        assert_eq!(hits.len(), SEARCH_MAX_HITS);
        assert_eq!(hits[0].name, "Show 0");
    }

    fn catalog_item(id: &str, url: &str) -> IptvChannel {
        IptvChannel {
            id: id.to_string(),
            name: format!("Chan {id}"),
            logo: String::new(),
            group: "Sports".to_string(),
            url: url.to_string(),
            user_agent: String::new(),
            referrer: String::new(),
            stream_id: None,
            epg_id: String::new(),
            container_ext: String::new(),
            direct_source: String::new(),
            kind: "live".to_string(),
            has_archive: false,
            archive_days: 0,
        }
    }

    #[test]
    fn catalog_union_never_shrinks() {
        let old = IptvCatalog {
            channels: vec![
                catalog_item("ch-0", "https://example.invalid/a.m3u8"),
                catalog_item("ch-1", "https://example.invalid/b.m3u8"),
            ],
            movies: vec![catalog_item("mv-0", "https://example.invalid/m.m3u8")],
            series: Vec::new(),
        };
        // Partial refresh: one channel with a new link, movies empty.
        let fresh = IptvCatalog {
            channels: vec![catalog_item("ch-0", "https://example.invalid/a2.m3u8")],
            movies: Vec::new(),
            series: Vec::new(),
        };
        let merged = merge_catalog_keep_last_good(Some(old.clone()), fresh);
        // Fresh first, old a.m3u8 appended under suffixed id, b kept.
        assert_eq!(merged.channels.len(), 3);
        assert_eq!(merged.channels[0].url, "https://example.invalid/a2.m3u8");
        assert!(merged
            .channels
            .iter()
            .any(|c| c.id == "ch-0#lastgood" && c.url == "https://example.invalid/a.m3u8"));
        assert!(merged.channels.iter().any(|c| c.id == "ch-1"));
        // Empty fresh type keeps its whole old list.
        assert_eq!(merged.movies.len(), 1);
        // Empty refresh overall keeps everything.
        let merged = merge_catalog_keep_last_good(Some(old), IptvCatalog::default());
        assert_eq!(merged.channels.len(), 2);
        assert_eq!(merged.movies.len(), 1);
    }

    #[test]
    fn catalog_persist_union_and_bak_recovery() {
        let dir = std::env::temp_dir().join("vertex-iptv-catalog-union-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let v1 = IptvCatalog {
            channels: vec![catalog_item("ch-0", "https://example.invalid/a.m3u8")],
            movies: Vec::new(),
            series: Vec::new(),
        };
        persist_catalog(&dir, "pl-u", &v1);
        // Partial persist unions over stored, never shrinks.
        let v2 = IptvCatalog {
            channels: vec![catalog_item("ch-1", "https://example.invalid/b.m3u8")],
            movies: Vec::new(),
            series: Vec::new(),
        };
        persist_catalog(&dir, "pl-u", &v2);
        let (loaded, _) = load_last_good_catalog(&dir, "pl-u").unwrap();
        assert_eq!(loaded.channels.len(), 2);
        // Empty persist writes nothing over it.
        persist_catalog(&dir, "pl-u", &IptvCatalog::default());
        let (loaded, _) = load_last_good_catalog(&dir, "pl-u").unwrap();
        assert_eq!(loaded.channels.len(), 2);
        // Corrupt main recovers from .bak.
        let name = catalog_last_good_name("pl-u");
        assert!(dir.join(format!("{name}.bak")).exists());
        std::fs::write(dir.join(&name), b"{corrupt").unwrap();
        let (loaded, _) = load_last_good_catalog(&dir, "pl-u").expect("bak recovery");
        assert_eq!(loaded.channels.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn backup_playlist_and_catalog_import_merge() {
        let dir = std::env::temp_dir().join("vertex-iptv-backup-import-test");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Existing playlist + catalog.
        let existing = IptvPlaylist {
            id: "pl-1".to_string(),
            kind: "xtream".to_string(),
            title: "Panel".to_string(),
            url: "https://panel.example.invalid".to_string(),
            username: "user1".to_string(),
            password: String::new(),
            enabled: true,
            use_default_ua: true,
            user_agent: String::new(),
            update_interval: "daily".to_string(),
            enable_channels: true,
            enable_movies: true,
            enable_series: true,
            stream_type: "ts".to_string(),
            archive_duration: "auto".to_string(),
            load_epg: true,
            use_all_guides: true,
            count: 1,
            movie_count: 0,
            series_count: 0,
            updated_at: 10,
            created_at: 10,
            expires_at: None,
            status: None,
            epg_urls: Vec::new(),
            server_timezone: None,
            allowed_formats: Vec::new(),
        };
        save_playlists(&dir, std::slice::from_ref(&existing));
        // Corrupt main playlists file recovers from .bak.
        std::fs::write(dir.join("vertex_iptv.json"), "{corrupt").unwrap();
        assert_eq!(load_playlists(&dir).len(), 1);
        assert!(matches!(load_playlists_strict(&dir), PlaylistLoad::Ok(_)));
        save_playlists(&dir, std::slice::from_ref(&existing));

        persist_catalog(
            &dir,
            "pl-1",
            &IptvCatalog {
                channels: vec![catalog_item("ch-0", "https://example.invalid/a.m3u8")],
                movies: Vec::new(),
                series: Vec::new(),
            },
        );
        // Import: same playlist (fills password) + a new one, and a
        // catalog with an extra channel. Nothing is deleted.
        let mut incoming = existing.clone();
        incoming.password = "secret-a".to_string();
        let mut added = existing.clone();
        added.id = "pl-2".to_string();
        added.title = "Other".to_string();
        added.url = "https://other.example.invalid".to_string();
        let counts = import_playlists_merge(&dir, vec![incoming, added]).unwrap();
        assert_eq!(counts.added, 1);
        assert_eq!(counts.merged, 1);
        assert_eq!(counts.total, 2);
        let playlists = load_playlists(&dir);
        assert_eq!(playlists[0].password, "secret-a");

        let mut map = serde_json::Map::new();
        map.insert(
            "pl-1".to_string(),
            catalog_export_value(
                &IptvCatalog {
                    channels: vec![catalog_item("ch-9", "https://example.invalid/z.m3u8")],
                    movies: Vec::new(),
                    series: Vec::new(),
                },
                20,
            )
            .unwrap(),
        );
        let (counts, merged) = import_catalogs_merge(&dir, &map).unwrap();
        assert_eq!(counts.catalogs, 1);
        assert_eq!(counts.items_total, 2);
        assert_eq!(merged[0].1.channels.len(), 2);
        let (loaded, _) = load_last_good_catalog(&dir, "pl-1").unwrap();
        assert_eq!(loaded.channels.len(), 2);
        // Export carries both playlists and the unioned catalog.
        let exported = export_catalogs_value(&dir, &[]);
        assert_eq!(
            exported["pl-1"]["catalog"]["channels"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        let _ = std::fs::remove_dir_all(&dir);
    }
}
