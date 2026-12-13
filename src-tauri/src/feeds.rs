//! VertexTV data layer: encrypted CDN feeds + disk cache + commands.
//!
//! Data sources (verified live 2026-12-02):
//!
//! * Feeds live on a jsDelivr GitHub CDN under two repos (primary, then
//!   mirror on failure). Each file is raw base64 text (the `{"data": ...}`
//!   envelope form is also accepted): base64-decode, then AES-256-CBC
//!   with key = SHA-256 of the feed key, IV = the first 16 bytes of the
//!   decoded blob, the rest is PKCS7 ciphertext. The decrypted body is
//!   JSON. The same construction decrypts the live scores endpoint on
//!   the API host.
//! * `001_config.json` carries the runtime config nested under
//!   `config`: `api_base_url`, `api_backup_url`, `tv_link_url`,
//!   `use_v2_keys`, `enc_dynamic_part` / `enc_dynamic_parts`,
//!   `secure_live_base`, `primary_origin`, `backup_edge`.
//!
//! The disk cache stores decrypted feed JSON (never a resolved stream
//! URL — those persist only encrypted, in `last_good.rs`). Cached
//! entries are trusted for one hour, and after that they are the
//! last-good copy: a failed refetch, or a refetch that comes back
//! successfully decoded but emptied of content, serves the stale
//! copy (marked `stale`) instead of an error or a blank list, and
//! never overwrites it. On top of that, the merged live/channels
//! feeds union over their encrypted last-good stores
//! (`last_good.rs`, never-delete, ported from Android): matches,
//! channels, servers and stream tokens removed or shrunk upstream
//! stay loaded behind the fresh entries, ended matches included,
//! and a total feed failure serves the full last-good merged feed.
//!
//! Live facts worth knowing (2026-12-03, Step 0): the primary repo's
//! `live.json` currently lists live events whose stream tokens are all
//! empty, while the mirror repo's `live.json` carries non-empty tokens
//! for every live stream — but only when fetched from a host serving
//! the current commit: `cdn.jsdelivr.net` served a mirror copy ~3 h
//! stale while `fastly.jsdelivr.net` and `raw.githubusercontent.com`
//! served the current one. Feeds are therefore fetched from every CDN
//! host with the newest copy winning (`fetch_feed_freshest`), and the
//! primary + mirror feeds are merged (`merge_live_feeds` /
//! `merge_channels_feeds`) so the list and the resolver agree on
//! which streams have tokens.

use aes::Aes256;
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::path::Path;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::State;

/// Feed key (native `getFeedKey`). Rust-source constant only.
pub const FEED_KEY: &[u8] = b"Mb0nSp0rts_F33d!K3y@2026";
/// Rotated feed key (native `getFeedKey` in v6.4.4; the key above is
/// `getFeedKeyLegacy` there). The feed decrypt path tries this key
/// first, then `FEED_KEY`, mirroring the app's own rotation-tolerant
/// interceptor — so feeds keep decrypting when the server rotates
/// feed encryption to the new key. Rust-source constant only.
pub const FEED_KEY_V2: &[u8] = b"QVKSryO9i3cYJ5OqYkAM9d9w";
/// App key sent to the backend (`app_key=001`).
pub const APP_KEY: &str = "001";
/// jsDelivr GitHub CDN base. Feed URLs are `{CDN_BASE}<repo>@main<path>`.
pub const CDN_BASE: &str = "https://cdn.jsdelivr.net/gh/";
/// Primary feed repo (the app's `data_repo`).
pub const FEED_PRIMARY_REPO: &str = "ayanjuwel/love_my_bou";
/// Mirror feed repo (the app's `config_mirror_org`).
pub const FEED_MIRROR_REPO: &str = "timehelp101/suuuuuuuui";
/// API hosts used only when the CDN config cannot be fetched at all.
pub const FALLBACK_API_BASE: &str = "https://messiout.top/";
pub const FALLBACK_API_BACKUP: &str = "https://socmyenjoy.com/";
/// Browser user agent used for feed / API / tv_link requests. The tv_link
/// host Cloudflare-blocks non-browser agents (HTTP 403 code 1010).
pub const CHROME_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Safari/537.36";

/// How long a cached feed is trusted before a refetch (seconds).
pub const CACHE_TTL_SECS: u64 = 3600;

const CONFIG_CACHE_FILE: &str = "config_cache.json";
const LIVE_CACHE_FILE: &str = "live_cache.json";
const LIVE_MIRROR_CACHE_FILE: &str = "live_mirror_cache.json";
const CHANNELS_CACHE_FILE: &str = "channels_cache.json";
const CHANNELS_MIRROR_CACHE_FILE: &str = "channels_mirror_cache.json";
const HIGHLIGHTS_CACHE_FILE: &str = "highlights_cache.json";
const SCORES_CACHE_FILE: &str = "scores_cache.json";

/// One HTTP client shared by feeds + resolve (30 s timeout). Held in
/// an `RwLock` so the proxy settings (`net.rs`) can rebuild and swap
/// it at runtime: [`ApiClient::client`] clones the current client
/// (cheap — reqwest clients are `Arc`-backed), and a request already
/// in flight keeps the clone it started with.
pub struct ApiClient {
    client: std::sync::RwLock<reqwest::Client>,
}

impl ApiClient {
    /// Build with the persisted proxy settings applied. The
    /// constructor takes no `cache_dir` (its `main.rs` call site is
    /// fixed), so `proxy.json` is read from the default app-data dir
    /// — the same directory `main.rs` uses as `cache_dir` (see
    /// `net::default_app_data_dir`). No saved settings = the
    /// system-proxy environment is honoured, as before; a saved
    /// disabled setting = explicit `.no_proxy()`; a saved enabled
    /// setting routes through that proxy. A stored configuration
    /// that cannot build falls back to the system-proxy behaviour
    /// rather than panicking on a hand-edited file.
    pub fn new() -> Self {
        let settings = crate::net::startup_proxy_settings();
        let client = build_api_client(settings.as_ref()).unwrap_or_else(|_| {
            eprintln!("[vertex] stored proxy settings are invalid, using system proxy");
            build_api_client(None).expect("reqwest client builds")
        });
        Self {
            client: std::sync::RwLock::new(client),
        }
    }

    /// The current client (a clone; see the struct docs).
    pub fn client(&self) -> reqwest::Client {
        self.client.read().unwrap().clone()
    }

    /// Swap in a rebuilt client (proxy settings changed). Requests
    /// already holding a clone finish on the old route.
    pub fn swap_client(&self, client: reqwest::Client) {
        *self.client.write().unwrap() = client;
    }
}

/// Build the feed/resolve client with the given proxy settings
/// applied (`None` = no saved settings, system proxy honoured; see
/// `net::apply_proxy_settings`). Split out of `ApiClient::new` so
/// `set_proxy_settings` can build the replacement before swapping.
pub(crate) fn build_api_client(
    settings: Option<&crate::net::StoredProxySettings>,
) -> Result<reqwest::Client, String> {
    crate::net::apply_proxy_settings(
        reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(30))
            .user_agent(CHROME_UA),
        settings,
    )?
    .build()
    .map_err(|_| "could not build the HTTP client".to_string())
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Feed decryption (pure, unit-tested)
// ---------------------------------------------------------------------------

/// Decrypt one feed body into JSON.
///
/// The body is raw base64 text; a `{"data": "<base64>"}` envelope is
/// also accepted. Construction: base64-decode, key = SHA-256 of the feed
/// key, IV = first 16 bytes of the decoded blob, the rest is AES-256-CBC
/// / PKCS7 ciphertext. Rotation-tolerant (v6.4.4): the new key is
/// tried first, then the legacy key — the first key that yields valid
/// JSON wins. Errors name the failed step and never include any
/// part of the body.
pub fn decrypt_feed(body: &str) -> Result<serde_json::Value, String> {
    let trimmed = body.trim();
    // Only an object body can be the {"data": ...} envelope; a raw
    // base64 body skips the doomed JSON parse (and the copy).
    let envelope;
    let blob_b64: &str = if trimmed.starts_with('{') {
        envelope = serde_json::from_str::<serde_json::Value>(trimmed).ok();
        match envelope
            .as_ref()
            .and_then(|v| v.get("data"))
            .and_then(|d| d.as_str())
        {
            Some(d) => d,
            None => trimmed,
        }
    } else {
        trimmed
    };
    let raw = B64
        .decode(blob_b64.as_bytes())
        .map_err(|e| format!("feed base64 decode failed: {e}"))?;
    if raw.len() <= 16 {
        return Err("feed blob too short (no IV + ciphertext)".to_string());
    }
    // The last key that worked goes first (0 = unknown yet, the
    // historical new-key-first order; 1 = v2, 2 = legacy), so a
    // feed still on the legacy key does not pay a failed AES +
    // JSON attempt on every fetch. Both keys are always tried, so
    // a server-side rotation is picked up on the next fetch; both
    // failing reports the legacy-key error (the key the current
    // feeds use), so the failure still names the real step.
    static LAST_WORKING_KEY: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    let order: [(u8, &[u8]); 2] =
        if LAST_WORKING_KEY.load(std::sync::atomic::Ordering::Relaxed) == 2 {
            [(2, FEED_KEY), (1, FEED_KEY_V2)]
        } else {
            [(1, FEED_KEY_V2), (2, FEED_KEY)]
        };
    let mut legacy_error = None;
    for (tag, key) in order {
        match decrypt_feed_with_key(&raw, key) {
            Ok(value) => {
                LAST_WORKING_KEY.store(tag, std::sync::atomic::Ordering::Relaxed);
                return Ok(value);
            }
            Err(e) => {
                if tag == 2 {
                    legacy_error = Some(e);
                }
            }
        }
    }
    Err(legacy_error.expect("legacy key was tried"))
}

/// Decrypt one decoded feed blob with one key: key = SHA-256 of the
/// feed key, IV = first 16 bytes, the rest is AES-256-CBC / PKCS7
/// ciphertext, plaintext must be JSON.
fn decrypt_feed_with_key(raw: &[u8], key: &[u8]) -> Result<serde_json::Value, String> {
    let aes_key = Sha256::digest(key);
    let (iv, ciphertext) = raw.split_at(16);
    let decryptor = cbc::Decryptor::<Aes256>::new(aes_key.as_slice().into(), iv.into());
    let plain = decryptor
        .decrypt_padded_vec_mut::<Pkcs7>(ciphertext)
        .map_err(|e| format!("feed AES-CBC decrypt failed: {e}"))?;
    let text = String::from_utf8(plain).map_err(|e| format!("feed plaintext is not UTF-8: {e}"))?;
    serde_json::from_str(&text).map_err(|e| format!("feed plaintext is not JSON: {e}"))
}

// ---------------------------------------------------------------------------
// Runtime config (from the decrypted 001_config.json)
// ---------------------------------------------------------------------------

/// The runtime values the resolve chain needs, read from the decrypted
/// `001_config.json` (`config` object). Defaults keep the app working
/// when the config fetch fails.
#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    pub api_base_url: String,
    pub api_backup_url: String,
    /// Comma-separated tv_link host URLs (may be empty).
    pub tv_link_url: String,
    pub use_v2_keys: bool,
    pub enc_dynamic_part: String,
    pub enc_dynamic_parts: Vec<String>,
    pub secure_live_base: String,
    pub primary_origin: String,
    pub backup_edge: String,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            api_base_url: FALLBACK_API_BASE.to_string(),
            api_backup_url: FALLBACK_API_BACKUP.to_string(),
            tv_link_url: String::new(),
            use_v2_keys: false,
            enc_dynamic_part: String::new(),
            enc_dynamic_parts: Vec::new(),
            secure_live_base: String::new(),
            primary_origin: String::new(),
            backup_edge: String::new(),
        }
    }
}

fn cfg_str(cfg: &serde_json::Value, key: &str) -> String {
    cfg.get(key)
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .trim()
        .to_string()
}

fn cfg_bool(cfg: &serde_json::Value, key: &str) -> bool {
    match cfg.get(key) {
        Some(serde_json::Value::Bool(b)) => *b,
        Some(serde_json::Value::String(s)) => s == "1" || s.eq_ignore_ascii_case("true"),
        Some(serde_json::Value::Number(n)) => n.as_i64().unwrap_or(0) != 0,
        _ => false,
    }
}

/// Parse the decrypted `001_config.json` value into a `RuntimeConfig`.
/// The config object is nested under the top-level `config` key.
pub fn parse_runtime_config(feed: &serde_json::Value) -> RuntimeConfig {
    let mut out = RuntimeConfig::default();
    let cfg = match feed.get("config") {
        Some(c) => c,
        None => return out,
    };
    let base = cfg_str(cfg, "api_base_url");
    if !base.is_empty() {
        out.api_base_url = base;
    }
    let backup = cfg_str(cfg, "api_backup_url");
    if !backup.is_empty() {
        out.api_backup_url = backup;
    }
    out.tv_link_url = cfg_str(cfg, "tv_link_url");
    out.use_v2_keys = cfg_bool(cfg, "use_v2_keys");
    out.enc_dynamic_part = cfg_str(cfg, "enc_dynamic_part");
    // `enc_dynamic_parts` may be a comma-separated string or an array.
    match cfg.get("enc_dynamic_parts") {
        Some(serde_json::Value::String(s)) => {
            out.enc_dynamic_parts = s
                .split(',')
                .map(|p| p.trim().to_string())
                .filter(|p| !p.is_empty())
                .collect();
        }
        Some(serde_json::Value::Array(a)) => {
            out.enc_dynamic_parts = a
                .iter()
                .filter_map(|v| v.as_str().map(|s| s.trim().to_string()))
                .filter(|p| !p.is_empty())
                .collect();
        }
        _ => {}
    }
    out.secure_live_base = cfg_str(cfg, "secure_live_base");
    out.primary_origin = cfg_str(cfg, "primary_origin");
    out.backup_edge = cfg_str(cfg, "backup_edge");
    out
}

impl RuntimeConfig {
    /// tv_link hosts, comma-split, https only, good URL first is handled
    /// by the caller (see `resolve.rs`).
    pub fn tv_link_hosts(&self) -> Vec<String> {
        self.tv_link_url
            .split(',')
            .map(|u| u.trim().to_string())
            .filter(|u| u.starts_with("https://"))
            .collect()
    }

    /// Edge host for the iptv `/v1/iptv/resolve` attempt: the config's
    /// `primary_origin` when set, else the API base. The config
    /// sometimes carries `primary_origin` as a bare host with no
    /// scheme — prepend `https://` then, or every edge attempt
    /// builds a schemeless URL reqwest rejects.
    pub fn edge_host(&self) -> String {
        let origin = self.primary_origin.trim().trim_end_matches('/');
        if origin.is_empty() {
            return self.api_base_url.trim_end_matches('/').to_string();
        }
        if origin.contains("://") {
            origin.to_string()
        } else {
            format!("https://{}", origin.trim_start_matches('/'))
        }
    }

    /// VPS host for the signed iptv `/api/iptv_resolve.php` attempt.
    pub fn vps_host(&self) -> String {
        self.api_base_url.trim_end_matches('/').to_string()
    }

    /// All dynamic-part candidates for local token decryption, in dex
    /// order: the list, then the single value.
    pub fn dynamic_parts(&self) -> Vec<String> {
        let mut parts = self.enc_dynamic_parts.clone();
        if !self.enc_dynamic_part.is_empty() {
            parts.push(self.enc_dynamic_part.clone());
        }
        parts
    }
}

// ---------------------------------------------------------------------------
// Cache helpers
// ---------------------------------------------------------------------------

fn read_cache(cache_dir: &Path, file: &str) -> Option<(Arc<serde_json::Value>, u64)> {
    // Main file first, then the `.bak` mirror (main corrupt or
    // truncated after a crash).
    for name in [file.to_string(), format!("{file}.bak")] {
        let Some(text) = std::fs::read_to_string(cache_dir.join(&name)).ok() else {
            continue;
        };
        let Some(mut value) = serde_json::from_str::<serde_json::Value>(&text).ok() else {
            continue;
        };
        let Some(fetched_at) = value.get("fetched_at").and_then(|v| v.as_u64()) else {
            continue;
        };
        // Take the feed out of the envelope instead of cloning it; the
        // Arc is what the memory cache and every reader share.
        let Some(data) = value.as_object_mut().and_then(|obj| obj.remove("data")) else {
            continue;
        };
        return Some((Arc::new(data), fetched_at));
    }
    None
}

fn write_cache(cache_dir: &Path, file: &str, data: &serde_json::Value) {
    // Same envelope shape as before, built around the serialized
    // feed so the payload is never cloned into an envelope value.
    let text = format!(
        "{{\"fetched_at\":{},\"data\":{}}}",
        now_secs(),
        serde_json::to_string(data).unwrap_or_else(|_| "null".to_string())
    );
    // Atomic + owner-only: this file is the last-good copy, so a
    // crash mid-write must leave the previous feed intact, and the
    // decrypted JSON (stream tokens included) stays owner-readable.
    if crate::last_good::atomic_write_restricted(cache_dir.join(file).as_path(), text.as_bytes())
        .is_ok()
    {
        // `.bak` mirror of the just-saved good state.
        let _ = crate::last_good::atomic_write_restricted(
            cache_dir.join(format!("{file}.bak")).as_path(),
            text.as_bytes(),
        );
    }
}

/// `write_cache` on the background persist queue: serializing +
/// fsyncing a multi-MB feed never blocks the load that fetched it.
/// The memory cache is updated synchronously by the caller, so
/// readers in this process see the new feed immediately either way.
fn write_cache_background(
    cache_dir: std::path::PathBuf,
    file: String,
    data: Arc<serde_json::Value>,
) {
    crate::last_good::spawn_persist(move || write_cache(&cache_dir, &file, &data));
}

/// Does a decoded feed actually carry content? A fetch can succeed
/// and decode yet come back emptied (upstream removed the list);
/// that must not overwrite the last-good copy. Known list shapes
/// are checked by their arrays; anything else (config, scores)
/// counts as content when it has keys beyond status/timestamp
/// boilerplate. Pure (unit-tested).
fn feed_has_content(feed: &serde_json::Value) -> bool {
    let source = feed.get("data").unwrap_or(feed);
    if let Some(categories) = source.get("categories").and_then(|v| v.as_array()) {
        let channels = categories.iter().any(|cat| {
            cat.get("channels")
                .and_then(|v| v.as_array())
                .is_some_and(|c| !c.is_empty())
        });
        let playlists = source
            .get("playlists")
            .and_then(|v| v.as_array())
            .is_some_and(|p| !p.is_empty());
        return channels || playlists;
    }
    for key in ["live", "upcoming", "ended", "highlights", "matches"] {
        if let Some(list) = source.get(key).and_then(|v| v.as_array()) {
            if !list.is_empty() {
                return true;
            }
        }
    }
    if ["live", "upcoming", "ended", "highlights", "matches"]
        .iter()
        .any(|key| source.get(key).is_some())
    {
        return false;
    }
    source
        .as_object()
        .is_some_and(|obj| obj.keys().any(|k| k != "status" && k != "server_time_utc"))
}

/// Accept a freshly fetched feed, unless it decoded empty while a
/// content-bearing last-good copy exists — then serve (and keep)
/// the last-good copy, exactly like a fetch failure.
fn accept_or_stale(
    cache_dir: &Path,
    cache_file: &str,
    fetched: Result<serde_json::Value, String>,
) -> Result<(Arc<serde_json::Value>, u64), String> {
    match fetched {
        Ok(json) if feed_has_content(&json) => {
            let json = Arc::new(json);
            write_cache_background(
                cache_dir.to_path_buf(),
                cache_file.to_string(),
                Arc::clone(&json),
            );
            let fetched_at = now_secs();
            feed_mem_put(cache_dir, cache_file, Arc::clone(&json), fetched_at);
            Ok((json, fetched_at))
        }
        Ok(json) => match stale_cache(cache_dir, cache_file) {
            Some((stale, fetched_at)) if feed_has_content(&stale) => {
                eprintln!("[vertex] feed {cache_file} came back empty, serving last-good cache");
                Ok((stale, fetched_at))
            }
            // Nothing better saved: an empty feed is the truth.
            // Not cached, so the next load retries the network.
            _ => Ok((Arc::new(json), now_secs())),
        },
        Err(e) => stale_or_error(Err(e), stale_cache(cache_dir, cache_file)),
    }
}

fn cache_is_fresh(fetched_at: u64) -> bool {
    now_secs().saturating_sub(fetched_at) < CACHE_TTL_SECS
}

// ---------------------------------------------------------------------------
// In-memory feed cache
// ---------------------------------------------------------------------------
//
// The disk cache alone meant every resolve re-read, re-parsed and
// re-merged the feed JSON (the merged live/channels feeds are the
// big ones). These statics keep the parsed feeds — and the merged
// results — in memory for the same 1-hour TTL the disk cache uses,
// keyed by cache dir so tests with temp dirs never see the app's
// entries. `force` loads bypass the read and replace the entry, so
// `refresh_feeds` / `get_live_events(force)` are the invalidation
// path. Entries carry the underlying fetch time, so a merged result
// built from a 59-minute-old disk cache expires 1 minute later, not
// a fresh hour after the merge. Memory only, like everything else
// feed-shaped: the merged feeds contain stream tokens and are never
// written anywhere new (the disk cache already holds the same
// decrypted JSON).

/// Parsed feed JSON by (cache_dir, cache file) with its fetch time.
/// Values are `Arc`s: a cache hit clones the pointer, never the
/// whole feed JSON (and never under the lock).
type FeedMemCache = std::sync::Mutex<
    std::collections::HashMap<(std::path::PathBuf, String), (Arc<serde_json::Value>, u64)>,
>;

fn feed_mem_cache() -> &'static FeedMemCache {
    static CACHE: std::sync::OnceLock<FeedMemCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

fn feed_mem_get(cache_dir: &Path, file: &str) -> Option<(Arc<serde_json::Value>, u64)> {
    let cache = feed_mem_cache().lock().unwrap();
    match cache.get(&(cache_dir.to_path_buf(), file.to_string())) {
        Some((data, fetched_at)) if cache_is_fresh(*fetched_at) => {
            Some((Arc::clone(data), *fetched_at))
        }
        _ => None,
    }
}

/// Any in-memory entry regardless of age (stale-cache fallback when
/// a refetch fails outright: old matches beat an error screen).
fn feed_mem_get_stale(cache_dir: &Path, file: &str) -> Option<(Arc<serde_json::Value>, u64)> {
    let cache = feed_mem_cache().lock().unwrap();
    cache
        .get(&(cache_dir.to_path_buf(), file.to_string()))
        .map(|(data, fetched_at)| (Arc::clone(data), *fetched_at))
}

/// Stale copy of a feed from memory or disk, any age.
fn stale_cache(cache_dir: &Path, file: &str) -> Option<(Arc<serde_json::Value>, u64)> {
    feed_mem_get_stale(cache_dir, file).or_else(|| read_cache(cache_dir, file))
}

/// Fetch result, or the stale copy when the fetch failed and one
/// exists. The stale fetch time is preserved, so the next load
/// retries the network instead of trusting the stale copy afresh.
fn stale_or_error(
    result: Result<(Arc<serde_json::Value>, u64), String>,
    stale: Option<(Arc<serde_json::Value>, u64)>,
) -> Result<(Arc<serde_json::Value>, u64), String> {
    match (result, stale) {
        (Ok(v), _) => Ok(v),
        (Err(e), Some(stale)) => {
            eprintln!("[vertex] feed fetch failed, serving stale cache: {e}");
            Ok(stale)
        }
        (Err(e), None) => Err(e),
    }
}

fn feed_mem_put(cache_dir: &Path, file: &str, data: Arc<serde_json::Value>, fetched_at: u64) {
    feed_mem_cache().lock().unwrap().insert(
        (cache_dir.to_path_buf(), file.to_string()),
        (data, fetched_at),
    );
}

/// Merged live result by cache dir, with the unix time it expires
/// (oldest input fetch + TTL; sooner when the mirror was missing —
/// see `load_merged_live_feeds`).
type MergedLiveMemCache = std::sync::Mutex<
    std::collections::HashMap<
        std::path::PathBuf,
        (Arc<LiveEventsResult>, Arc<serde_json::Value>, u64),
    >,
>;

fn merged_live_mem_cache() -> &'static MergedLiveMemCache {
    static CACHE: std::sync::OnceLock<MergedLiveMemCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// Merged channels feed by cache dir, with its expiry (same rule as
/// the merged live cache).
type MergedChannelsMemCache =
    std::sync::Mutex<std::collections::HashMap<std::path::PathBuf, (Arc<serde_json::Value>, u64)>>;

fn merged_channels_mem_cache() -> &'static MergedChannelsMemCache {
    static CACHE: std::sync::OnceLock<MergedChannelsMemCache> = std::sync::OnceLock::new();
    CACHE.get_or_init(|| std::sync::Mutex::new(std::collections::HashMap::new()))
}

/// How long a primary-only merged result (mirror fetch failed) is
/// kept in memory before the mirror is retried. Short, so a mirror
/// outage does not hide mirror tokens for the full hour; the primary
/// itself stays disk-cached either way.
const MERGED_NO_MIRROR_TTL_SECS: u64 = 60;

/// Expiry for a merged result: the oldest input's fetch time + the
/// cache TTL, capped to a short retry window when the mirror is
/// missing.
fn merged_expiry(primary_fetched_at: u64, mirror_fetched_at: Option<u64>) -> u64 {
    match mirror_fetched_at {
        Some(m) => primary_fetched_at.min(m) + CACHE_TTL_SECS,
        None => now_secs() + MERGED_NO_MIRROR_TTL_SECS,
    }
}

/// Drop the in-memory merged live/channels results for one cache
/// dir (backup import landed new last-good data behind them).
pub(crate) fn clear_merged_caches(cache_dir: &Path) {
    merged_live_mem_cache().lock().unwrap().remove(cache_dir);
    merged_channels_mem_cache()
        .lock()
        .unwrap()
        .remove(cache_dir);
}

#[cfg(test)]
fn clear_feed_mem_caches() {
    feed_mem_cache().lock().unwrap().clear();
    merged_live_mem_cache().lock().unwrap().clear();
    merged_channels_mem_cache().lock().unwrap().clear();
}

/// Classify a reqwest failure without its Display text, which
/// embeds the request URL. Classes: timeout / body / decode /
/// connect / status / redirect / request / network. The v0.4.20
/// field failure was `decode` ("error decoding response body") on
/// the ~0.7 MB gzip live.json body on every CDN host while smaller
/// bodies worked — hence the identity-encoding retry below.
fn classify_reqwest_error(e: &reqwest::Error) -> &'static str {
    if e.is_timeout() {
        "timeout"
    } else if e.is_decode() {
        "body/decode"
    } else if e.is_body() {
        "body"
    } else if e.is_connect() {
        "connect"
    } else if e.is_status() {
        "status"
    } else if e.is_redirect() {
        "redirect"
    } else if e.is_request() {
        "request"
    } else {
        "network"
    }
}

/// Join every host/repo failure into one message (error unmasking:
/// the old code reported only the last failure, hiding that all
/// hosts failed the same way). Inputs are already URL/secret-free.
fn join_feed_errors(context: &str, errors: &[String]) -> String {
    format!("{context}: {}", errors.join("; "))
}

/// Run `fetch(false)` (normal gzip negotiation); on failure retry
/// once with `fetch(true)` (Accept-Encoding: identity, so the body
/// arrives uncompressed). Both failures are reported together.
async fn fetch_with_identity_retry<F, Fut>(mut fetch: F) -> Result<serde_json::Value, String>
where
    F: FnMut(bool) -> Fut,
    Fut: std::future::Future<Output = Result<serde_json::Value, String>>,
{
    match fetch(false).await {
        Ok(v) => Ok(v),
        Err(first) => match fetch(true).await {
            Ok(v) => Ok(v),
            Err(second) => Err(join_feed_errors(
                "gzip and identity-encoding fetches failed",
                &[first, second],
            )),
        },
    }
}

/// Sequential identity-encoding pass over the CDN hosts: first
/// success wins, later hosts are not tried. All failures collected.
async fn fetch_identity_sequential<F, Fut>(mut fetch: F) -> Result<serde_json::Value, String>
where
    F: FnMut(&'static str) -> Fut,
    Fut: std::future::Future<Output = Result<serde_json::Value, String>>,
{
    let mut errors = Vec::new();
    for (host_name, _) in CDN_HOSTS {
        match fetch(host_name).await {
            Ok(v) => return Ok(v),
            Err(e) => errors.push(e),
        }
    }
    Err(join_feed_errors(
        "identity-encoding retry failed on all CDN hosts",
        &errors,
    ))
}

/// Fetch one feed file from the CDN (primary repo, mirror on failure),
/// decrypt it, and return the JSON. Both repos failing reports both
/// failures, not just the last.
async fn fetch_feed(client: &reqwest::Client, path: &str) -> Result<serde_json::Value, String> {
    let mut errors = Vec::new();
    for repo in [FEED_PRIMARY_REPO, FEED_MIRROR_REPO] {
        match fetch_feed_from_repo(client, repo, path).await {
            Ok(json) => return Ok(json),
            Err(e) => errors.push(e),
        }
    }
    Err(join_feed_errors(
        &format!("feed {path} failed from primary and mirror repos"),
        &errors,
    ))
}

/// Fetch + decrypt one feed file from ONE repo (no repo fallback),
/// with the identity-encoding retry on failure.
async fn fetch_feed_from_repo(
    client: &reqwest::Client,
    repo: &str,
    path: &str,
) -> Result<serde_json::Value, String> {
    fetch_with_identity_retry(|identity| async move {
        fetch_feed_from_repo_once(client, repo, path, identity).await
    })
    .await
}

/// One attempt against one repo on the default CDN host.
async fn fetch_feed_from_repo_once(
    client: &reqwest::Client,
    repo: &str,
    path: &str,
    identity: bool,
) -> Result<serde_json::Value, String> {
    let url = format!("{CDN_BASE}{repo}@main{path}");
    let encoding = if identity { "identity" } else { "gzip" };
    let mut req = client.get(&url);
    if identity {
        req = req.header(reqwest::header::ACCEPT_ENCODING, "identity");
    }
    let resp = req.send().await.map_err(|e| {
        format!(
            "feed {path} request failed ({repo}, {encoding}): {}",
            classify_reqwest_error(&e)
        )
    })?;
    if !resp.status().is_success() {
        return Err(format!(
            "feed {path} HTTP {} from {repo} ({encoding}): status",
            resp.status().as_u16()
        ));
    }
    let body = resp.text().await.map_err(|e| {
        format!(
            "feed {path} read failed ({repo}, {encoding}): {}",
            classify_reqwest_error(&e)
        )
    })?;
    decrypt_feed(&body).map_err(|e| format!("feed {path} decrypt failed ({repo}, {encoding}): {e}"))
}

/// CDN hosts that serve the same GitHub repo files. Step 0 (2026-12-03)
/// proved jsDelivr's `cdn.jsdelivr.net` edge can serve a mirror copy
/// ~3 h stale while `fastly.jsdelivr.net` and `raw.githubusercontent.com`
/// serve the current commit — so freshness-critical feeds are fetched
/// from every host and the newest copy wins (see
/// `fetch_feed_freshest`). `statically.io` is not listed: it was
/// unreachable from this VM.
const CDN_HOSTS: [(&str, &str); 3] = [
    ("fastly", "https://fastly.jsdelivr.net/gh/"),
    ("raw", "https://raw.githubusercontent.com/"),
    ("jsdelivr", "https://cdn.jsdelivr.net/gh/"),
];

/// Fetch + decrypt one feed file from ONE repo on ONE CDN host.
/// `identity` sends `Accept-Encoding: identity` so the body arrives
/// uncompressed (the retry for gzip body-transfer failures).
async fn fetch_feed_from_repo_host(
    client: &reqwest::Client,
    host_name: &str,
    repo: &str,
    path: &str,
    identity: bool,
) -> Result<serde_json::Value, String> {
    let base = CDN_HOSTS
        .iter()
        .find(|(name, _)| *name == host_name)
        .map(|(_, base)| *base)
        .ok_or_else(|| format!("unknown CDN host {host_name}"))?;
    // raw.githubusercontent uses `{repo}/main{path}`; the jsDelivr
    // hosts use `{repo}@main{path}`.
    let url = if host_name == "raw" {
        format!("{base}{repo}/main{path}")
    } else {
        format!("{base}{repo}@main{path}")
    };
    let encoding = if identity { "identity" } else { "gzip" };
    let mut req = client.get(&url);
    if identity {
        req = req.header(reqwest::header::ACCEPT_ENCODING, "identity");
    }
    let resp = req.send().await.map_err(|e| {
        format!(
            "feed {path} request failed ({repo} via {host_name}, {encoding}): {}",
            classify_reqwest_error(&e)
        )
    })?;
    if !resp.status().is_success() {
        return Err(format!(
            "feed {path} HTTP {} from {repo} via {host_name} ({encoding}): status",
            resp.status().as_u16()
        ));
    }
    let body = resp.text().await.map_err(|e| {
        format!(
            "feed {path} read failed ({repo} via {host_name}, {encoding}): {}",
            classify_reqwest_error(&e)
        )
    })?;
    decrypt_feed(&body).map_err(|e| {
        format!("feed {path} decrypt failed ({repo} via {host_name}, {encoding}): {e}")
    })
}

/// The feed's own timestamp, for freshness comparison. Feeds carry
/// `server_time_utc` as `"YYYY-MM-DD HH:MM:SS"`, which compares
/// correctly as a plain string; a missing timestamp sorts oldest.
fn feed_server_time(feed: &serde_json::Value) -> &str {
    feed.get("server_time_utc")
        .and_then(|v| v.as_str())
        .unwrap_or("")
}

/// Newest successful copy by `server_time_utc` (first wins ties),
/// or every failure collected for the error message.
fn pick_freshest(
    results: Vec<Result<serde_json::Value, String>>,
) -> Result<serde_json::Value, Vec<String>> {
    let mut best: Option<serde_json::Value> = None;
    let mut errors = Vec::new();
    for r in results {
        match r {
            Ok(feed) => {
                let newer = match &best {
                    None => true,
                    Some(b) => feed_server_time(&feed) > feed_server_time(b),
                };
                if newer {
                    best = Some(feed);
                }
            }
            Err(e) => errors.push(e),
        }
    }
    best.ok_or(errors)
}

/// Fetch one repo's feed file from every CDN host concurrently and
/// return the newest copy by `server_time_utc` (first host wins
/// ties). If the whole concurrent gzip pass fails (the v0.4.20
/// field failure: body/decode errors on all hosts), retry the
/// hosts sequentially with `Accept-Encoding: identity`, first
/// success wins. Total failure reports every host error from both
/// passes, classified, with no URLs.
async fn fetch_feed_freshest(
    client: &reqwest::Client,
    repo: &str,
    path: &str,
) -> Result<serde_json::Value, String> {
    let (fastly, raw, jsdelivr) = tokio::join!(
        fetch_feed_from_repo_host(client, "fastly", repo, path, false),
        fetch_feed_from_repo_host(client, "raw", repo, path, false),
        fetch_feed_from_repo_host(client, "jsdelivr", repo, path, false),
    );
    match pick_freshest(vec![fastly, raw, jsdelivr]) {
        Ok(feed) => Ok(feed),
        Err(gzip_errors) => {
            eprintln!(
                "[vertex] feed {path} gzip pass failed on all CDN hosts ({repo}), identity retry: {}",
                gzip_errors.join("; ")
            );
            match fetch_identity_sequential(|host| async move {
                fetch_feed_from_repo_host(client, host, repo, path, true).await
            })
            .await
            {
                Ok(feed) => Ok(feed),
                Err(identity_error) => Err(join_feed_errors(
                    &format!("all CDN hosts failed for {path} ({repo})"),
                    &[gzip_errors.join("; "), identity_error],
                )),
            }
        }
    }
}

/// Live feed from the mirror repo only, uncached. Used by
/// `resolve_stream` when the primary feed lists a live event's stream
/// without a token: the primary repo's live tokens are currently all
/// empty while the mirror's are populated (same events, same ids).
pub async fn load_live_feed_mirror(client: &reqwest::Client) -> Result<serde_json::Value, String> {
    fetch_feed_from_repo(client, FEED_MIRROR_REPO, "/live.json").await
}

/// Channels feed from the mirror repo only, uncached. Same reason as
/// `load_live_feed_mirror`: the primary repo's channel tokens are
/// currently empty while the mirror's are populated.
pub async fn load_channels_feed_mirror(
    client: &reqwest::Client,
) -> Result<serde_json::Value, String> {
    fetch_feed_from_repo(client, FEED_MIRROR_REPO, "/channels.json").await
}

/// Load a feed, using the 1-hour caches (memory, then disk) unless
/// `force`. Returns the feed and when it was fetched.
async fn load_feed_at(
    client: &reqwest::Client,
    cache_dir: &Path,
    cache_file: &str,
    path: &str,
    force: bool,
) -> Result<(Arc<serde_json::Value>, u64), String> {
    if !force {
        if let Some(hit) = feed_mem_get(cache_dir, cache_file) {
            return Ok(hit);
        }
        if let Some((cached, fetched_at)) = read_cache(cache_dir, cache_file) {
            if cache_is_fresh(fetched_at) {
                feed_mem_put(cache_dir, cache_file, Arc::clone(&cached), fetched_at);
                return Ok((cached, fetched_at));
            }
        }
    }
    accept_or_stale(cache_dir, cache_file, fetch_feed(client, path).await)
}

/// Load a feed, using the 1-hour caches unless `force`.
async fn load_feed(
    client: &reqwest::Client,
    cache_dir: &Path,
    cache_file: &str,
    path: &str,
    force: bool,
) -> Result<Arc<serde_json::Value>, String> {
    let (feed, fetched_at) = load_feed_at(client, cache_dir, cache_file, path, force).await?;
    // Additive stale marker (frontend may ignore it): present only
    // when the copy served is past the cache TTL, i.e. a refetch
    // failed or came back empty and this is the last-good copy.
    // Only that stale path pays a clone to attach the marker; the
    // shared cached copy is never mutated.
    if !cache_is_fresh(fetched_at) && feed.is_object() {
        let mut marked = (*feed).clone();
        if let Some(obj) = marked.as_object_mut() {
            obj.insert("stale".to_string(), serde_json::Value::Bool(true));
        }
        return Ok(Arc::new(marked));
    }
    Ok(feed)
}

pub async fn load_config_feed(
    client: &reqwest::Client,
    cache_dir: &Path,
    force: bool,
) -> Result<Arc<serde_json::Value>, String> {
    load_feed(
        client,
        cache_dir,
        CONFIG_CACHE_FILE,
        "/001_config.json",
        force,
    )
    .await
}

/// Primary-repo live feed, single-host fetch. Kept for the ignored
/// `live_primary_token_check` test; production paths use the merged
/// loader (`load_merged_live_feeds`).
#[allow(dead_code)]
pub async fn load_live_feed(
    client: &reqwest::Client,
    cache_dir: &Path,
    force: bool,
) -> Result<Arc<serde_json::Value>, String> {
    load_feed(client, cache_dir, LIVE_CACHE_FILE, "/live.json", force).await
}

/// Load one repo's feed file, using the 1-hour caches (memory, then
/// disk) unless `force`, fetching the newest copy across CDN hosts
/// on a miss (see `fetch_feed_freshest`). Returns the feed and when
/// it was fetched.
async fn load_repo_feed_freshest(
    client: &reqwest::Client,
    cache_dir: &Path,
    cache_file: &str,
    repo: &str,
    path: &str,
    force: bool,
) -> Result<(Arc<serde_json::Value>, u64), String> {
    if !force {
        if let Some(hit) = feed_mem_get(cache_dir, cache_file) {
            return Ok(hit);
        }
        if let Some((cached, fetched_at)) = read_cache(cache_dir, cache_file) {
            if cache_is_fresh(fetched_at) {
                feed_mem_put(cache_dir, cache_file, Arc::clone(&cached), fetched_at);
                return Ok((cached, fetched_at));
            }
        }
    }
    accept_or_stale(
        cache_dir,
        cache_file,
        fetch_feed_freshest(client, repo, path).await,
    )
}

pub async fn load_highlights_feed(
    client: &reqwest::Client,
    cache_dir: &Path,
    force: bool,
) -> Result<Arc<serde_json::Value>, String> {
    load_feed(
        client,
        cache_dir,
        HIGHLIGHTS_CACHE_FILE,
        "/highlights.json",
        force,
    )
    .await
}

/// Load the runtime config, falling back to defaults when the CDN config
/// cannot be fetched (the two API hosts are then the hardcoded fallbacks).
pub async fn load_runtime_config(client: &reqwest::Client, cache_dir: &Path) -> RuntimeConfig {
    match load_config_feed(client, cache_dir, false).await {
        Ok(feed) => parse_runtime_config(&feed),
        Err(e) => {
            eprintln!("[vertex] config fetch failed, using defaults: {e}");
            RuntimeConfig::default()
        }
    }
}

// ---------------------------------------------------------------------------
// Event model (the exact contract the frontend implements against)
// ---------------------------------------------------------------------------

fn id_str(v: Option<&serde_json::Value>) -> String {
    match v {
        Some(serde_json::Value::String(s)) => s.clone(),
        Some(serde_json::Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

/// `id_str` without allocating when the id is already a string
/// (the common case in merge/annotate loops over every stream).
fn id_cow<'a>(v: Option<&'a serde_json::Value>) -> std::borrow::Cow<'a, str> {
    match v {
        Some(serde_json::Value::String(s)) => std::borrow::Cow::Borrowed(s),
        Some(serde_json::Value::Number(n)) => std::borrow::Cow::Owned(n.to_string()),
        _ => std::borrow::Cow::Borrowed(""),
    }
}

fn obj_str<'a>(v: Option<&'a serde_json::Value>, key: &str) -> &'a str {
    v.and_then(|o| o.get(key))
        .and_then(|x| x.as_str())
        .unwrap_or("")
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TeamRef {
    pub id: String,
    pub name: String,
    pub logo: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TournamentRef {
    pub id: String,
    pub name: String,
    pub logo: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SportRef {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MatchTypeRef {
    pub id: String,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct EventStreamRef {
    pub id: String,
    pub title: String,
    pub stream_type: String,
    pub position: i64,
    /// True when either feed carries a non-empty token for this
    /// stream. The picker shows this; the resolver is the authority
    /// on whether the token actually plays.
    pub has_token: bool,
    /// Which feed the token came from: `"primary"`, `"mirror"`, or
    /// `"none"` when neither feed carries one.
    pub token_source: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Event {
    pub id: String,
    pub status: String,
    pub start_time_utc: String,
    pub start_timestamp: i64,
    pub tournament: TournamentRef,
    pub sport: SportRef,
    pub team1: TeamRef,
    pub team2: TeamRef,
    pub match_type: MatchTypeRef,
    /// Stream metadata only — tokens never leave Rust memory.
    pub streams: Vec<EventStreamRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LiveEventsResult {
    pub status: bool,
    pub server_time_utc: String,
    /// The mirror feed's own timestamp ("" when the mirror could not
    /// be fetched). Lets the UI say how fresh the token source is.
    pub mirror_server_time_utc: String,
    /// True when this is the last-good copy served after a failed
    /// or emptied refetch (additive; older frontends ignore it).
    #[serde(default)]
    pub stale: bool,
    pub live: Vec<Event>,
    pub upcoming: Vec<Event>,
    pub ended: Vec<Event>,
}

fn map_event(v: &serde_json::Value) -> Event {
    let team = |key: &str| TeamRef {
        id: id_str(v.get(key).and_then(|t| t.get("id"))),
        name: obj_str(v.get(key), "name").to_string(),
        logo: obj_str(v.get(key), "logo").to_string(),
    };
    Event {
        id: id_str(v.get("id")),
        status: obj_str(Some(v), "status").to_string(),
        start_time_utc: obj_str(Some(v), "start_time_utc").to_string(),
        start_timestamp: v
            .get("start_timestamp")
            .and_then(|x| x.as_i64())
            .unwrap_or(0),
        tournament: TournamentRef {
            id: id_str(v.get("tournament").and_then(|t| t.get("id"))),
            name: obj_str(v.get("tournament"), "name").to_string(),
            logo: obj_str(v.get("tournament"), "logo").to_string(),
        },
        sport: SportRef {
            id: id_str(v.get("sport").and_then(|t| t.get("id"))),
            name: obj_str(v.get("sport"), "name").to_string(),
        },
        team1: team("team1"),
        team2: team("team2"),
        match_type: MatchTypeRef {
            id: id_str(v.get("match_type").and_then(|t| t.get("id"))),
            name: obj_str(v.get("match_type"), "name").to_string(),
        },
        streams: v
            .get("streams")
            .and_then(|s| s.as_array())
            .map(|arr| {
                arr.iter()
                    .map(|s| {
                        let has_token = stream_has_token(s);
                        EventStreamRef {
                            id: id_str(s.get("id")),
                            title: obj_str(Some(s), "title").to_string(),
                            stream_type: obj_str(Some(s), "stream_type").to_string(),
                            position: s.get("position").and_then(|x| x.as_i64()).unwrap_or(0),
                            has_token,
                            // Single-feed parse: the token, when present,
                            // came from this feed. The merge pass rewrites
                            // this to "mirror" where the token is the
                            // mirror's (see `merge_live_feeds`).
                            token_source: if has_token {
                                "primary".to_string()
                            } else {
                                "none".to_string()
                            },
                        }
                    })
                    .collect()
            })
            .unwrap_or_default(),
    }
}

/// True when a stream entry carries a non-empty token in either token
/// field. Only the presence is inspected — the token value itself is
/// never copied out of the feed JSON.
fn stream_has_token(s: &serde_json::Value) -> bool {
    s.get("stream_url")
        .and_then(|v| v.as_str())
        .map(|t| !t.trim().is_empty())
        .unwrap_or(false)
        || s.get("stream_url_n")
            .and_then(|v| v.as_str())
            .map(|t| !t.trim().is_empty())
            .unwrap_or(false)
}

fn map_events(feed: &serde_json::Value, key: &str) -> Vec<Event> {
    feed.get(key)
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().map(map_event).collect())
        .unwrap_or_default()
}

/// Parse the decrypted `live.json` value into the frontend contract.
/// Kept pure so tests can run it against a fixture without the network.
pub fn parse_live_events(feed: &serde_json::Value) -> LiveEventsResult {
    LiveEventsResult {
        status: feed
            .get("status")
            .and_then(|v| v.as_bool())
            .unwrap_or(false),
        server_time_utc: obj_str(Some(feed), "server_time_utc").to_string(),
        mirror_server_time_utc: String::new(),
        stale: false,
        live: map_events(feed, "live"),
        upcoming: map_events(feed, "upcoming"),
        ended: map_events(feed, "ended"),
    }
}

// ---------------------------------------------------------------------------
// Feed merging (primary + mirror)
// ---------------------------------------------------------------------------

/// Which feed a stream's token came from, keyed by event id then
/// stream id (nested so lookups borrow instead of allocating a
/// tuple key per stream). Built from both raw feeds before merging;
/// primary wins where both carry a token.
fn token_source_map(
    primary: &serde_json::Value,
    mirror: &serde_json::Value,
) -> std::collections::HashMap<String, std::collections::HashMap<String, &'static str>> {
    let mut map: std::collections::HashMap<
        String,
        std::collections::HashMap<String, &'static str>,
    > = std::collections::HashMap::new();
    for (feed, source) in [(primary, "primary"), (mirror, "mirror")] {
        for section in ["live", "upcoming", "ended"] {
            if let Some(events) = feed.get(section).and_then(|v| v.as_array()) {
                for ev in events {
                    if let Some(streams) = ev.get("streams").and_then(|v| v.as_array()) {
                        for stream in streams {
                            if stream_has_token(stream) {
                                map.entry(id_cow(ev.get("id")).into_owned())
                                    .or_default()
                                    .entry(id_cow(stream.get("id")).into_owned())
                                    .or_insert(source);
                            }
                        }
                    }
                }
            }
        }
    }
    map
}

/// Clone a JSON object without the named keys (the merge rebuilds
/// those keys, so cloning them first would be pure waste). A
/// non-object clones as-is, matching the old whole-value clone.
fn clone_without(value: &serde_json::Value, keys: &[&str]) -> serde_json::Value {
    match value.as_object() {
        Some(obj) => serde_json::Value::Object(
            obj.iter()
                .filter(|(k, _)| !keys.contains(&k.as_str()))
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
        ),
        None => value.clone(),
    }
}

/// Union two stream lists by stream id (first occurrence wins for
/// metadata), filling empty token fields from the mirror copy.
/// HashMap-indexed: the old linear `find` per mirror stream made
/// the merge O(streams^2) with an id allocation per comparison.
fn merge_stream_lists(
    primary: Option<&Vec<serde_json::Value>>,
    mirror: Option<&Vec<serde_json::Value>>,
) -> Vec<serde_json::Value> {
    let mut streams: Vec<serde_json::Value> = primary.cloned().unwrap_or_default();
    if let Some(mstreams) = mirror {
        let mut index: std::collections::HashMap<String, usize> =
            std::collections::HashMap::with_capacity(streams.len() + mstreams.len());
        for (i, stream) in streams.iter().enumerate() {
            index
                .entry(id_cow(stream.get("id")).into_owned())
                .or_insert(i);
        }
        for ms in mstreams {
            let ms_id = id_cow(ms.get("id"));
            match index.get(ms_id.as_ref()) {
                Some(&i) => {
                    let stream = &mut streams[i];
                    for key in ["stream_url", "stream_url_n"] {
                        let empty = stream
                            .get(key)
                            .and_then(|v| v.as_str())
                            .map(|t| t.trim().is_empty())
                            .unwrap_or(true);
                        if empty {
                            if let Some(tok) = ms.get(key) {
                                stream[key] = tok.clone();
                            }
                        }
                    }
                }
                None => {
                    index.insert(ms_id.into_owned(), streams.len());
                    streams.push(ms.clone());
                }
            }
        }
    }
    streams
}

/// Merge two raw `live.json` values: union by event id (primary wins
/// for metadata) and by stream id, with token fields filled from
/// whichever feed carries them. The merged raw feed is what
/// `resolve_stream` looks tokens up in, so the list and the resolver
/// can no longer disagree. Mirror-only events are appended to their
/// section. `server_time_utc` is the newer of the two feeds'.
/// HashMap-indexed throughout (first occurrence wins, exactly like
/// the linear finds this replaced).
fn merge_live_feed_json(
    primary: &serde_json::Value,
    mirror: &serde_json::Value,
) -> serde_json::Value {
    let mut out = clone_without(primary, &["live", "upcoming", "ended"]);
    if out.get("status").is_none() {
        if let Some(status) = mirror.get("status") {
            out["status"] = status.clone();
        }
    }
    if feed_server_time(mirror) > feed_server_time(primary) {
        if let Some(t) = mirror.get("server_time_utc") {
            out["server_time_utc"] = t.clone();
        }
    }
    for section in ["live", "upcoming", "ended"] {
        let primary_events = primary.get(section).and_then(|v| v.as_array());
        let mirror_events = mirror.get(section).and_then(|v| v.as_array());
        // Mirror events by id (first occurrence, non-empty ids only:
        // an empty id never matches, as before).
        let mut mirror_index: std::collections::HashMap<String, usize> =
            std::collections::HashMap::new();
        if let Some(events) = mirror_events {
            for (i, ev) in events.iter().enumerate() {
                let id = id_cow(ev.get("id"));
                if !id.is_empty() {
                    mirror_index.entry(id.into_owned()).or_insert(i);
                }
            }
        }
        let mut merged: Vec<serde_json::Value> =
            Vec::with_capacity(primary_events.map_or(0, |e| e.len()));
        let mut merged_ids: std::collections::HashSet<String> = std::collections::HashSet::new();
        if let Some(events) = primary_events {
            for ev in events {
                let event_id = id_cow(ev.get("id"));
                let mirror_ev = if event_id.is_empty() {
                    None
                } else {
                    merged_ids.insert(event_id.clone().into_owned());
                    mirror_index
                        .get(event_id.as_ref())
                        .and_then(|&i| mirror_events.and_then(|e| e.get(i)))
                };
                match mirror_ev {
                    Some(mirror_ev) => {
                        let mut merged_ev = clone_without(ev, &["streams"]);
                        merged_ev["streams"] = serde_json::Value::Array(merge_stream_lists(
                            ev.get("streams").and_then(|v| v.as_array()),
                            mirror_ev.get("streams").and_then(|v| v.as_array()),
                        ));
                        merged.push(merged_ev);
                    }
                    None => merged.push(ev.clone()),
                }
            }
        }
        // Mirror-only events (e.g. went live after the primary copy).
        if let Some(events) = mirror_events {
            for mev in events {
                let mid = id_cow(mev.get("id"));
                if !mid.is_empty() && merged_ids.insert(mid.into_owned()) {
                    merged.push(mev.clone());
                }
            }
        }
        out[section] = serde_json::Value::Array(merged);
    }
    out
}

/// Merge the primary + mirror live feeds into the frontend contract
/// plus the merged raw feed for the resolver. `mirror` is `None` when
/// the mirror could not be fetched at all — the result is then the
/// primary alone, with every token source honest about it.
pub fn merge_live_feeds(
    primary: &serde_json::Value,
    mirror: Option<&serde_json::Value>,
) -> (LiveEventsResult, serde_json::Value) {
    match mirror {
        Some(m) => {
            let merged_json = merge_live_feed_json(primary, m);
            let sources = token_source_map(primary, m);
            let mut result = parse_live_events(&merged_json);
            result.mirror_server_time_utc = obj_str(Some(m), "server_time_utc").to_string();
            // Rewrite token sources: parse_live_events labels every
            // merged token "primary"; the map knows which feed it
            // really came from.
            for events in [&mut result.live, &mut result.upcoming, &mut result.ended] {
                for ev in events.iter_mut() {
                    for s in ev.streams.iter_mut() {
                        if s.has_token {
                            s.token_source = sources
                                .get(ev.id.as_str())
                                .and_then(|by_stream| by_stream.get(s.id.as_str()))
                                .copied()
                                .unwrap_or("primary")
                                .to_string();
                        } else {
                            s.token_source = "none".to_string();
                        }
                    }
                }
            }
            (result, merged_json)
        }
        None => {
            let mut result = parse_live_events(primary);
            result.mirror_server_time_utc = String::new();
            (result, primary.clone())
        }
    }
}

/// Mirror-only live result (primary fetch failed, mirror worked):
/// merging against an empty primary keeps token sources honestly
/// labelled "mirror" and the mirror timestamp reported.
fn mirror_only_live(mirror: &serde_json::Value) -> (LiveEventsResult, serde_json::Value) {
    let empty = serde_json::json!({"status": true, "live": [], "upcoming": [], "ended": []});
    merge_live_feeds(&empty, Some(mirror))
}

/// Mirror-only channels result (same idea as `mirror_only_live`).
fn mirror_only_channels(mirror: &serde_json::Value) -> serde_json::Value {
    let empty = serde_json::json!({"status": true, "playlists": [], "categories": []});
    merge_channels_feeds(&empty, Some(mirror))
}

/// Load both repos' live feeds (newest copy per repo across CDN hosts,
/// 1-hour disk cache unless `force`) and merge them. The mirror is a
/// soft failure: when it cannot be fetched, the primary alone is
/// returned and the result says so via an empty
/// `mirror_server_time_utc`.
pub async fn load_merged_live_feeds(
    client: &reqwest::Client,
    cache_dir: &Path,
    force: bool,
) -> Result<(Arc<LiveEventsResult>, Arc<serde_json::Value>), String> {
    if !force {
        let cache = merged_live_mem_cache().lock().unwrap();
        if let Some((result, feed, expires_at)) = cache.get(cache_dir) {
            if now_secs() < *expires_at {
                return Ok((Arc::clone(result), Arc::clone(feed)));
            }
        }
    }
    // Primary and mirror load concurrently (each already races its
    // CDN hosts): a cold load costs the slower repo, not the sum.
    let (primary, mirror) = tokio::join!(
        load_repo_feed_freshest(
            client,
            cache_dir,
            LIVE_CACHE_FILE,
            FEED_PRIMARY_REPO,
            "/live.json",
            force,
        ),
        load_repo_feed_freshest(
            client,
            cache_dir,
            LIVE_MIRROR_CACHE_FILE,
            FEED_MIRROR_REPO,
            "/live.json",
            force,
        ),
    );
    let (result, feed, expiry) = match (primary, mirror) {
        (Ok((primary, primary_at)), Ok((mirror, mirror_at))) => {
            let (mut result, feed) = merge_live_feeds(&primary, Some(&mirror));
            result.stale = !cache_is_fresh(primary_at) || !cache_is_fresh(mirror_at);
            (result, feed, merged_expiry(primary_at, Some(mirror_at)))
        }
        (Ok((primary, primary_at)), Err(e)) => {
            eprintln!("[vertex] mirror live feed unavailable, primary only: {e}");
            let (mut result, feed) = merge_live_feeds(&primary, None);
            result.stale = !cache_is_fresh(primary_at);
            (result, feed, merged_expiry(primary_at, None))
        }
        // Mirror-as-fallback: a primary outage no longer blanks Home
        // when the mirror copy loaded fine.
        (Err(e), Ok((mirror, mirror_at))) => {
            eprintln!("[vertex] primary live feed unavailable, mirror only: {e}");
            let (mut result, feed) = mirror_only_live(&mirror);
            result.stale = !cache_is_fresh(mirror_at);
            (result, feed, merged_expiry(mirror_at, None))
        }
        (Err(primary_err), Err(mirror_err)) => {
            // Stale merged copy beats an error screen; after a
            // restart the encrypted last-good store is that copy.
            let stale = {
                let cache = merged_live_mem_cache().lock().unwrap();
                cache
                    .get(cache_dir)
                    .map(|(result, feed, _)| (Arc::clone(result), Arc::clone(feed)))
            }
            .or_else(|| {
                crate::last_good::load_vertex_live(cache_dir)
                    .map(|feed| (Arc::new(parse_live_events(&feed)), feed))
            });
            if let Some((result, feed)) = stale {
                eprintln!(
                    "[vertex] live feeds failed, serving stale merged cache: primary: {primary_err}; mirror: {mirror_err}"
                );
                // Only this stale path clones the result, to mark
                // it stale without mutating the shared cached copy.
                let mut result = (*result).clone();
                result.stale = true;
                return Ok((Arc::new(result), feed));
            }
            return Err(join_feed_errors(
                "live feed failed from primary and mirror repos",
                &[primary_err, mirror_err],
            ));
        }
    };
    let result_stale = result.stale;
    let mirror_time = result.mirror_server_time_utc.clone();
    // Never-delete union over the last-good store: events/servers
    // removed or shrunk upstream keep their loaded tokens behind
    // the fresh entries (see `last_good.rs`). List and resolver
    // both read this merged feed.
    let feed = crate::last_good::apply_vertex_live(cache_dir, &feed);
    let mut result = parse_live_events(&feed);
    result.stale = result_stale;
    result.mirror_server_time_utc = mirror_time;
    let result = Arc::new(result);
    merged_live_mem_cache().lock().unwrap().insert(
        cache_dir.to_path_buf(),
        (Arc::clone(&result), Arc::clone(&feed), expiry),
    );
    Ok((result, feed))
}

/// Merge two raw `channels.json` values the same way as live feeds:
/// union channels by id within each category (primary wins for
/// metadata), union streams by id with token fields filled from the
/// mirror, and annotate every stream with `has_token` /
/// `token_source` so the picker can show availability. Mirror-only
/// channels are appended to their category (by name); a mirror-only
/// category is appended whole. HashMap-indexed throughout (first
/// occurrence wins, exactly like the linear finds this replaced).
pub fn merge_channels_feeds(
    primary: &serde_json::Value,
    mirror: Option<&serde_json::Value>,
) -> serde_json::Value {
    let sources = match mirror {
        Some(m) => channel_token_source_map(primary, m),
        None => std::collections::HashMap::new(),
    };
    // With a mirror the categories are rebuilt below, so they are
    // not cloned into `out` first; without one `out` is the primary
    // itself, annotated in place.
    let mut out = if mirror.is_some() {
        clone_without(primary, &["categories"])
    } else {
        primary.clone()
    };
    if let Some(m) = mirror {
        // Mirror-only result: keep the mirror's playlists/status/time
        // when the (empty) primary side carries none.
        let playlists_empty = out
            .get("playlists")
            .and_then(|v| v.as_array())
            .map(|a| a.is_empty())
            .unwrap_or(true);
        if playlists_empty {
            if let Some(playlists) = m.get("playlists") {
                out["playlists"] = playlists.clone();
            }
        }
        if out.get("status").is_none() {
            if let Some(status) = m.get("status") {
                out["status"] = status.clone();
            }
        }
        if feed_server_time(m) > feed_server_time(&out) {
            if let Some(t) = m.get("server_time_utc") {
                out["server_time_utc"] = t.clone();
            }
        }
    }
    let Some(m) = mirror else {
        annotate_channel_tokens(&mut out, &sources);
        return out;
    };
    let primary_cats = primary.get("categories").and_then(|v| v.as_array());
    let mirror_cats = m.get("categories").and_then(|v| v.as_array());
    // Mirror categories by name (first occurrence, non-empty names
    // only: an empty name never matches, as before).
    let mut mirror_cat_index: std::collections::HashMap<&str, usize> =
        std::collections::HashMap::new();
    if let Some(cats) = mirror_cats {
        for (i, cat) in cats.iter().enumerate() {
            let name = obj_str(Some(cat), "name");
            if !name.is_empty() {
                mirror_cat_index.entry(name).or_insert(i);
            }
        }
    }
    let mut merged_cats: Vec<serde_json::Value> =
        Vec::with_capacity(primary_cats.map_or(0, |c| c.len()));
    let mut merged_cat_names: std::collections::HashSet<String> = std::collections::HashSet::new();
    if let Some(cats) = primary_cats {
        for cat in cats {
            let cat_name = obj_str(Some(cat), "name");
            if !cat_name.is_empty() {
                merged_cat_names.insert(cat_name.to_string());
            }
            let mirror_cat = if cat_name.is_empty() {
                None
            } else {
                mirror_cat_index
                    .get(cat_name)
                    .and_then(|&i| mirror_cats.and_then(|c| c.get(i)))
            };
            match mirror_cat {
                Some(mcat) => {
                    let mut channels: Vec<serde_json::Value> = cat
                        .get("channels")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    // Merged channels by id (first occurrence,
                    // non-empty ids only), kept current as mirror
                    // channels merge in or append.
                    let mut channel_index: std::collections::HashMap<String, usize> =
                        std::collections::HashMap::new();
                    for (i, ch) in channels.iter().enumerate() {
                        let id = id_cow(ch.get("id"));
                        if !id.is_empty() {
                            channel_index.entry(id.into_owned()).or_insert(i);
                        }
                    }
                    if let Some(mchannels) = mcat.get("channels").and_then(|v| v.as_array()) {
                        for mch in mchannels {
                            let mch_id = id_cow(mch.get("id"));
                            let existing = if mch_id.is_empty() {
                                None
                            } else {
                                channel_index.get(mch_id.as_ref()).copied()
                            };
                            match existing {
                                Some(i) => {
                                    let merged_streams = merge_stream_lists(
                                        channels[i].get("streams").and_then(|v| v.as_array()),
                                        mch.get("streams").and_then(|v| v.as_array()),
                                    );
                                    channels[i]["streams"] =
                                        serde_json::Value::Array(merged_streams);
                                }
                                None => {
                                    if !mch_id.is_empty() {
                                        channel_index.insert(mch_id.into_owned(), channels.len());
                                    }
                                    channels.push(mch.clone());
                                }
                            }
                        }
                    }
                    let mut merged_cat = clone_without(cat, &["channels"]);
                    merged_cat["channels"] = serde_json::Value::Array(channels);
                    merged_cats.push(merged_cat);
                }
                None => merged_cats.push(cat.clone()),
            }
        }
    }
    // Mirror-only categories.
    if let Some(cats) = mirror_cats {
        for mcat in cats {
            let mname = obj_str(Some(mcat), "name");
            if !mname.is_empty() && merged_cat_names.insert(mname.to_string()) {
                merged_cats.push(mcat.clone());
            }
        }
    }
    out["categories"] = serde_json::Value::Array(merged_cats);
    annotate_channel_tokens(&mut out, &sources);
    out
}

/// Which feed a channel stream's token came from, keyed by channel
/// id then stream id. Same construction as `token_source_map` for
/// live events.
fn channel_token_source_map(
    primary: &serde_json::Value,
    mirror: &serde_json::Value,
) -> std::collections::HashMap<String, std::collections::HashMap<String, &'static str>> {
    let mut map: std::collections::HashMap<
        String,
        std::collections::HashMap<String, &'static str>,
    > = std::collections::HashMap::new();
    for (feed, source) in [(primary, "primary"), (mirror, "mirror")] {
        if let Some(cats) = feed.get("categories").and_then(|v| v.as_array()) {
            for cat in cats {
                if let Some(channels) = cat.get("channels").and_then(|v| v.as_array()) {
                    for ch in channels {
                        if let Some(streams) = ch.get("streams").and_then(|v| v.as_array()) {
                            for stream in streams {
                                if stream_has_token(stream) {
                                    map.entry(id_cow(ch.get("id")).into_owned())
                                        .or_default()
                                        .entry(id_cow(stream.get("id")).into_owned())
                                        .or_insert(source);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    map
}

/// Add `has_token` / `token_source` to every channel stream in a
/// (merged) channels feed, in place, using the provenance map built
/// from both feeds. A stream with a token but no map entry
/// (primary-only path) is labelled `"primary"`.
fn annotate_channel_tokens(
    feed: &mut serde_json::Value,
    sources: &std::collections::HashMap<String, std::collections::HashMap<String, &'static str>>,
) {
    if let Some(cats) = feed.get_mut("categories").and_then(|v| v.as_array_mut()) {
        for cat in cats.iter_mut() {
            if let Some(channels) = cat.get_mut("channels").and_then(|v| v.as_array_mut()) {
                for ch in channels.iter_mut() {
                    let ch_id = id_cow(ch.get("id")).into_owned();
                    if let Some(streams) = ch.get_mut("streams").and_then(|v| v.as_array_mut()) {
                        for stream in streams.iter_mut() {
                            let has = stream_has_token(stream);
                            let source = if has {
                                sources
                                    .get(ch_id.as_str())
                                    .and_then(|by_stream| {
                                        by_stream.get(id_cow(stream.get("id")).as_ref())
                                    })
                                    .copied()
                                    .unwrap_or("primary")
                            } else {
                                "none"
                            };
                            stream["has_token"] = serde_json::Value::Bool(has);
                            stream["token_source"] = serde_json::Value::String(source.to_string());
                        }
                    }
                }
            }
        }
    }
}

/// Load both repos' channels feeds and merge them (mirror soft-fails
/// to primary-only, as with live feeds). Primary and mirror load
/// concurrently; the merged result is kept in memory for the cache
/// TTL so resolves do not re-read/re-parse/re-merge per call.
pub async fn load_merged_channels_feed(
    client: &reqwest::Client,
    cache_dir: &Path,
    force: bool,
) -> Result<(Arc<serde_json::Value>, bool), String> {
    if !force {
        let cache = merged_channels_mem_cache().lock().unwrap();
        if let Some((feed, expires_at)) = cache.get(cache_dir) {
            if now_secs() < *expires_at {
                return Ok((Arc::clone(feed), false));
            }
        }
    }
    let (primary, mirror) = tokio::join!(
        load_repo_feed_freshest(
            client,
            cache_dir,
            CHANNELS_CACHE_FILE,
            FEED_PRIMARY_REPO,
            "/channels.json",
            force,
        ),
        load_repo_feed_freshest(
            client,
            cache_dir,
            CHANNELS_MIRROR_CACHE_FILE,
            FEED_MIRROR_REPO,
            "/channels.json",
            force,
        ),
    );
    let (feed, expiry, stale) = match (primary, mirror) {
        (Ok((primary, primary_at)), Ok((mirror, mirror_at))) => (
            merge_channels_feeds(&primary, Some(&mirror)),
            merged_expiry(primary_at, Some(mirror_at)),
            !cache_is_fresh(primary_at) || !cache_is_fresh(mirror_at),
        ),
        (Ok((primary, primary_at)), Err(e)) => {
            eprintln!("[vertex] mirror channels feed unavailable, primary only: {e}");
            (
                merge_channels_feeds(&primary, None),
                merged_expiry(primary_at, None),
                !cache_is_fresh(primary_at),
            )
        }
        (Err(e), Ok((mirror, mirror_at))) => {
            eprintln!("[vertex] primary channels feed unavailable, mirror only: {e}");
            (
                mirror_only_channels(&mirror),
                merged_expiry(mirror_at, None),
                !cache_is_fresh(mirror_at),
            )
        }
        (Err(primary_err), Err(mirror_err)) => {
            let stale = {
                let cache = merged_channels_mem_cache().lock().unwrap();
                cache.get(cache_dir).map(|(feed, _)| Arc::clone(feed))
            }
            .or_else(|| crate::last_good::load_vertex_channels(cache_dir));
            if let Some(stale) = stale {
                eprintln!(
                    "[vertex] channels feeds failed, serving stale merged cache: primary: {primary_err}; mirror: {mirror_err}"
                );
                return Ok((stale, true));
            }
            return Err(join_feed_errors(
                "channels feed failed from primary and mirror repos",
                &[primary_err, mirror_err],
            ));
        }
    };
    // Never-delete union over the last-good store: removed
    // channels/playlists keep their loaded tokens behind the
    // fresh entries (see `last_good.rs`), then token availability
    // is re-annotated over the unioned feed.
    let mut feed = (*crate::last_good::apply_vertex_channels(cache_dir, &feed)).clone();
    annotate_channel_tokens(&mut feed, &std::collections::HashMap::new());
    let feed = Arc::new(feed);
    merged_channels_mem_cache()
        .lock()
        .unwrap()
        .insert(cache_dir.to_path_buf(), (Arc::clone(&feed), expiry));
    Ok((feed, stale))
}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

/// Live events, merged from the primary + mirror repos (see
/// `load_merged_live_feeds`): the picker and the resolver see the
/// same merged feed, and every stream carries `has_token` /
/// `token_source`. `force` bypasses the 1-hour disk cache — the
/// frontend passes it when entering the Live tab so newly live
/// matches and newly added servers appear without waiting out the
/// cache.
#[tauri::command]
pub async fn get_live_events(
    state: State<'_, crate::AppState>,
    force: bool,
    source: Option<String>,
) -> Result<LiveEventsResult, String> {
    if crate::durbar::source_is_durbar(source.as_deref())? {
        return crate::durbar::live_events(&state.api.client(), &state.cache_dir, force).await;
    }
    let (result, _merged) =
        load_merged_live_feeds(&state.api.client(), &state.cache_dir, force).await?;
    // The one owned copy the Tauri boundary serializes; cache hits
    // no longer clone the result under the cache lock.
    Ok((*result).clone())
}

/// Decrypted `channels.json`, merged primary + mirror (see
/// `load_merged_channels_feed`) and normalized to the frontend
/// contract `{status, server_time_utc, data: {playlists,
/// categories}}`. Every channel stream carries `has_token` /
/// `token_source` so the picker can show availability (channel
/// streams still carry no `stream_type` — the resolver defaults
/// those to `hls`).
///
/// NOTE: the real feed carries `playlists` / `categories` at the top
/// level (no `data` wrapper); the shape is normalized here so the
/// frontend can rely on `data.playlists` / `data.categories`. A
/// `data`-wrapped feed is accepted as well.
#[tauri::command]
pub async fn get_channels(
    state: State<'_, crate::AppState>,
    source: Option<String>,
    force: Option<bool>,
) -> Result<serde_json::Value, String> {
    if crate::durbar::source_is_durbar(source.as_deref())? {
        return crate::durbar::channels(
            &state.api.client(),
            &state.cache_dir,
            force.unwrap_or(false),
        )
        .await;
    }
    let (feed, stale) =
        load_merged_channels_feed(&state.api.client(), &state.cache_dir, false).await?;
    let source = feed.get("data").unwrap_or(&feed);
    let playlists = source
        .get("playlists")
        .cloned()
        .unwrap_or(serde_json::Value::Array(Vec::new()));
    let categories = source
        .get("categories")
        .cloned()
        .unwrap_or(serde_json::Value::Array(Vec::new()));
    Ok(serde_json::json!({
        "status": feed.get("status").and_then(|v| v.as_bool()).unwrap_or(false),
        "server_time_utc": feed.get("server_time_utc").and_then(|v| v.as_str()).unwrap_or(""),
        "stale": stale,
        "data": {"playlists": playlists, "categories": categories},
    }))
}

/// Decrypted `highlights.json` as a JSON value.
#[tauri::command]
pub async fn get_highlights(
    state: State<'_, crate::AppState>,
) -> Result<serde_json::Value, String> {
    let feed = load_highlights_feed(&state.api.client(), &state.cache_dir, false).await?;
    Ok((*feed).clone())
}

/// Decrypted `001_config.json` as a JSON value, plus the dynamic-key
/// state the UI shows instead of failing silently:
/// `dynamic_keys_required` (the server config's `use_v2_keys`) and
/// `dynamic_keys_available` (whether the k.php path can run at all —
/// false while the wall v2 static key is unrecovered; see
/// `resolve::dynamic_keys_status`). Recovering the key is a separate
/// RE task; this only surfaces the state.
#[tauri::command]
pub async fn get_config(state: State<'_, crate::AppState>) -> Result<serde_json::Value, String> {
    let feed = load_config_feed(&state.api.client(), &state.cache_dir, false).await?;
    // Parse the runtime config from the copy already loaded
    // instead of loading the config feed a second time.
    let cfg = parse_runtime_config(&feed);
    let mut feed = (*feed).clone();
    let (required, available) = crate::resolve::dynamic_keys_status(&cfg);
    if let Some(obj) = feed.as_object_mut() {
        obj.insert(
            "dynamic_keys_required".to_string(),
            serde_json::Value::Bool(required),
        );
        obj.insert(
            "dynamic_keys_available".to_string(),
            serde_json::Value::Bool(available),
        );
    }
    Ok(feed)
}

/// Scores for one sport (`football` | `cricket` | `other`).
///
/// Choice (verified live 2026-12-02): football tries the VPS
/// `/api/scores_realtime.php` first (live data, same feed encryption)
/// with the CDN `scores.json` as fallback; cricket/other read their
/// sport-specific CDN files directly (`scores_cricket.json`,
/// `scores_other.json`).
#[tauri::command]
pub async fn get_scores(
    state: State<'_, crate::AppState>,
    sport: String,
) -> Result<serde_json::Value, String> {
    let sport = sport.trim().to_ascii_lowercase();
    match sport.as_str() {
        "football" => {
            let cfg = load_runtime_config(&state.api.client(), &state.cache_dir).await;
            let vps_url = format!(
                "{}/api/scores_realtime.php",
                cfg.api_base_url.trim_end_matches('/')
            );
            let vps = state
                .api
                .client()
                .get(&vps_url)
                .send()
                .await
                .map_err(|e| format!("scores VPS request failed: {}", classify_reqwest_error(&e)))
                .and_then(|resp| {
                    if resp.status().is_success() {
                        Ok(resp)
                    } else {
                        Err(format!("scores VPS HTTP {}", resp.status()))
                    }
                });
            match vps {
                Ok(resp) => match resp.text().await {
                    Ok(body) => match decrypt_feed(&body) {
                        Ok(json) if feed_has_content(&json) => {
                            let json = Arc::new(json);
                            write_cache_background(
                                state.cache_dir.clone(),
                                SCORES_CACHE_FILE.to_string(),
                                Arc::clone(&json),
                            );
                            feed_mem_put(
                                &state.cache_dir,
                                SCORES_CACHE_FILE,
                                Arc::clone(&json),
                                now_secs(),
                            );
                            return Ok((*json).clone());
                        }
                        Ok(_) => {
                            // Emptied scores: keep the last-good
                            // copy and fall through to the CDN path.
                            eprintln!("[vertex] scores VPS came back empty, CDN fallback")
                        }
                        Err(e) => eprintln!("[vertex] scores VPS decrypt failed: {e}"),
                    },
                    Err(e) => eprintln!("[vertex] scores VPS read failed: {e}"),
                },
                Err(e) => eprintln!("[vertex] scores VPS failed, CDN fallback: {e}"),
            }
            load_feed(
                &state.api.client(),
                &state.cache_dir,
                SCORES_CACHE_FILE,
                "/scores.json",
                false,
            )
            .await
            .map(|feed| (*feed).clone())
        }
        "cricket" => load_feed(
            &state.api.client(),
            &state.cache_dir,
            "scores_cricket_cache.json",
            "/scores_cricket.json",
            false,
        )
        .await
        .map(|feed| (*feed).clone()),
        "other" => load_feed(
            &state.api.client(),
            &state.cache_dir,
            "scores_other_cache.json",
            "/scores_other.json",
            false,
        )
        .await
        .map(|feed| (*feed).clone()),
        _ => Err(format!(
            "unknown sport for scores: {sport} (expected football, cricket or other)"
        )),
    }
}

/// Refetch every feed bypassing the caches. Live + channels go
/// through the merged loaders (both repos, newest copy per repo), so
/// the refresh also refreshes the token source; the rest use the
/// single-repo fetch as before. All five loads run concurrently —
/// they write distinct cache files — and the force loads replace
/// the in-memory cache entries, so this is also the mem-cache
/// invalidation path. Result lists keep the fixed label order
/// regardless of completion order.
#[tauri::command]
pub async fn refresh_feeds(
    state: State<'_, crate::AppState>,
    source: Option<String>,
) -> Result<serde_json::Value, String> {
    if crate::durbar::source_is_durbar(source.as_deref())? {
        return crate::durbar::refresh(&state.api.client(), &state.cache_dir).await;
    }
    let client = state.api.client();
    let cache_dir = &state.cache_dir;
    // One single-repo feed, force-fetched and cached (disk +
    // memory). `Ok(true)` = the refetch failed or came back empty
    // and the last-good copy is being served instead (reported in
    // the additive `stale` list, not as an error — the list the
    // user sees still works). Only a failure with nothing saved
    // is an error.
    async fn refresh_one(
        client: &reqwest::Client,
        cache_dir: &Path,
        path: &str,
        file: &str,
    ) -> Result<bool, String> {
        let fetched = fetch_feed(client, path).await;
        let fresh = matches!(&fetched, Ok(json) if feed_has_content(json));
        let (_, fetched_at) = accept_or_stale(cache_dir, file, fetched)?;
        Ok(!fresh || !cache_is_fresh(fetched_at))
    }
    let (live, channels, config, highlights, scores) = tokio::join!(
        load_merged_live_feeds(&client, cache_dir, true),
        load_merged_channels_feed(&client, cache_dir, true),
        refresh_one(&client, cache_dir, "/001_config.json", CONFIG_CACHE_FILE),
        refresh_one(
            &client,
            cache_dir,
            "/highlights.json",
            HIGHLIGHTS_CACHE_FILE
        ),
        refresh_one(&client, cache_dir, "/scores.json", SCORES_CACHE_FILE),
    );
    let mut refreshed: Vec<&str> = Vec::new();
    let mut stale: Vec<&str> = Vec::new();
    let mut errors: Vec<String> = Vec::new();
    for (label, result) in [
        ("live", live.map(|(result, _)| result.stale)),
        ("channels", channels.map(|(_, stale)| stale)),
        ("config", config),
        ("highlights", highlights),
        ("scores", scores),
    ] {
        match result {
            Ok(false) => refreshed.push(label),
            Ok(true) => stale.push(label),
            Err(e) => errors.push(format!("{label}: {e}")),
        }
    }
    if refreshed.is_empty() && stale.is_empty() {
        return Err(format!("refresh_feeds failed: {}", errors.join("; ")));
    }
    Ok(serde_json::json!({
        "ok": true,
        "refreshed": refreshed,
        "stale": stale,
        "errors": errors,
    }))
}

/// App version.
#[tauri::command]
pub fn app_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixed fixture: `{"status":true,"n":3}` encrypted with the
    /// documented construction (key = SHA-256 of the feed key, IV =
    /// bytes 0..16, AES-256-CBC/PKCS7), base64 of IV + ciphertext.
    const FEED_BLOB: &str = "AAECAwQFBgcICQoLDA0OD9UnAcGCxTRQZ2ekBLaMn56AAmbmv772Rt9b1HQSwy5I";

    #[test]
    fn feed_decrypt_roundtrip_on_real_blob_shape() {
        let value = decrypt_feed(FEED_BLOB).expect("fixture decrypts");
        assert_eq!(value.get("status").and_then(|v| v.as_bool()), Some(true));
        assert_eq!(value.get("n").and_then(|v| v.as_i64()), Some(3));
        // The {"data": ...} envelope form decrypts identically.
        let envelope = format!("{{\"data\": \"{FEED_BLOB}\"}}");
        assert_eq!(decrypt_feed(&envelope).expect("envelope decrypts"), value);
        // Raw base64 with surrounding whitespace is fine too.
        assert_eq!(
            decrypt_feed(&format!("  {FEED_BLOB}\n")).expect("trimmed decrypts"),
            value
        );
    }

    #[test]
    fn feed_decrypt_rejects_garbage_with_a_named_step() {
        assert!(decrypt_feed("!!!not-base64!!!").is_err());
        assert!(decrypt_feed("AAEC").is_err()); // too short: no IV + ciphertext
                                                // Valid base64 + valid length, wrong key material: AES/PKCS7 fails.
        let wrong = B64.encode([0u8; 48]);
        assert!(decrypt_feed(&wrong).is_err());
    }

    /// Encrypt a JSON payload with the documented feed construction
    /// (IV = bytes 0..16, AES-256-CBC/PKCS7, base64 of IV +
    /// ciphertext) under `key`. Test-only inverse of `decrypt_feed`.
    fn encrypt_feed_fixture(payload: &str, key: &[u8]) -> String {
        use cbc::cipher::{BlockEncryptMut, KeyIvInit};
        let iv: [u8; 16] = [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15];
        let aes_key = Sha256::digest(key);
        let encryptor =
            cbc::Encryptor::<Aes256>::new(aes_key.as_slice().into(), iv.as_slice().into());
        let ciphertext = encryptor.encrypt_padded_vec_mut::<Pkcs7>(payload.as_bytes());
        let mut raw = iv.to_vec();
        raw.extend_from_slice(&ciphertext);
        B64.encode(raw)
    }

    #[test]
    fn feed_decrypt_tries_new_key_then_legacy_key() {
        let payload = r#"{"status":true,"n":7}"#;
        // The same payload encrypted under each feed key decrypts
        // through the one public path (new key first, legacy
        // fallback) — so a server-side rotation to the new key
        // keeps working, and today's legacy-encrypted feeds keep
        // working too.
        for key in [FEED_KEY_V2, FEED_KEY] {
            let blob = encrypt_feed_fixture(payload, key);
            let value = decrypt_feed(&blob).expect("decrypts under either feed key");
            assert_eq!(value.get("status").and_then(|v| v.as_bool()), Some(true));
            assert_eq!(value.get("n").and_then(|v| v.as_i64()), Some(7));
            // The {"data": ...} envelope form works under both keys.
            let envelope = format!("{{\"data\": \"{blob}\"}}");
            assert_eq!(decrypt_feed(&envelope).expect("envelope decrypts"), value);
        }
        // A blob under an unrelated key still fails on both
        // candidates.
        let bad = encrypt_feed_fixture(payload, b"unrelated-key-material");
        assert!(decrypt_feed(&bad).is_err());
    }

    #[test]
    fn parse_runtime_config_reads_nested_config() {
        let feed = serde_json::json!({
            "status": true,
            "server_time_utc": "2026-12-02 12:00:00",
            "app_key": "001",
            "config": {
                "api_base_url": "https://example.invalid/api/",
                "api_backup_url": "https://backup.invalid/",
                "tv_link_url": "https://one.invalid/,https://two.invalid/",
                "use_v2_keys": true,
                "enc_dynamic_part": "single",
                "enc_dynamic_parts": "a, b,,c ",
                "secure_live_base": "https://worker.invalid",
                "primary_origin": "https://edge.invalid"
            }
        });
        let cfg = parse_runtime_config(&feed);
        assert_eq!(cfg.api_base_url, "https://example.invalid/api/");
        assert_eq!(cfg.api_backup_url, "https://backup.invalid/");
        assert!(cfg.use_v2_keys);
        assert_eq!(cfg.enc_dynamic_part, "single");
        assert_eq!(cfg.enc_dynamic_parts, vec!["a", "b", "c"]);
        assert_eq!(cfg.dynamic_parts(), vec!["a", "b", "c", "single"]);
        assert_eq!(
            cfg.tv_link_hosts(),
            vec!["https://one.invalid/", "https://two.invalid/"]
        );
        assert_eq!(cfg.edge_host(), "https://edge.invalid");
        assert_eq!(cfg.vps_host(), "https://example.invalid/api");
        assert_eq!(cfg.secure_live_base, "https://worker.invalid");
    }

    #[test]
    fn parse_runtime_config_defaults_when_config_missing() {
        let cfg = parse_runtime_config(&serde_json::json!({"status": true}));
        assert_eq!(cfg.api_base_url, FALLBACK_API_BASE);
        assert_eq!(cfg.api_backup_url, FALLBACK_API_BACKUP);
        assert!(!cfg.use_v2_keys);
        assert!(cfg.tv_link_hosts().is_empty());
        assert_eq!(cfg.edge_host(), FALLBACK_API_BASE.trim_end_matches('/'));
    }

    #[test]
    fn parse_live_events_maps_contract_shape_without_tokens() {
        let feed = serde_json::json!({
            "status": true,
            "server_time_utc": "2026-12-02 12:34:51",
            "live": [{
                "id": 123,
                "status": "live",
                "start_time_utc": "2026-12-02 12:00:00",
                "start_timestamp": 1764595200,
                "tournament": {"id": 7, "name": "LaLiga", "logo": "https://example.invalid/l.png"},
                "sport": {"id": 1, "name": "Football"},
                "team1": {"id": 10, "name": "Real Madrid", "logo": ""},
                "team2": {"id": 11, "name": "Barcelona", "logo": ""},
                "match_type": {"id": 2, "name": "League"},
                "streams": [
                    {"id": 5, "title": "HD", "stream_type": "hls", "position": 1, "stream_url": "SECRET-TOKEN"},
                    {"id": 6, "title": "FHD", "stream_type": "dash", "position": 2, "stream_url_n": "OTHER-TOKEN"}
                ]
            }],
            "upcoming": [],
            "ended": []
        });
        let out = parse_live_events(&feed);
        assert!(out.status);
        assert_eq!(out.server_time_utc, "2026-12-02 12:34:51");
        assert_eq!(out.live.len(), 1);
        let ev = &out.live[0];
        assert_eq!(ev.id, "123");
        assert_eq!(ev.tournament.name, "LaLiga");
        assert_eq!(ev.team1.name, "Real Madrid");
        assert_eq!(ev.streams.len(), 2);
        assert_eq!(ev.streams[0].title, "HD");
        // Tokens never appear in the mapped output.
        let serialized = serde_json::to_string(&out).unwrap();
        assert!(!serialized.contains("SECRET-TOKEN"));
        assert!(!serialized.contains("OTHER-TOKEN"));
        // Single-feed parse: the token in this feed is labelled
        // "primary"; a tokenless stream is "none".
        assert!(ev.streams[0].has_token);
        assert_eq!(ev.streams[0].token_source, "primary");
        assert!(ev.streams[1].has_token);
        assert_eq!(ev.streams[1].token_source, "primary");
    }

    #[test]
    fn merge_live_feeds_unions_streams_and_labels_token_source() {
        let primary = serde_json::json!({
            "status": true, "server_time_utc": "2026-12-02 17:54:21",
            "live": [{
                "id": 1, "status": "live", "start_time_utc": "2026-12-02 17:00:00",
                "start_timestamp": 1764694800,
                "tournament": {"id": 7, "name": "LaLiga", "logo": ""},
                "sport": {"id": 1, "name": "Football"},
                "team1": {"id": 10, "name": "Real Madrid", "logo": ""},
                "team2": {"id": 11, "name": "Barcelona", "logo": ""},
                "match_type": {"id": 2, "name": "League"},
                "streams": [
                    {"id": 5, "title": "SERVER 1", "stream_type": "hls", "position": 1, "stream_url": "", "stream_url_n": ""},
                    {"id": 6, "title": "FHD", "stream_type": "dash", "position": 2, "stream_url": "TOKEN-P", "stream_url_n": ""}
                ]
            }],
            "upcoming": [], "ended": []
        });
        let mirror = serde_json::json!({
            "status": true, "server_time_utc": "2026-12-02 18:11:09",
            "live": [{
                "id": 1, "status": "live", "start_time_utc": "2026-12-02 17:00:00",
                "start_timestamp": 1764694800,
                "tournament": {"id": 7, "name": "LaLiga", "logo": ""},
                "sport": {"id": 1, "name": "Football"},
                "team1": {"id": 10, "name": "Real Madrid", "logo": ""},
                "team2": {"id": 11, "name": "Barcelona", "logo": ""},
                "match_type": {"id": 2, "name": "League"},
                "streams": [
                    {"id": 5, "title": "SERVER 1", "stream_type": "hls", "position": 1, "stream_url": "TOKEN-M", "stream_url_n": ""},
                    {"id": 7, "title": "SD SERVER", "stream_type": "hls", "position": 3, "stream_url": "TOKEN-M2", "stream_url_n": ""}
                ]
            },
            {
                "id": 2, "status": "live", "start_time_utc": "2026-12-02 18:00:00",
                "start_timestamp": 1764698400,
                "tournament": {"id": 8, "name": "EPL", "logo": ""},
                "sport": {"id": 1, "name": "Football"},
                "team1": {"id": 20, "name": "Arsenal", "logo": ""},
                "team2": {"id": 21, "name": "Chelsea", "logo": ""},
                "match_type": {"id": 2, "name": "League"},
                "streams": [
                    {"id": 9, "title": "SKY", "stream_type": "hls", "position": 1, "stream_url": "TOKEN-M3", "stream_url_n": ""}
                ]
            }],
            "upcoming": [], "ended": []
        });
        let (result, merged) = merge_live_feeds(&primary, Some(&mirror));
        // Newest server time wins; mirror time is reported.
        assert_eq!(result.server_time_utc, "2026-12-02 18:11:09");
        assert_eq!(result.mirror_server_time_utc, "2026-12-02 18:11:09");
        // Union: 2 primary streams + 1 mirror-only stream, plus the
        // mirror-only event.
        assert_eq!(result.live.len(), 2);
        let ev = &result.live[0];
        assert_eq!(ev.streams.len(), 3);
        assert_eq!(ev.streams[0].id, "5");
        assert!(ev.streams[0].has_token);
        assert_eq!(ev.streams[0].token_source, "mirror");
        assert_eq!(ev.streams[1].id, "6");
        assert!(ev.streams[1].has_token);
        assert_eq!(ev.streams[1].token_source, "primary");
        assert_eq!(ev.streams[2].id, "7");
        assert!(ev.streams[2].has_token);
        assert_eq!(ev.streams[2].token_source, "mirror");
        assert_eq!(result.live[1].id, "2");
        // The merged raw feed carries the tokens the resolver needs,
        // and no token value leaks into the typed result.
        let merged_live = merged.get("live").and_then(|v| v.as_array()).unwrap();
        let s0 = merged_live[0]
            .get("streams")
            .and_then(|v| v.as_array())
            .unwrap();
        assert_eq!(
            s0[0].get("stream_url").and_then(|v| v.as_str()),
            Some("TOKEN-M")
        );
        let serialized = serde_json::to_string(&result).unwrap();
        assert!(!serialized.contains("TOKEN-M"));
        assert!(!serialized.contains("TOKEN-P"));
    }

    #[test]
    fn merge_live_feeds_primary_only_when_mirror_missing() {
        let primary = serde_json::json!({
            "status": true, "server_time_utc": "2026-12-02 17:54:21",
            "live": [{
                "id": 1, "status": "live", "start_time_utc": "2026-12-02 17:00:00",
                "start_timestamp": 1764694800,
                "tournament": {"id": 7, "name": "LaLiga", "logo": ""},
                "sport": {"id": 1, "name": "Football"},
                "team1": {"id": 10, "name": "A", "logo": ""},
                "team2": {"id": 11, "name": "B", "logo": ""},
                "match_type": {"id": 2, "name": "League"},
                "streams": [
                    {"id": 5, "title": "SERVER 1", "stream_type": "hls", "position": 1, "stream_url": "", "stream_url_n": ""}
                ]
            }],
            "upcoming": [], "ended": []
        });
        let (result, _merged) = merge_live_feeds(&primary, None);
        assert_eq!(result.mirror_server_time_utc, "");
        assert_eq!(result.live.len(), 1);
        assert!(!result.live[0].streams[0].has_token);
        assert_eq!(result.live[0].streams[0].token_source, "none");
    }

    #[test]
    fn merge_indexed_paths_keep_duplicate_and_empty_id_rules() {
        // Duplicate mirror event: first copy merges, second is not
        // appended again. Empty-id events never match and mirror
        // empty-id events are not appended.
        let primary = serde_json::json!({
            "status": true,
            "live": [
                {"id": 1, "streams": [{"id": 5, "stream_url": ""}]},
                {"id": "", "streams": []}
            ],
            "upcoming": [], "ended": []
        });
        let mirror = serde_json::json!({
            "status": true,
            "live": [
                {"id": 1, "streams": [{"id": 5, "stream_url": "TOKEN-M"}]},
                {"id": 1, "streams": [{"id": 6, "stream_url": "TOKEN-DUP"}]},
                {"id": 2, "streams": []},
                {"id": 2, "streams": []},
                {"id": "", "streams": []}
            ],
            "upcoming": [], "ended": []
        });
        let merged = merge_live_feed_json(&primary, &mirror);
        let live = merged["live"].as_array().unwrap();
        assert_eq!(live.len(), 3); // primary 1 + primary "" + mirror-only 2
        assert_eq!(live[0]["streams"][0]["stream_url"], "TOKEN-M");
        assert_eq!(live[0]["streams"].as_array().unwrap().len(), 1);

        // Duplicate mirror channel merges into the first appended
        // copy; empty-id mirror channels always append.
        let primary = serde_json::json!({
            "status": true, "playlists": [],
            "categories": [{"name": "S", "channels": [{"id": 1, "streams": []}]}]
        });
        let mirror = serde_json::json!({
            "status": true, "playlists": [],
            "categories": [{"name": "S", "channels": [
                {"id": 2, "streams": [{"id": 9, "stream_url": ""}]},
                {"id": 2, "streams": [{"id": 9, "stream_url": "TOKEN-M"}]},
                {"id": "", "streams": []},
                {"id": "", "streams": []}
            ]}]
        });
        let merged = merge_channels_feeds(&primary, Some(&mirror));
        let channels = merged["categories"][0]["channels"].as_array().unwrap();
        assert_eq!(channels.len(), 4); // 1 + merged 2 + two empty-id
        assert_eq!(channels[1]["streams"][0]["stream_url"], "TOKEN-M");
    }

    #[test]
    fn merge_channels_feeds_labels_token_source() {
        let primary = serde_json::json!({
            "status": true, "server_time_utc": "2026-12-02 17:54:21",
            "playlists": [],
            "categories": [{
                "id": 30, "name": "SPORTS",
                "channels": [
                    {"id": 179, "name": "BeIN XTRA", "streams": [
                        {"id": 230, "title": "", "position": 1, "stream_url": "", "stream_url_n": ""},
                        {"id": 231, "title": "SERVER 2", "position": 2, "stream_url": "TOKEN-P", "stream_url_n": ""}
                    ]}
                ]
            }]
        });
        let mirror = serde_json::json!({
            "status": true, "server_time_utc": "2026-12-02 18:11:09",
            "playlists": [],
            "categories": [{
                "id": 30, "name": "SPORTS",
                "channels": [
                    {"id": 179, "name": "BeIN XTRA", "streams": [
                        {"id": 230, "title": "", "position": 1, "stream_url": "TOKEN-M", "stream_url_n": ""},
                        {"id": 232, "title": "SERVER 3", "position": 3, "stream_url": "TOKEN-M2", "stream_url_n": ""}
                    ]},
                    {"id": 204, "name": "WIN SPORTS", "streams": [
                        {"id": 263, "title": "WIN SPORTS", "position": 1, "stream_url": "TOKEN-M3", "stream_url_n": ""}
                    ]}
                ]
            }]
        });
        let merged = merge_channels_feeds(&primary, Some(&mirror));
        let cats = merged.get("categories").and_then(|v| v.as_array()).unwrap();
        assert_eq!(cats.len(), 1);
        let channels = cats[0].get("channels").and_then(|v| v.as_array()).unwrap();
        assert_eq!(channels.len(), 2); // mirror-only channel appended
        let streams = channels[0]
            .get("streams")
            .and_then(|v| v.as_array())
            .unwrap();
        assert_eq!(streams.len(), 3); // mirror-only stream appended
        assert_eq!(
            streams[0].get("has_token").and_then(|v| v.as_bool()),
            Some(true)
        );
        assert_eq!(
            streams[0].get("token_source").and_then(|v| v.as_str()),
            Some("mirror")
        );
        assert_eq!(
            streams[1].get("token_source").and_then(|v| v.as_str()),
            Some("primary")
        );
        assert_eq!(
            streams[2].get("token_source").and_then(|v| v.as_str()),
            Some("mirror")
        );
        // The merged raw feed carries the mirror token for resolve.
        assert_eq!(
            streams[0].get("stream_url").and_then(|v| v.as_str()),
            Some("TOKEN-M")
        );
    }

    #[test]
    fn feed_server_time_missing_sorts_oldest() {
        assert_eq!(feed_server_time(&serde_json::json!({})), "");
        assert!(
            feed_server_time(&serde_json::json!({"server_time_utc": "2026-12-02 18:11:09"}))
                > feed_server_time(&serde_json::json!({}))
        );
    }

    #[test]
    fn app_version_matches_cargo() {
        assert_eq!(app_version(), env!("CARGO_PKG_VERSION"));
    }

    #[tokio::test]
    #[ignore]
    async fn live_primary_token_check() {
        // Live regression check for the mirror-token fallback in
        // `resolve_stream`: the primary repo's live tokens are
        // currently all empty while the mirror's are populated.
        // Prints counts only, never tokens or URLs.
        let client = ApiClient::new().client();
        let dir = std::env::temp_dir().join("vertex-live-test-primary");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let feed = load_live_feed(&client, &dir, true)
            .await
            .expect("primary-first live feed loads");
        let mut live_events = 0usize;
        let mut live_streams = 0usize;
        let mut live_with_token = 0usize;
        if let Some(events) = feed.get("live").and_then(|v| v.as_array()) {
            live_events = events.len();
            for ev in events {
                if let Some(streams) = ev.get("streams").and_then(|v| v.as_array()) {
                    for s in streams {
                        live_streams += 1;
                        let has = s
                            .get("stream_url")
                            .and_then(|v| v.as_str())
                            .map(|t| !t.trim().is_empty())
                            .unwrap_or(false)
                            || s.get("stream_url_n")
                                .and_then(|v| v.as_str())
                                .map(|t| !t.trim().is_empty())
                                .unwrap_or(false);
                        if has {
                            live_with_token += 1;
                        }
                    }
                }
            }
        }
        println!(
            "primary live events: {live_events}, live streams: {live_streams}, with token: {live_with_token}"
        );
        // Mirror feed, same count, for comparison.
        let mirror_url = format!("{CDN_BASE}{FEED_MIRROR_REPO}@main/live.json");
        let body = client
            .get(&mirror_url)
            .send()
            .await
            .expect("mirror live fetch")
            .text()
            .await
            .expect("mirror live read");
        let mfeed = decrypt_feed(&body).expect("mirror live decrypts");
        let mut m_streams = 0usize;
        let mut m_with_token = 0usize;
        if let Some(events) = mfeed.get("live").and_then(|v| v.as_array()) {
            for ev in events {
                if let Some(streams) = ev.get("streams").and_then(|v| v.as_array()) {
                    for s in streams {
                        m_streams += 1;
                        let has = s
                            .get("stream_url")
                            .and_then(|v| v.as_str())
                            .map(|t| !t.trim().is_empty())
                            .unwrap_or(false)
                            || s.get("stream_url_n")
                                .and_then(|v| v.as_str())
                                .map(|t| !t.trim().is_empty())
                                .unwrap_or(false);
                        if has {
                            m_with_token += 1;
                        }
                    }
                }
            }
        }
        println!("mirror live streams: {m_streams}, with token: {m_with_token}");
    }

    #[tokio::test]
    #[ignore]
    async fn audit_servers_structure_only() {
        // WORKER B audit (2026-12-02): structure only — counts, titles,
        // field names/shapes. NEVER prints tokens or URLs.
        use std::collections::{BTreeMap, HashMap, HashSet};
        let client = ApiClient::new().client();
        fn has(s: &serde_json::Value, k: &str) -> bool {
            s.get(k)
                .and_then(|v| v.as_str())
                .map(|t| !t.trim().is_empty())
                .unwrap_or(false)
        }
        fn shape(v: &serde_json::Value) -> String {
            match v {
                serde_json::Value::Null => "null".to_string(),
                serde_json::Value::Bool(b) => format!("bool({b})"),
                serde_json::Value::Number(n) => format!("num({n})"),
                serde_json::Value::String(s) => format!("str(len={})", s.len()),
                serde_json::Value::Array(a) => format!("arr(len={})", a.len()),
                serde_json::Value::Object(o) => {
                    let keys: Vec<&String> = o.keys().collect();
                    format!("obj(keys={keys:?})")
                }
            }
        }
        for repo in [FEED_PRIMARY_REPO, FEED_MIRROR_REPO] {
            let live = fetch_feed_from_repo(&client, repo, "/live.json")
                .await
                .expect("live fetches + decrypts");
            println!(
                "=== REPO {repo} live.json top keys: {:?} server_time={:?} status={:?}",
                live.as_object()
                    .map(|o| o.keys().cloned().collect::<Vec<_>>()),
                live.get("server_time_utc").and_then(|v| v.as_str()),
                live.get("status").and_then(|v| v.as_bool())
            );
            // Union of event field names across all sections.
            let mut ev_keys: HashSet<String> = HashSet::new();
            for sec in ["live", "upcoming", "ended"] {
                if let Some(arr) = live.get(sec).and_then(|v| v.as_array()) {
                    for ev in arr {
                        if let Some(o) = ev.as_object() {
                            for k in o.keys() {
                                ev_keys.insert(k.clone());
                            }
                        }
                    }
                }
            }
            println!("=== REPO {repo} event field-name union: {ev_keys:?}");
            for sec in ["live", "upcoming", "ended"] {
                let arr = live
                    .get(sec)
                    .and_then(|v| v.as_array())
                    .cloned()
                    .unwrap_or_default();
                let mut dist: BTreeMap<usize, usize> = BTreeMap::new();
                let mut with_tok = 0usize;
                let mut tot_streams = 0usize;
                let mut titles: HashMap<String, usize> = HashMap::new();
                let mut types: HashMap<String, usize> = HashMap::new();
                let mut app_streams_shapes: HashMap<String, usize> = HashMap::new();
                let mut live_apps_shapes: HashMap<String, usize> = HashMap::new();
                for ev in &arr {
                    let streams = ev
                        .get("streams")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    *dist.entry(streams.len()).or_insert(0) += 1;
                    tot_streams += streams.len();
                    for s in &streams {
                        if has(s, "stream_url") || has(s, "stream_url_n") {
                            with_tok += 1;
                        }
                        *titles
                            .entry(
                                s.get("title")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                            )
                            .or_insert(0) += 1;
                        *types
                            .entry(
                                s.get("stream_type")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                            )
                            .or_insert(0) += 1;
                    }
                    if let Some(a) = ev.get("app_streams") {
                        *app_streams_shapes.entry(shape(a)).or_insert(0) += 1;
                    }
                    if let Some(a) = ev.get("live_apps") {
                        *live_apps_shapes.entry(shape(a)).or_insert(0) += 1;
                    }
                }
                println!("=== REPO {repo} section {sec}: events={} streams_total={tot_streams} streams_with_token={with_tok} dist(count->events)={dist:?} stream_types={types:?} titles={titles:?}",
                    arr.len());
                println!("=== REPO {repo} section {sec}: app_streams shapes={app_streams_shapes:?} live_apps shapes={live_apps_shapes:?}");
                // Per-event detail for live only (small), first 5 for upcoming/ended.
                let detail_n = if sec == "live" {
                    arr.len()
                } else {
                    arr.len().min(5)
                };
                for ev in arr.iter().take(detail_n) {
                    let streams = ev
                        .get("streams")
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let sdesc: Vec<String> = streams.iter().map(|s| format!(
                        "{{id:{:?} title:{:?} type:{:?} has_url:{} has_url_n:{} keys:{:?}}}",
                        s.get("id").map(|v| v.to_string()), s.get("title").and_then(|v| v.as_str()),
                        s.get("stream_type").and_then(|v| v.as_str()), has(s, "stream_url"), has(s, "stream_url_n"),
                        s.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()))).collect();
                    println!("--- REPO {repo} {sec} ev id={:?} status={:?} app_streams={} live_apps={} visible_apps={} streams={sdesc:?}",
                        ev.get("id").map(|v| v.to_string()), ev.get("status").and_then(|v| v.as_str()),
                        ev.get("app_streams").map(shape).unwrap_or_else(|| "ABSENT".to_string()),
                        ev.get("live_apps").map(shape).unwrap_or_else(|| "ABSENT".to_string()),
                        ev.get("visible_apps").map(shape).unwrap_or_else(|| "ABSENT".to_string()));
                    // Deep shape of app_streams when present (keys + per-key shape only).
                    if let Some(a) = ev.get("app_streams") {
                        if let Some(o) = a.as_object() {
                            for (k, v) in o {
                                println!("    app_streams[{k:?}] = {}", shape(v));
                            }
                        }
                    }
                }
            }
            // Channels.
            let ch = fetch_feed_from_repo(&client, repo, "/channels.json")
                .await
                .expect("channels fetches + decrypts");
            println!(
                "=== REPO {repo} channels.json top keys: {:?}",
                ch.as_object()
                    .map(|o| o.keys().cloned().collect::<Vec<_>>())
            );
            let playlists = ch
                .get("playlists")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            println!(
                "=== REPO {repo} playlists={} playlist field unions/sample: {:?}",
                playlists.len(),
                playlists
                    .iter()
                    .take(3)
                    .map(|p| (
                        p.get("name")
                            .and_then(|v| v.as_str())
                            .unwrap_or("")
                            .to_string(),
                        p.as_object().map(|o| o.keys().cloned().collect::<Vec<_>>()),
                        has(p, "m3u_url"),
                        has(p, "m3u_url_n")
                    ))
                    .collect::<Vec<_>>()
            );
            let cats = ch
                .get("categories")
                .and_then(|v| v.as_array())
                .cloned()
                .unwrap_or_default();
            let mut ch_dist: BTreeMap<usize, usize> = BTreeMap::new();
            let mut tot_ch = 0usize;
            let mut tot_ch_streams = 0usize;
            let mut ch_with_tok = 0usize;
            let mut ch_titles: HashMap<String, usize> = HashMap::new();
            let mut ch_keys: HashSet<String> = HashSet::new();
            let mut ch_stream_keys: HashSet<String> = HashSet::new();
            for cat in &cats {
                if let Some(chs) = cat.get("channels").and_then(|v| v.as_array()) {
                    for c in chs {
                        tot_ch += 1;
                        if let Some(o) = c.as_object() {
                            for k in o.keys() {
                                ch_keys.insert(k.clone());
                            }
                        }
                        let streams = c
                            .get("streams")
                            .and_then(|v| v.as_array())
                            .cloned()
                            .unwrap_or_default();
                        *ch_dist.entry(streams.len()).or_insert(0) += 1;
                        tot_ch_streams += streams.len();
                        for s in &streams {
                            if let Some(o) = s.as_object() {
                                for k in o.keys() {
                                    ch_stream_keys.insert(k.clone());
                                }
                            }
                            if has(s, "stream_url") || has(s, "stream_url_n") {
                                ch_with_tok += 1;
                            }
                            *ch_titles
                                .entry(
                                    s.get("title")
                                        .and_then(|v| v.as_str())
                                        .unwrap_or("")
                                        .to_string(),
                                )
                                .or_insert(0) += 1;
                        }
                    }
                }
            }
            println!("=== REPO {repo} categories={} channels_total={tot_ch} channel_streams_total={tot_ch_streams} with_token={ch_with_tok} streams-per-channel dist={ch_dist:?} channel field union={ch_keys:?} channel-stream field union={ch_stream_keys:?} stream titles={ch_titles:?}",
                cats.len());
            // Per-channel detail for first 10 channels (structure only).
            let mut shown = 0;
            'outer: for cat in &cats {
                if let Some(chs) = cat.get("channels").and_then(|v| v.as_array()) {
                    for c in chs {
                        if shown >= 10 {
                            break 'outer;
                        }
                        shown += 1;
                        let streams = c
                            .get("streams")
                            .and_then(|v| v.as_array())
                            .cloned()
                            .unwrap_or_default();
                        let sdesc: Vec<String> = streams
                            .iter()
                            .map(|s| {
                                format!(
                                    "{{id:{:?} title:{:?} type:{:?} has_url:{} has_url_n:{}}}",
                                    s.get("id").map(|v| v.to_string()),
                                    s.get("title").and_then(|v| v.as_str()),
                                    s.get("stream_type").and_then(|v| v.as_str()),
                                    has(s, "stream_url"),
                                    has(s, "stream_url_n")
                                )
                            })
                            .collect();
                        println!(
                            "--- REPO {repo} channel id={:?} name={:?} cat={:?} streams={sdesc:?}",
                            c.get("id").map(|v| v.to_string()),
                            c.get("name").and_then(|v| v.as_str()),
                            cat.get("name").and_then(|v| v.as_str())
                        );
                    }
                }
            }
        }
    }

    /// Live test (ignored by default): fetch + decrypt every feed from
    /// the real CDN and assert the shapes. Run with
    /// `cargo test -- --ignored`. Prints counts only, never URLs.
    #[tokio::test]
    #[ignore]
    async fn live_feeds_fetch_and_decrypt() {
        let client = ApiClient::new().client();
        let dir = std::env::temp_dir().join("vertex-live-test-feeds");
        let _ = std::fs::remove_dir_all(&dir);
        let cfg = fetch_feed(&client, "/001_config.json")
            .await
            .expect("config fetches + decrypts");
        assert_eq!(cfg.get("app_key").and_then(|v| v.as_str()), Some("001"));
        assert!(cfg.get("config").is_some(), "config has nested config");
        let live = fetch_feed(&client, "/live.json")
            .await
            .expect("live fetches + decrypts");
        let counts = (
            live.get("live").and_then(|v| v.as_array()).map(|a| a.len()),
            live.get("upcoming")
                .and_then(|v| v.as_array())
                .map(|a| a.len()),
            live.get("ended")
                .and_then(|v| v.as_array())
                .map(|a| a.len()),
        );
        println!("live counts (live, upcoming, ended): {counts:?}");
        assert!(live.get("status").and_then(|v| v.as_bool()) == Some(true));
        let channels = fetch_feed(&client, "/channels.json")
            .await
            .expect("channels fetches + decrypts");
        let playlists = channels
            .get("playlists")
            .and_then(|p| p.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        println!("channel playlists: {playlists}");
        assert!(playlists > 0);
        let categories = channels
            .get("categories")
            .and_then(|p| p.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        println!("channel categories: {categories}");
        assert!(categories > 0);
        let highlights = fetch_feed(&client, "/highlights.json")
            .await
            .expect("highlights fetches + decrypts");
        let n = highlights
            .get("highlights")
            .and_then(|p| p.as_array())
            .map(|a| a.len())
            .unwrap_or(0);
        println!("highlights: {n}");
        assert!(n > 0);
        let scores = fetch_feed(&client, "/scores.json")
            .await
            .expect("scores fetches + decrypts");
        assert!(scores.get("matches").is_some());
    }

    /// Step 0 follow-up (WORKER C): scan the merged feed for events
    /// with MIXED availability (some streams tokened, some not) so the
    /// honest-picker UI can be screenshotted on a real event. Counts
    /// and team names only — never tokens or URLs.
    #[tokio::test]
    #[ignore]
    async fn step0_mixed_availability_scan() {
        let client = ApiClient::new().client();
        let dir = std::env::temp_dir().join("vertex-mixed-scan");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let (result, _merged) = load_merged_live_feeds(&client, &dir, true)
            .await
            .expect("merged live feeds load");
        for (section, events) in [
            ("live", &result.live),
            ("upcoming", &result.upcoming),
            ("ended", &result.ended),
        ] {
            let mut with_streams = 0usize;
            let mut mixed = 0usize;
            let mut all_avail = 0usize;
            let mut none_avail = 0usize;
            for ev in events {
                let total = ev.streams.len();
                if total == 0 {
                    continue;
                }
                with_streams += 1;
                let avail = ev.streams.iter().filter(|s| s.has_token).count();
                if avail == total {
                    all_avail += 1;
                } else if avail == 0 {
                    none_avail += 1;
                } else {
                    mixed += 1;
                    println!(
                        "MIXED {section} id={} {} vs {} total={total} available={avail}",
                        ev.id, ev.team1.name, ev.team2.name
                    );
                }
            }
            println!(
                "SCAN {section}: with_streams={with_streams} all_available={all_avail} mixed={mixed} none_available={none_avail}"
            );
        }
    }

    /// Step 0 (WORKER C, 2026-12-03): fresh-token hunt. Fetch live.json
    /// for both repos from every CDN host the app knows and compare
    /// server_time_utc + token presence. Structure/counts only — never
    /// prints tokens or URLs.
    #[tokio::test]
    #[ignore]
    async fn step0_fresh_token_hunt() {
        let client = ApiClient::new().client();
        fn has_token(s: &serde_json::Value) -> bool {
            s.get("stream_url")
                .and_then(|v| v.as_str())
                .map(|t| !t.trim().is_empty())
                .unwrap_or(false)
                || s.get("stream_url_n")
                    .and_then(|v| v.as_str())
                    .map(|t| !t.trim().is_empty())
                    .unwrap_or(false)
        }
        let hosts: [(&str, &str); 4] = [
            ("jsdelivr", "https://cdn.jsdelivr.net/gh/"),
            ("fastly", "https://fastly.jsdelivr.net/gh/"),
            ("raw", "https://raw.githubusercontent.com/"),
            ("statically", "https://cdn.statically.io/gh/"),
        ];
        for repo in [FEED_PRIMARY_REPO, FEED_MIRROR_REPO] {
            for (host_name, base) in hosts {
                // raw.githubusercontent / statically use a different
                // path shape than the jsDelivr hosts.
                let url = match host_name {
                    "raw" => format!("{base}{repo}/main/live.json"),
                    "statically" => format!("{base}{repo}/main/live.json"),
                    _ => format!("{base}{repo}@main/live.json"),
                };
                let resp = match client.get(&url).send().await {
                    Ok(r) => r,
                    Err(_) => {
                        println!("HUNT repo={repo} host={host_name}: request failed");
                        continue;
                    }
                };
                let status = resp.status().as_u16();
                if !resp.status().is_success() {
                    println!("HUNT repo={repo} host={host_name}: HTTP {status}");
                    continue;
                }
                let body = match resp.text().await {
                    Ok(b) => b,
                    Err(_) => {
                        println!("HUNT repo={repo} host={host_name}: read failed");
                        continue;
                    }
                };
                let feed = match decrypt_feed(&body) {
                    Ok(f) => f,
                    Err(e) => {
                        println!("HUNT repo={repo} host={host_name}: decrypt failed: {e}");
                        continue;
                    }
                };
                let server_time = feed
                    .get("server_time_utc")
                    .and_then(|v| v.as_str())
                    .unwrap_or("?")
                    .to_string();
                let mut summary = String::new();
                for sec in ["live", "upcoming", "ended"] {
                    let arr = feed
                        .get(sec)
                        .and_then(|v| v.as_array())
                        .cloned()
                        .unwrap_or_default();
                    let mut streams = 0usize;
                    let mut with_token = 0usize;
                    for ev in &arr {
                        if let Some(ss) = ev.get("streams").and_then(|v| v.as_array()) {
                            streams += ss.len();
                            with_token += ss.iter().filter(|s| has_token(s)).count();
                        }
                    }
                    summary.push_str(&format!(
                        " {sec}={}ev/{}st/{}tok",
                        arr.len(),
                        streams,
                        with_token
                    ));
                }
                println!("HUNT repo={repo} host={host_name}: server_time={server_time}{summary}");
            }
        }
    }
    #[test]
    fn pick_freshest_newest_wins_and_collects_all_errors() {
        let older = serde_json::json!({"server_time_utc": "2026-12-10 00:00:00"});
        let newer = serde_json::json!({"server_time_utc": "2026-12-10 01:00:00"});
        let picked = pick_freshest(vec![
            Ok(older.clone()),
            Err("fastly: body/decode".to_string()),
            Ok(newer.clone()),
        ])
        .expect("a success wins");
        assert_eq!(picked, newer);
        let errors = pick_freshest(vec![
            Err("fastly: body/decode".to_string()),
            Err("raw: timeout".to_string()),
            Err("jsdelivr: status".to_string()),
        ])
        .expect_err("all failing collects every error");
        assert_eq!(errors.len(), 3);
        let joined = join_feed_errors("all CDN hosts failed", &errors);
        for part in ["fastly: body/decode", "raw: timeout", "jsdelivr: status"] {
            assert!(joined.contains(part), "{joined}");
        }
        assert!(!joined.contains("https://"), "no URLs in errors: {joined}");
    }

    #[tokio::test]
    async fn identity_retry_runs_only_after_gzip_failure() {
        // Gzip success: no identity attempt.
        let attempts = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = attempts.clone();
        let ok = fetch_with_identity_retry(|identity| {
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push(identity);
                Ok(serde_json::json!({"ok": true}))
            }
        })
        .await
        .expect("gzip success");
        assert_eq!(ok["ok"], serde_json::json!(true));
        assert_eq!(*attempts.lock().unwrap(), vec![false]);
        // Gzip body/decode failure: identity retry succeeds.
        let attempts = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = attempts.clone();
        let ok = fetch_with_identity_retry(|identity| {
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push(identity);
                if identity {
                    Ok(serde_json::json!({"ok": "identity"}))
                } else {
                    Err("read failed (gzip): body/decode".to_string())
                }
            }
        })
        .await
        .expect("identity retry succeeds");
        assert_eq!(ok["ok"], serde_json::json!("identity"));
        assert_eq!(*attempts.lock().unwrap(), vec![false, true]);
        // Both fail: both classified errors reported, no URL.
        let err = fetch_with_identity_retry(|identity| async move {
            Err::<serde_json::Value, String>(format!(
                "read failed ({}): body/decode",
                if identity { "identity" } else { "gzip" }
            ))
        })
        .await
        .expect_err("both fail");
        assert!(err.contains("gzip") && err.contains("identity"), "{err}");
        assert!(!err.contains("https://"), "{err}");
    }

    #[tokio::test]
    async fn identity_sequential_first_success_wins() {
        let attempts = std::sync::Arc::new(std::sync::Mutex::new(Vec::new()));
        let seen = attempts.clone();
        let ok = fetch_identity_sequential(|host| {
            let seen = seen.clone();
            async move {
                seen.lock().unwrap().push(host);
                if host == "raw" {
                    Ok(serde_json::json!({"host": host}))
                } else {
                    Err(format!("{host}: body/decode"))
                }
            }
        })
        .await
        .expect("second host succeeds");
        assert_eq!(ok["host"], serde_json::json!("raw"));
        // jsdelivr never tried after raw succeeded.
        assert_eq!(*attempts.lock().unwrap(), vec!["fastly", "raw"]);
        let err = fetch_identity_sequential(|host| async move {
            Err::<serde_json::Value, String>(format!("{host}: timeout"))
        })
        .await
        .expect_err("all hosts fail");
        for host in ["fastly", "raw", "jsdelivr"] {
            assert!(err.contains(host), "{err}");
        }
    }

    #[test]
    fn mirror_only_results_keep_events_tokens_and_playlists() {
        let mirror_live = serde_json::json!({
            "status": true, "server_time_utc": "2026-12-10 01:00:00",
            "live": [{
                "id": 1, "status": "live", "start_time_utc": "", "start_timestamp": 0,
                "tournament": {"id": 7, "name": "LaLiga", "logo": ""},
                "sport": {"id": 1, "name": "Football"},
                "team1": {"id": 10, "name": "A", "logo": ""},
                "team2": {"id": 11, "name": "B", "logo": ""},
                "match_type": {"id": 2, "name": "League"},
                "streams": [{"id": 5, "title": "HD", "stream_type": "hls", "position": 1, "stream_url": "TOKEN-M"}]
            }],
            "upcoming": [], "ended": []
        });
        let (result, _raw) = mirror_only_live(&mirror_live);
        assert!(result.status);
        assert_eq!(result.live.len(), 1);
        assert_eq!(result.mirror_server_time_utc, "2026-12-10 01:00:00");
        assert!(result.live[0].streams[0].has_token);
        assert_eq!(result.live[0].streams[0].token_source, "mirror");

        let mirror_channels = serde_json::json!({
            "status": true, "server_time_utc": "2026-12-10 01:00:00",
            "playlists": [{"name": "P1"}],
            "categories": [{"name": "SPORTS", "channels": [
                {"id": 9, "name": "CH", "streams": [{"id": 3, "title": "HD", "stream_url": "TOKEN-M"}]}
            ]}]
        });
        let merged = mirror_only_channels(&mirror_channels);
        assert_eq!(merged["playlists"][0]["name"], serde_json::json!("P1"));
        assert_eq!(
            merged["server_time_utc"],
            serde_json::json!("2026-12-10 01:00:00")
        );
        let stream = &merged["categories"][0]["channels"][0]["streams"][0];
        assert_eq!(stream["has_token"], serde_json::json!(true));
        assert_eq!(stream["token_source"], serde_json::json!("mirror"));
    }

    #[test]
    fn stale_cache_served_on_fetch_error_with_original_time() {
        clear_feed_mem_caches();
        let dir = std::env::temp_dir().join("vertex-feeds-test-stale");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let old_at = now_secs() - CACHE_TTL_SECS - 500;
        let envelope = serde_json::json!({"fetched_at": old_at, "data": {"status": true}});
        std::fs::write(
            dir.join(LIVE_CACHE_FILE),
            serde_json::to_string(&envelope).unwrap(),
        )
        .unwrap();
        // Too old for the fresh path, still there for stale fallback.
        assert!(read_cache(&dir, LIVE_CACHE_FILE).is_some());
        let stale = stale_cache(&dir, LIVE_CACHE_FILE).expect("stale disk cache");
        assert_eq!(stale.1, old_at);
        let served = stale_or_error(
            Err("all CDN hosts failed: body/decode".to_string()),
            Some(stale),
        )
        .expect("stale beats error");
        assert_eq!(served.0["status"], serde_json::json!(true));
        assert_eq!(
            served.1, old_at,
            "stale time preserved so next load retries"
        );
        // No stale copy: the error surfaces unchanged.
        assert!(stale_or_error(Err("boom".to_string()), None).is_err());
        // A fresh fetch always wins over stale.
        let fresh = stale_or_error(
            Ok((Arc::new(serde_json::json!({"status": false})), now_secs())),
            Some((Arc::new(serde_json::json!({"status": true})), old_at)),
        )
        .expect("fresh wins");
        assert_eq!(fresh.0["status"], serde_json::json!(false));
        clear_feed_mem_caches();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn emptied_feed_never_overwrites_last_good() {
        // Content detection per known shape.
        assert!(!feed_has_content(
            &serde_json::json!({"status": true, "live": [], "upcoming": [], "ended": []})
        ));
        assert!(feed_has_content(
            &serde_json::json!({"live": [], "upcoming": [{"id": 1}]})
        ));
        assert!(!feed_has_content(
            &serde_json::json!({"categories": [{"name": "S", "channels": []}], "playlists": []})
        ));
        assert!(feed_has_content(
            &serde_json::json!({"categories": [{"name": "S", "channels": [{"id": 1}]}]})
        ));
        assert!(!feed_has_content(
            &serde_json::json!({"status": true, "server_time_utc": "x"})
        ));
        assert!(feed_has_content(
            &serde_json::json!({"config": {"api_base_url": "https://e.invalid/"}})
        ));

        clear_feed_mem_caches();
        let dir = std::env::temp_dir().join("vertex-feeds-test-emptied");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let good =
            serde_json::json!({"status": true, "live": [{"id": 1}], "upcoming": [], "ended": []});
        write_cache(&dir, LIVE_CACHE_FILE, &good);
        // Upstream empties the feed: last-good is served and kept.
        let emptied = serde_json::json!({"status": true, "live": [], "upcoming": [], "ended": []});
        let (served, _) = accept_or_stale(&dir, LIVE_CACHE_FILE, Ok(emptied)).unwrap();
        assert_eq!(*served, good);
        assert_eq!(*read_cache(&dir, LIVE_CACHE_FILE).unwrap().0, good);
        // A content-bearing fetch replaces it (auto-update).
        let newer =
            serde_json::json!({"status": true, "live": [{"id": 2}], "upcoming": [], "ended": []});
        let (served, _) = accept_or_stale(&dir, LIVE_CACHE_FILE, Ok(newer.clone())).unwrap();
        assert_eq!(*served, newer);
        // The disk write lands on the background persist queue.
        crate::last_good::flush_persist_queue();
        assert_eq!(*read_cache(&dir, LIVE_CACHE_FILE).unwrap().0, newer);
        clear_feed_mem_caches();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn edge_host_prepends_https_to_bare_primary_origin() {
        // Bare host (the measured config shape): scheme prepended.
        let mut cfg = RuntimeConfig {
            primary_origin: "edge.example.com".to_string(),
            ..RuntimeConfig::default()
        };
        assert_eq!(cfg.edge_host(), "https://edge.example.com");
        cfg.primary_origin = "edge.example.com/".to_string();
        assert_eq!(cfg.edge_host(), "https://edge.example.com");
        cfg.primary_origin = "//edge.example.com".to_string();
        assert_eq!(cfg.edge_host(), "https://edge.example.com");
        // Already schemed: untouched apart from the trailing slash.
        cfg.primary_origin = "https://edge.example.com/".to_string();
        assert_eq!(cfg.edge_host(), "https://edge.example.com");
        cfg.primary_origin = "http://edge.example.com:8080".to_string();
        assert_eq!(cfg.edge_host(), "http://edge.example.com:8080");
        // Empty: API base fallback, as before.
        cfg.primary_origin = String::new();
        assert_eq!(cfg.edge_host(), cfg.api_base_url.trim_end_matches('/'));
    }

    /// Synthetic channels feed: `cats` categories x `per` channels,
    /// one token-bearing stream each (token values are placeholders).
    fn synthetic_channels_feed(cats: usize, per: usize) -> serde_json::Value {
        let categories: Vec<serde_json::Value> = (0..cats)
            .map(|c| {
                let channels: Vec<serde_json::Value> = (0..per)
                    .map(|i| {
                        serde_json::json!({
                            "id": format!("ch-{c}-{i}"),
                            "name": format!("Channel {c}-{i}"),
                            "streams": [{
                                "id": "s1",
                                "title": "HD",
                                "stream_url": "placeholder-token",
                            }],
                        })
                    })
                    .collect();
                serde_json::json!({"name": format!("Cat {c}"), "channels": channels})
            })
            .collect();
        serde_json::json!({"status": true, "categories": categories})
    }

    #[tokio::test]
    async fn merged_channels_mem_cache_serves_without_disk() {
        clear_feed_mem_caches();
        let dir = std::env::temp_dir().join("vertex-feeds-test-memcache");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        // Fresh disk caches for both repos: the first load reads and
        // merges them, the second must come from memory alone.
        let feed = synthetic_channels_feed(3, 4);
        write_cache(&dir, CHANNELS_CACHE_FILE, &feed);
        write_cache(&dir, CHANNELS_MIRROR_CACHE_FILE, &feed);
        let client = ApiClient::new().client();
        let (first, first_stale) = load_merged_channels_feed(&client, &dir, false)
            .await
            .expect("first merged load");
        assert!(!first_stale);
        assert_eq!(
            first["categories"][0]["channels"][0]["streams"][0]["has_token"],
            serde_json::json!(true)
        );
        // Disk gone: a non-force load still succeeds from memory...
        std::fs::remove_dir_all(&dir).unwrap();
        let (second, _) = load_merged_channels_feed(&client, &dir, false)
            .await
            .expect("mem-cached merged load");
        assert_eq!(first, second);
        // Expiry rules: a stale per-feed entry is not served, and a
        // merged result expires with its oldest input (or quickly
        // when the mirror was missing).
        feed_mem_put(
            &dir,
            CHANNELS_CACHE_FILE,
            Arc::new(feed),
            now_secs() - CACHE_TTL_SECS - 1,
        );
        assert!(feed_mem_get(&dir, CHANNELS_CACHE_FILE).is_none());
        let now = now_secs();
        assert_eq!(
            merged_expiry(now - 100, Some(now - 10)),
            now - 100 + CACHE_TTL_SECS
        );
        assert!(merged_expiry(now, None) <= now + MERGED_NO_MIRROR_TTL_SECS);
        clear_feed_mem_caches();
    }

    /// Timing probe (ignored; run with --ignored --nocapture):
    /// cold merged-channels load (disk read + parse + merge, the
    /// pre-mem-cache resolve path) vs warm (memory hit). Synthetic
    /// feed sized well past the real one (~142 channels) so the
    /// numbers are measurable; prints both, asserts nothing.
    #[tokio::test]
    #[ignore]
    async fn merged_channels_load_timing_probe() {
        let dir = std::env::temp_dir().join("vertex-feeds-test-timing");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let feed = synthetic_channels_feed(40, 50); // 2000 channels
        write_cache(&dir, CHANNELS_CACHE_FILE, &feed);
        write_cache(&dir, CHANNELS_MIRROR_CACHE_FILE, &feed);
        let client = ApiClient::new().client();
        let mut cold = Vec::new();
        for _ in 0..5 {
            clear_feed_mem_caches();
            let t = std::time::Instant::now();
            let _ = load_merged_channels_feed(&client, &dir, false)
                .await
                .unwrap();
            cold.push(t.elapsed());
        }
        let mut warm = Vec::new();
        for _ in 0..20 {
            let t = std::time::Instant::now();
            let _ = load_merged_channels_feed(&client, &dir, false)
                .await
                .unwrap();
            warm.push(t.elapsed());
        }
        cold.sort();
        warm.sort();
        println!(
            "TIMING merged channels (2000 ch): cold median {:?}, warm median {:?}",
            cold[cold.len() / 2],
            warm[warm.len() / 2]
        );
        clear_feed_mem_caches();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
