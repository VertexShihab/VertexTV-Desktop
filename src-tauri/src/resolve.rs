//! Stream-token resolution for VertexTV.
//!
//! Resolve chain (traced in the dex, see `../REPORT-DEEP.md`):
//!
//! 1. **Local decrypt** (`LE4/t;e`): the `stream_url` token from the feed
//!    is base64, AES-256-CBC with key = SHA-256 of a candidate string and
//!    IV = the first 16 bytes. Candidates are the native "safe" part
//!    alone, safe + each dynamic part from the config, and safe + the
//!    single config part. A decrypted token must start with `http`,
//!    `iptv://`, `yacine://` or `securelive:`. A legacy fallback
//!    (base64-decode, reverse, base64-decode) also exists.
//! 2. **tv_link** (`LE4/t;b` + `LE4/u`): the verified-live path. POST
//!    `{"op":"pass","app_key":"001","device_id":...}` to the tv_link host
//!    (Chrome UA — Cloudflare blocks anything else), then POST
//!    `{"op":"open","app_key":"001","pass":...,"blob":<token>}`. The
//!    cached pass is tried first and a fresh pass is fetched only on
//!    a 401 / transport failure: fetching a fresh pass for every
//!    resolve saturates tv_link (a grid of latency probes doing it
//!    12-wide dropped a quarter to a third of first opens), while a
//!    shared pass at low concurrency resolves in about a second.
//!    Transport drops on pass/open retry with short backoff; HTTP
//!    verdicts (401, 422 cannot_open, ok=false) never retry.
//! 3. Scheme dispatch for a decrypted token:
//!    * `http…` — direct (proxy it).
//!    * `iptv://<provider>:<cid>` — signed resolve (`Lu4/g` + `Lu4/h`):
//!      edge `/v1/iptv/resolve` (unsigned), then VPS
//!      `/api/iptv_resolve.php` (signed `GET|<path>|<ts>`, HMAC-SHA-256
//!      with the feed-key bytes, `X-Ts`/`X-Sig`/`X-Dev-Id`/`X-Ver: 1`),
//!      then edge `/api/iptv_resolve.php` (signed).
//!    * `securelive:<ch>` — signed GET on the worker
//!      (`/live/resolve?ch=<ch>`, HMAC key is a 64-char string constant,
//!      `X-Dev-Id: live`, Chrome UA, 60 s cache); `okru` results go
//!      through ok.ru video metadata.
//!    * `yacine://` and the web-page schemes (`getX.php`, `sign.php`)
//!      and Twitter/X live are out of scope for v0.1.0 — a clear error
//!      names the scheme.
//! 4. **k.php** (`LE4/r`): dynamic keys from the API. Implemented with
//!    the exact request shape (nonce, HMAC, GCM decrypt), but it is
//!    gated: the server currently reports `use_v2_keys=false`, and the
//!    wall static key was not recoverable from the APK (the native
//!    getter returned NULL), so the call cannot run yet. It returns a
//!    descriptive error naming the missing step instead of failing
//!    silently.
//!
//! Stream tokens and resolved URLs never reach the frontend:
//! `resolve_*` looks tokens up from the cached feed, and the
//! loopback proxy holds resolved URLs server-side keyed by a
//! random opaque token (see `hls.rs`). The last successfully
//! resolved link per channel/match (both sources) is persisted
//! encrypted at rest (`last_good.rs`): when upstream later removes
//! or changes the stream and a fresh resolve fails or finds no
//! token, the saved link is registered with the proxy instead, so
//! it still plays; a newer successful resolve replaces the saved
//! copy. Nothing here writes a stream URL to a log or an error
//! message, and the frontend only ever sees the proxy token URL.

use aes::Aes256;
use aes_gcm::{aead::Aead, Aes256Gcm, KeyInit, Nonce};
use base64::{engine::general_purpose::STANDARD as B64, Engine as _};
use cbc::cipher::{block_padding::Pkcs7, BlockDecryptMut, KeyIvInit};
use hmac::{Hmac, Mac};
use rand::Rng;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::State;

use crate::feeds::{
    load_highlights_feed, load_runtime_config, RuntimeConfig, APP_KEY, CHROME_UA, FEED_KEY,
};
use crate::hls::{self, StreamKind};

/// Native "safe" part (`NativeKey.getSafe()` / `getNativePart()`).
/// Rust-source constant only.
const SAFE_PART: &str = "lovmybou";
/// Native feed part (`getFeedNativePart()`), an extra decrypt candidate.
const FEED_NATIVE_PART: &str = "F7tH76Y^uK=";
/// SecureLive HMAC key: the 64-char string decoded from the dex
/// (base64 constant XOR-60 per byte). Rust-source constant only.
/// Injected at build time by the repo script — see `inject_key.py`
/// next to this file's project dir (not shipped); the placeholder below
/// is replaced before compiling.
const SECURELIVE_HMAC_KEY: &str =
    "5e800eb8b653e10c2603a110d14003868a645fde2cf73fbceff22697b3a99fc6";
/// SecureLive resolve worker (fallback when the config has no
/// `secure_live_base`).
const SECURELIVE_BASE: &str = "https://live-resolve.painn9854.workers.dev";
/// ok.ru video metadata endpoint (for `okru` securelive results).
const OKRU_METADATA_URL: &str = "https://ok.ru/dk?cmd=videoPlayerMetadata";
/// k.php key names requested from the API (`LE4/s.b`).
const KPHP_KEY_NAMES: [&str; 7] = [
    "enc_dynamic_part",
    "enc_feed_dynamic_part",
    "api_base_url",
    "api_backup_url",
    "primary_origin",
    "backup_edge",
    "secure_hosts",
];
/// Wall v2 static key (32 bytes, hex). NOT recovered: the native
/// `getWallV2StaticKey()` getter returned NULL under the harness, so
/// k.php cannot run yet. When it is recovered, paste the 64-char hex
/// here and k.php becomes available.
const WALL_V2_STATIC_KEY_HEX: &str = "";

/// Device / resolver state. Persisted to disk (`vertex_device.json`
/// in the app data dir) — device ids and the tv_link pass only, never
/// a stream URL. Before the v0.4.0 rename the file was
/// `krira_device.json` under the old app identifier; `main.rs` copies
/// it across on first launch and `load_device_state` still reads the
/// legacy name as a fallback.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ResolverState {
    /// tv_link `device_id` (random UUID, persisted).
    #[serde(default)]
    pub device_id: String,
    /// k.php `install_id` (random UUID, persisted).
    #[serde(default)]
    pub install_id: String,
    /// Cached tv_link pass (reused on the second `open` attempt).
    #[serde(default)]
    pub tv_link_pass: Option<String>,
    /// tv_link host that worked last time (tried first).
    #[serde(default)]
    pub tv_link_good_url: Option<String>,
    /// Per-process device id for iptv signing (`X-Dev-Id`, random UUID).
    #[serde(skip, default = "new_uuid")]
    pub iptv_dev_id: String,
    /// SecureLive 60 s resolve cache: channel -> (url, expiry unix).
    #[serde(skip, default)]
    pub securelive_cache: HashMap<String, (String, u64)>,
    /// Parsed M3U channel lists, memory only: playlist id -> (channels, fetched unix).
    #[serde(skip, default)]
    pub m3u_cache: HashMap<String, (Vec<M3uChannel>, u64)>,
    /// Dynamic keys fetched from k.php (when available).
    #[serde(skip, default)]
    pub dynamic_keys: Option<HashMap<String, String>>,
}

pub fn new_uuid() -> String {
    uuid::Uuid::new_v4().to_string()
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

const DEVICE_FILE: &str = "vertex_device.json";
/// Pre-rename (v0.3.3 and earlier) device file name. Read as a
/// fallback when `vertex_device.json` is absent; never written.
const LEGACY_DEVICE_FILE: &str = "krira_device.json";

pub fn load_device_state(cache_dir: &Path) -> ResolverState {
    let text = std::fs::read_to_string(cache_dir.join(DEVICE_FILE))
        .or_else(|_| std::fs::read_to_string(cache_dir.join(LEGACY_DEVICE_FILE)));
    let mut state: ResolverState = text
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok())
        .unwrap_or_default();
    if state.device_id.is_empty() {
        state.device_id = new_uuid();
    }
    if state.install_id.is_empty() {
        state.install_id = new_uuid();
    }
    if state.iptv_dev_id.is_empty() {
        state.iptv_dev_id = new_uuid();
    }
    state
}

pub fn save_device_state(cache_dir: &Path, state: &ResolverState) {
    // Only the persisted fields are serialized (the rest are
    // #[serde(skip)]).
    let text = serde_json::to_string(state).unwrap_or_default();
    // Every resolve calls this, usually with nothing changed:
    // skip the write (create_dir_all + fsync + rename) when the
    // serialized state matches the last landed write for this dir
    // and the file is still there. The first save in a process
    // always writes, so a legacy-only install still gains the
    // current file name.
    {
        use std::sync::{Mutex, OnceLock};
        static WRITTEN: OnceLock<Mutex<std::collections::HashMap<std::path::PathBuf, [u8; 32]>>> =
            OnceLock::new();
        let hash: [u8; 32] = Sha256::digest(text.as_bytes()).into();
        let mut written = WRITTEN
            .get_or_init(|| Mutex::new(Default::default()))
            .lock()
            .unwrap();
        if written.get(cache_dir) == Some(&hash) && cache_dir.join(DEVICE_FILE).exists() {
            return;
        }
        if std::fs::create_dir_all(cache_dir).is_err() {
            return;
        }
        // Atomic + owner-only: the file carries the tv_link pass.
        if crate::last_good::atomic_write_restricted(&cache_dir.join(DEVICE_FILE), text.as_bytes())
            .is_ok()
        {
            written.insert(cache_dir.to_path_buf(), hash);
        }
    }
}

// ---------------------------------------------------------------------------
// Pure helpers (unit-tested)
// ---------------------------------------------------------------------------

/// HMAC-SHA-256, standard base64, no line wrapping (Android `Base64`
/// flag 2 = `NO_WRAP`).
pub fn hmac_sha256_b64(key: &[u8], msg: &[u8]) -> String {
    // `KeyInit` (imported for AES-GCM) also defines `new_from_slice`,
    // so the `Mac` trait method is named explicitly.
    let mut mac = <Hmac<Sha256> as Mac>::new_from_slice(key).expect("HMAC key builds");
    mac.update(msg);
    B64.encode(mac.finalize().into_bytes())
}

/// iptv resolve signature: `GET|<path>|<ts>` HMAC-SHA-256 with the
/// feed-key bytes (`Lu4/h`).
pub fn iptv_signature(path_with_query: &str, ts: &str) -> String {
    let msg = format!("GET|{path_with_query}|{ts}");
    hmac_sha256_b64(FEED_KEY, msg.as_bytes())
}

/// SecureLive signature: `GET|<path>|<ts>` HMAC-SHA-256 with the
/// 64-char worker key (`Lx4/c.a`).
pub fn securelive_signature(path_with_query: &str, ts: &str) -> String {
    let msg = format!("GET|{path_with_query}|{ts}");
    hmac_sha256_b64(SECURELIVE_HMAC_KEY.as_bytes(), msg.as_bytes())
}

/// AES-256-CBC/PKCS7 decrypt of one base64 token blob with key =
/// SHA-256 of `candidate`. The plaintext must start with a known
/// scheme, else the candidate is wrong.
fn try_candidate(blob_b64: &str, candidate: &str) -> Option<String> {
    let raw = B64.decode(blob_b64.as_bytes()).ok()?;
    if raw.len() <= 16 {
        return None;
    }
    let key = Sha256::digest(candidate.as_bytes());
    let (iv, ciphertext) = raw.split_at(16);
    let decryptor = cbc::Decryptor::<Aes256>::new(key.as_slice().into(), iv.into());
    let buf = ciphertext.to_vec();
    let plain = decryptor.decrypt_padded_vec_mut::<Pkcs7>(&buf).ok()?;
    let text = String::from_utf8(plain).ok()?;
    let lower = text.to_ascii_lowercase();
    if lower.starts_with("http")
        || lower.starts_with("iptv://")
        || lower.starts_with("yacine://")
        || lower.starts_with("securelive:")
    {
        Some(text)
    } else {
        None
    }
}

/// Legacy fallback (`LE4/t;a`): base64-decode, reverse the string,
/// base64-decode again; valid only when it starts with `http`.
fn legacy_decode(token: &str) -> Option<String> {
    let first = B64.decode(token.as_bytes()).ok()?;
    let first = String::from_utf8(first).ok()?;
    let reversed: String = first.chars().rev().collect();
    let second = B64.decode(reversed.as_bytes()).ok()?;
    let text = String::from_utf8(second).ok()?;
    if text.to_ascii_lowercase().starts_with("http") {
        Some(text)
    } else {
        None
    }
}

/// Local token decrypt (`LE4/t;e`) with an explicit safe part and
/// dynamic parts (the real call passes the constants + config parts).
/// Returns the plaintext token, or `None` when no candidate decrypts.
pub fn decrypt_token_with_parts(token: &str, safe: &str, parts: &[String]) -> Option<String> {
    let blob = token.trim().replace(' ', "+");
    // Candidates in dex order: safe alone, safe + each dynamic part,
    // safe + the single part (already folded into `parts` by the
    // caller), then the feed native part as an extra fallback.
    let mut candidates: Vec<String> = vec![safe.to_string()];
    for part in parts {
        if !part.is_empty() {
            candidates.push(format!("{safe}{part}"));
        }
    }
    candidates.push(FEED_NATIVE_PART.to_string());
    candidates.push(format!("{safe}{FEED_NATIVE_PART}"));
    for cand in &candidates {
        if let Some(plain) = try_candidate(&blob, cand) {
            return Some(plain);
        }
    }
    legacy_decode(&blob)
}

/// AES-256-GCM/NoPadding decrypt of one k.php key value: base64,
/// nonce = first 12 bytes, ciphertext + 128-bit tag = the rest.
fn decrypt_gcm_value(enc_b64: &str, key_bytes: &[u8]) -> Result<String, String> {
    let raw = B64
        .decode(enc_b64.as_bytes())
        .map_err(|e| format!("k.php key base64 decode failed: {e}"))?;
    if raw.len() <= 28 {
        return Err("k.php key too short (no nonce + ciphertext + tag)".to_string());
    }
    let (nonce, ciphertext) = raw.split_at(12);
    let cipher = Aes256Gcm::new_from_slice(key_bytes)
        .map_err(|e| format!("k.php GCM cipher setup failed: {e}"))?;
    let plain = cipher
        .decrypt(Nonce::from_slice(nonce), ciphertext)
        .map_err(|_| "k.php GCM decrypt failed".to_string())?;
    String::from_utf8(plain).map_err(|e| format!("k.php key is not UTF-8: {e}"))
}

/// k.php signature (`LE4/r`): HMAC-SHA-256 with key = the request body
/// bytes, message = static key || nonce bytes || install-id bytes.
/// The nonce is 16 random bytes rendered as 32 lowercase hex chars.
pub fn kphp_signature(
    static_key: &[u8],
    nonce_bytes: &[u8],
    install_id: &str,
    body: &str,
) -> String {
    let mut msg = Vec::with_capacity(static_key.len() + nonce_bytes.len() + install_id.len());
    msg.extend_from_slice(static_key);
    msg.extend_from_slice(nonce_bytes);
    msg.extend_from_slice(install_id.as_bytes());
    hmac_sha256_b64(body.as_bytes(), &msg)
}

/// k.php request body: `{"app_key":"001","keys":[...],"cfg_version":2}`.
pub fn kphp_body() -> String {
    let keys: Vec<String> = KPHP_KEY_NAMES.iter().map(|k| k.to_string()).collect();
    serde_json::json!({"app_key": APP_KEY, "keys": keys, "cfg_version": 2}).to_string()
}

/// Parse a k.php response body into the dynamic-keys map. The `ok`
/// flag and per-key GCM decrypt (key = SHA-256 of static key || first
/// dynamic part) are checked; a key that fails to decrypt is skipped,
/// and all failing is an error.
pub fn parse_kphp_response(
    body: &str,
    static_key: &[u8],
    first_dynamic_part: &str,
) -> Result<HashMap<String, String>, String> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("k.php response is not JSON: {e}"))?;
    if value.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        let err = value
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown error");
        return Err(format!("k.php returned ok=false: {err}"));
    }
    let keys = value
        .get("keys")
        .and_then(|v| v.as_object())
        .ok_or_else(|| "k.php response has no keys object".to_string())?;
    let mut key_material = Vec::with_capacity(static_key.len() + first_dynamic_part.len());
    key_material.extend_from_slice(static_key);
    key_material.extend_from_slice(first_dynamic_part.as_bytes());
    let gcm_key = Sha256::digest(&key_material);
    let mut out = HashMap::new();
    for (name, enc) in keys {
        if let Some(enc_str) = enc.as_str() {
            if let Ok(plain) = decrypt_gcm_value(enc_str, gcm_key.as_slice()) {
                out.insert(name.clone(), plain);
            }
        }
    }
    if out.is_empty() {
        return Err("k.php: all keys undecryptable".to_string());
    }
    Ok(out)
}

/// Parse an iptv resolve response body (`Lu4/h`): `{"url", "headers",
/// "error", "expires_at"}`.
pub fn parse_iptv_response(body: &str, provider: &str, cid: i64) -> Result<IptvResult, String> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|e| format!("iptv_resolve response is not JSON: {e}"))?;
    if let Some(err) = value.get("error").and_then(|v| v.as_str()) {
        if !err.is_empty() {
            return Err(format!("iptv_resolve: {err}"));
        }
    }
    let url = value
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if url.is_empty() {
        return Err(format!("iptv_resolve: empty url for {provider}:{cid}"));
    }
    let mut headers = HashMap::new();
    if let Some(obj) = value.get("headers").and_then(|v| v.as_object()) {
        for (k, v) in obj {
            if let Some(s) = v.as_str() {
                headers.insert(k.clone(), s.to_string());
            }
        }
    }
    let expires_at = value
        .get("expires_at")
        .and_then(|v| v.as_i64())
        .filter(|e| *e > 0);
    Ok(IptvResult {
        url,
        headers,
        expires_at,
    })
}

#[derive(Debug, Clone)]
pub struct IptvResult {
    pub url: String,
    pub headers: HashMap<String, String>,
    /// Unix expiry of the resolved URL, when the backend sends one.
    /// Parsed for completeness (the Android app tracks it); the
    /// desktop re-resolves on failure instead of pre-empting it.
    #[allow(dead_code)]
    pub expires_at: Option<i64>,
}

/// Parse a securelive resolve response body (`Lx4/b`): `{"type",
/// "url", "mid"}`. Returns `Ok(Some(url))` for `hls`, `Ok(None)` for
/// `okru` (the caller then looks the `mid` up on ok.ru), and an error
/// for anything else.
pub fn parse_securelive_response(body: &str) -> Result<Option<(String, Option<String>)>, String> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("securelive response is not JSON: {e}"))?;
    let typ = value
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let url = value
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let mid = value
        .get("mid")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string());
    match typ.as_str() {
        "hls" if !url.is_empty() => Ok(Some((url, None))),
        "okru" => Ok(Some((String::new(), mid))),
        _ => Err(format!(
            "securelive: unsupported resolve type '{typ}' (no playable url)"
        )),
    }
}

/// Parse an ok.ru video-metadata response: prefer
/// `hlsMasterPlaylistUrl`, else `hlsPlaybackMasterPlaylistUrl`.
pub fn parse_okru_response(body: &str) -> Result<String, String> {
    let value: serde_json::Value =
        serde_json::from_str(body).map_err(|e| format!("ok.ru metadata is not JSON: {e}"))?;
    for key in ["hlsMasterPlaylistUrl", "hlsPlaybackMasterPlaylistUrl"] {
        if let Some(u) = value.get(key).and_then(|v| v.as_str()) {
            if !u.is_empty() {
                return Ok(u.to_string());
            }
        }
    }
    Err("ok.ru metadata has no HLS playlist URL".to_string())
}

/// Parse a tv_link `op=open` response body: `{"ok": true, "url": ...}`.
pub fn parse_tv_link_open(body: &str) -> Result<String, String> {
    let value: serde_json::Value = serde_json::from_str(body)
        .map_err(|e| format!("tv_link open response is not JSON: {e}"))?;
    if value.get("ok").and_then(|v| v.as_bool()) != Some(true) {
        let err = value
            .get("error")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown error");
        return Err(format!("tv_link open returned ok=false: {err}"));
    }
    let url = value
        .get("url")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    if url.is_empty() {
        return Err("tv_link open returned an empty url".to_string());
    }
    Ok(url)
}

// ---------------------------------------------------------------------------
// DRM params carried in resolved stream URLs (ClearKey, Phase 2)
// ---------------------------------------------------------------------------

/// One ClearKey kid:key pair, lowercase hex, 32 chars each. Key
/// material travels to the frontend with the resolve result
/// (Tauri invoke, in-memory) and to the loopback proxy session;
/// at rest it exists only inside the encrypted last-good store,
/// and it never reaches a log or an error message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrmKeyPair {
    pub kid: String,
    pub key: String,
}

/// DRM material parsed out of a resolved stream URL. `scheme` is the
/// lowercase `drmScheme` value (`clearkey`, `widevine`, ...); `keys`
/// holds the `drmLicense` kid:key pairs for clearkey and is empty for
/// anything else — the desktop has no Widevine CDM, so the frontend
/// surfaces any non-clearkey scheme as an unsupported-stream state
/// instead of attempting a license flow.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DrmInfo {
    pub scheme: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub keys: Vec<DrmKeyPair>,
}

/// Minimal percent-decoding for URL param parsing (no external crate).
/// `+` decodes to a space (form decoding), matching the probe helper.
pub fn percent_decode(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'%' && i + 2 < b.len() {
            if let Ok(hex) = std::str::from_utf8(&b[i + 1..i + 3]) {
                if let Ok(v) = u8::from_str_radix(hex, 16) {
                    out.push(v);
                    i += 3;
                    continue;
                }
            }
        }
        if b[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(b[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Param names (lowercase, after percent-decoding and stripping a
/// leading `|`) that carry DRM directives in a resolved URL. They are
/// player-side (ExoPlayer `|k=v&...` block, `%7C`-encoded in the raw
/// query) and must be stripped before the URL is fetched — the
/// upstream server ignores them, and the player must never see them
/// as query params.
const DRM_PARAM_NAMES: [&str; 4] = ["drmscheme", "drmlicense", "drmkey", "drmkeyid"];

fn is_hex32(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Parse one `drmLicense` value (comma-separated `kid:key` pairs, hex)
/// into key pairs. `None` when the shape is wrong.
fn parse_drm_license(value: &str) -> Option<Vec<DrmKeyPair>> {
    let mut out = Vec::new();
    for pair in value.split(',') {
        let pair = pair.trim();
        let (kid, key) = pair.split_once(':')?;
        let kid = kid.trim().to_ascii_lowercase();
        let key = key.trim().to_ascii_lowercase();
        if !is_hex32(&kid) || !is_hex32(&key) {
            return None;
        }
        out.push(DrmKeyPair { kid, key });
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

/// Split at the first `|` separator (literal, or `%7C` percent-encoded,
/// either case). Returns (before, after).
fn split_first_pipe(s: &str) -> Option<(&str, &str)> {
    let bytes = s.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'|' {
            return Some((&s[..i], &s[i + 1..]));
        }
        if bytes[i] == b'%' && i + 2 < bytes.len() && s[i + 1..i + 3].eq_ignore_ascii_case("7c") {
            return Some((&s[..i], &s[i + 3..]));
        }
        i += 1;
    }
    None
}

/// Whether a `&`-separated param block contains a DRM param name
/// (percent-decoded, leading `|` stripped, case-insensitive).
fn block_has_drm_params(block: &str) -> bool {
    block.split('&').any(|pair| {
        let k = pair.split_once('=').map(|(k, _)| k).unwrap_or(pair);
        let norm = percent_decode(k)
            .trim_start_matches('|')
            .to_ascii_lowercase();
        DRM_PARAM_NAMES.contains(&norm.as_str())
    })
}

/// Find the first `|` separator in a query-less URL whose tail parses
/// as a param block containing a DRM param name. Returns (base, tail).
/// A `|` that does not introduce DRM params is left alone — it may be
/// data, not a separator.
fn find_drm_pipe(s: &str) -> Option<(String, String)> {
    let mut rest = s;
    let mut offset = 0usize;
    loop {
        let (before, after) = split_first_pipe(rest)?;
        let abs_idx = offset + before.len();
        if block_has_drm_params(after) {
            return Some((s[..abs_idx].to_string(), after.to_string()));
        }
        let sep_len = if rest[before.len()..].starts_with('|') {
            1
        } else {
            3
        };
        offset = abs_idx + sep_len;
        rest = &s[offset..];
    }
}

/// Split a resolved stream URL into (clean URL, DRM info).
///
/// The DRM block arrives as an ExoPlayer-style `|k=v&k=v` suffix: on
/// the observed streams it is the query string itself,
/// `?%7CdrmScheme=clearkey&drmLicense=<kid:key>&User-Agent=...`
/// (the `|` is `%7C`-encoded), but the parser also accepts the `|...`
/// suffix on a bare URL and a `|` embedded in a param value, and
/// matches param names case-insensitively with or without the leading
/// `|`. Only the DRM params are removed; every other param (e.g.
/// `User-Agent`) is kept byte-for-byte, so the cleaned URL fetches
/// exactly what the raw URL fetched, minus player directives.
///
/// Returns `(url, None)` with the URL untouched when there is no DRM
/// scheme, or when the scheme is `clearkey` but the license value does
/// not parse as `hex(32):hex(32)` pairs — a malformed license behaves
/// exactly like today's no-DRM path instead of changing the fetch.
/// Keys are returned to the caller only, never logged.
pub fn extract_drm(url: &str) -> (String, Option<DrmInfo>) {
    // Split off any fragment (kept verbatim on the cleaned URL).
    let (head, frag) = match url.split_once('#') {
        Some((u, f)) => (u, Some(format!("#{f}"))),
        None => (url, None),
    };
    // (base, raw query pairs): the query is the text after the first
    // `?`; without a `?`, the `|...` suffix (if any) is the param block.
    let (base, raw_pairs): (String, Vec<String>) = match head.split_once('?') {
        Some((b, q)) => (b.to_string(), q.split('&').map(|s| s.to_string()).collect()),
        None => match find_drm_pipe(head) {
            Some((b, block)) => (b, block.split('&').map(|s| s.to_string()).collect()),
            None => return (url.to_string(), None),
        },
    };
    // Walk the pairs (a queue: a value embedding a `|` separator
    // re-queues its tail as fresh params), consuming DRM params and
    // keeping everything else byte-for-byte.
    let mut kept: Vec<String> = Vec::new();
    let mut scheme: Option<String> = None;
    let mut license: Option<String> = None;
    let mut drm_key: Option<String> = None;
    let mut drm_key_id: Option<String> = None;
    let mut queue: std::collections::VecDeque<String> = raw_pairs.into();
    while let Some(pair) = queue.pop_front() {
        if pair.is_empty() {
            continue;
        }
        let (raw_key, raw_val) = match pair.split_once('=') {
            Some((k, v)) => (k, Some(v)),
            None => (pair.as_str(), None),
        };
        let key_norm = percent_decode(raw_key)
            .trim_start_matches('|')
            .to_ascii_lowercase();
        if DRM_PARAM_NAMES.contains(&key_norm.as_str()) {
            let val = raw_val.map(percent_decode).unwrap_or_default();
            match key_norm.as_str() {
                "drmscheme" => scheme = Some(val.trim().to_ascii_lowercase()),
                "drmlicense" => license = Some(val.trim().to_string()),
                "drmkey" => drm_key = Some(val.trim().to_string()),
                "drmkeyid" => drm_key_id = Some(val.trim().to_string()),
                _ => unreachable!(),
            }
            continue;
        }
        // A non-DRM pair whose value embeds a `|` separator
        // (`token=abc|drmScheme=...`): keep the head as this pair's
        // value and re-queue the tail as fresh params — but only when
        // the tail actually carries DRM params, or a data `|` in an
        // unrelated value would be mangled.
        if let Some(v) = raw_val {
            if let Some((h, t)) = split_first_pipe(v) {
                if block_has_drm_params(t) {
                    // Re-queue the tail params ahead of the rest, in
                    // original order (push_front in reverse).
                    for p in t
                        .split('&')
                        .map(|s| s.to_string())
                        .collect::<Vec<_>>()
                        .into_iter()
                        .rev()
                    {
                        queue.push_front(p);
                    }
                    if h.is_empty() {
                        continue;
                    }
                    kept.push(format!("{raw_key}={h}"));
                    continue;
                }
            }
        }
        kept.push(pair);
    }
    let Some(scheme) = scheme.filter(|s| !s.is_empty()) else {
        return (url.to_string(), None);
    };
    let drm = match scheme.as_str() {
        "clearkey" => {
            let lic = license.or(drm_key);
            let keys = match lic {
                Some(l) => match parse_drm_license(&l).or_else(|| {
                    // Bare key + explicit key id (`drmKey=<key>` with
                    // `drmKeyId=<kid>`): the only other shape Krira's
                    // reader accepts for a ClearKey pair.
                    let kid = drm_key_id.as_deref().filter(|k| is_hex32(k))?;
                    let key = l.trim().to_ascii_lowercase();
                    if is_hex32(&key) {
                        Some(vec![DrmKeyPair {
                            kid: kid.to_string(),
                            key,
                        }])
                    } else {
                        None
                    }
                }) {
                    Some(keys) => keys,
                    None => return (url.to_string(), None),
                },
                None => return (url.to_string(), None),
            };
            DrmInfo { scheme, keys }
        }
        // Any other scheme (widevine, ...): the license value, if any,
        // is a license URI, not key material — record the scheme only.
        // The frontend surfaces this as an unsupported-stream state.
        _ => DrmInfo {
            scheme,
            keys: Vec::new(),
        },
    };
    let mut clean = base;
    if !kept.is_empty() {
        clean.push('?');
        clean.push_str(&kept.join("&"));
    }
    if let Some(f) = frag {
        clean.push_str(&f);
    }
    (clean, Some(drm))
}

// ---------------------------------------------------------------------------
// M3U parsing (pure, unit-tested)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq)]
pub struct M3uChannel {
    pub id: String,
    pub name: String,
    pub logo: String,
    pub group: String,
    pub url: String,
}

fn attr(line: &str, key: &str) -> String {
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

/// Display name after the `#EXTINF:` attributes: the first comma
/// OUTSIDE double quotes. Attribute values (e.g. `http-user-agent=
/// "…(KHTML, like Gecko)…"`) contain commas, so a naive first-comma
/// split cuts the name out of the middle of a UA string. (Same rule as
/// `iptv::extinf_display_name` — the two parsers stay in step.)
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

/// Parse an M3U playlist into channels. `#EXTINF` lines carry the
/// metadata (`tvg-id`, `tvg-logo`, `group-title`, display name after
/// the comma); the next non-comment line is the stream URL.
pub fn parse_m3u(text: &str) -> Vec<M3uChannel> {
    let mut out = Vec::new();
    let mut pending: Option<M3uChannel> = None;
    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() {
            continue;
        }
        if let Some(rest) = line.strip_prefix("#EXTINF:") {
            let name = {
                let n = extinf_display_name(rest);
                if n.is_empty() {
                    None
                } else {
                    Some(n)
                }
            };
            let id = attr(rest, "tvg-id");
            pending = Some(M3uChannel {
                id,
                name: name.unwrap_or_default(),
                logo: attr(rest, "tvg-logo"),
                group: attr(rest, "group-title"),
                url: String::new(),
            });
        } else if line.starts_with('#') {
            continue;
        } else if let Some(mut ch) = pending.take() {
            ch.url = line.to_string();
            if ch.id.is_empty() {
                ch.id = format!("ch-{}", out.len());
            }
            if ch.name.is_empty() {
                ch.name = ch.id.clone();
            }
            out.push(ch);
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Network steps
// ---------------------------------------------------------------------------

fn post_json(
    client: &reqwest::Client,
    url: &str,
    body: &serde_json::Value,
) -> reqwest::RequestBuilder {
    client
        .post(url)
        .header("Content-Type", "application/json")
        .header("User-Agent", CHROME_UA)
        .json(body)
}

/// k.php dynamic-keys fetch (`LE4/r`). Gated by the caller: only run
/// when the config reports `use_v2_keys` and a bootstrap dynamic part
/// is available. Returns a descriptive error naming the missing step
/// when the static key is unavailable.
async fn fetch_dynamic_keys(
    client: &reqwest::Client,
    cfg: &RuntimeConfig,
    install_id: &str,
) -> Result<HashMap<String, String>, String> {
    if WALL_V2_STATIC_KEY_HEX.is_empty() {
        return Err(
            "k.php unavailable: wall_v2 static key not recovered from the APK \
             (native getWallV2StaticKey() returned NULL under the harness)"
                .to_string(),
        );
    }
    let static_key = hex::decode(WALL_V2_STATIC_KEY_HEX)
        .map_err(|e| format!("k.php static key is not hex: {e}"))?;
    if static_key.len() != 32 {
        return Err("k.php unavailable: wall_v2 static key is not 32 bytes".to_string());
    }
    let bootstrap = cfg
        .enc_dynamic_parts
        .first()
        .cloned()
        .unwrap_or_else(|| cfg.enc_dynamic_part.clone());
    if bootstrap.is_empty() {
        return Err("k.php unavailable: no bootstrap dynamic part in config".to_string());
    }
    let nonce_bytes: [u8; 16] = rand::thread_rng().gen();
    let nonce_hex = hex::encode(nonce_bytes);
    let body = kphp_body();
    let signature = kphp_signature(&static_key, &nonce_bytes, install_id, &body);
    let url = format!("{}/api/v2/k.php", cfg.api_base_url.trim_end_matches('/'));
    let resp = client
        .post(&url)
        .header("Content-Type", "application/json")
        .header("User-Agent", CHROME_UA)
        .header("X-Install-Id", install_id)
        .header("X-Nonce", &nonce_hex)
        .header("X-Signature", &signature)
        .body(body)
        .timeout(std::time::Duration::from_secs(8))
        .send()
        .await
        .map_err(|e| format!("k.php request failed: {e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("k.php response read failed: {e}"))?;
    if !status.is_success() {
        return Err(format!("k.php returned {status}"));
    }
    parse_kphp_response(&text, &static_key, &bootstrap)
}

/// Attempt the k.php refresh when the server says v2 keys are in use.
/// Currently a no-op in practice (`use_v2_keys=false` server-side);
/// failures are logged, never fatal — the tv_link path still works.
async fn maybe_refresh_dynamic_keys(
    client: &reqwest::Client,
    cfg: &RuntimeConfig,
    state: &mut ResolverState,
) {
    if !cfg.use_v2_keys {
        return;
    }
    match fetch_dynamic_keys(client, cfg, &state.install_id).await {
        Ok(keys) => {
            state.dynamic_keys = Some(keys);
        }
        Err(e) => eprintln!("[vertex] dynamic keys refresh skipped: {e}"),
    }
}

/// Whether the k.php dynamic-key path is required and whether it can
/// run at all, for the UI to show instead of failing silently.
/// `(required, available)`: required is the server config's
/// `use_v2_keys`; available is false while the wall v2 static key is
/// unrecovered (the native getter returned NULL under the harness),
/// which is the only thing gating the path today. Recovering the key
/// is a separate RE task — this only surfaces the state.
pub fn dynamic_keys_status(cfg: &RuntimeConfig) -> (bool, bool) {
    (cfg.use_v2_keys, !WALL_V2_STATIC_KEY_HEX.is_empty())
}

/// iptv resolve (`Lu4/g` + `Lu4/h`). Tries, in order: edge
/// `/v1/iptv/resolve` (unsigned), VPS `/api/iptv_resolve.php` (signed),
/// edge `/api/iptv_resolve.php` (signed).
async fn resolve_iptv(
    client: &reqwest::Client,
    cfg: &RuntimeConfig,
    dev_id: &str,
    provider: &str,
    cid: i64,
) -> Result<IptvResult, String> {
    let enc_provider =
        url::form_urlencoded::byte_serialize(provider.as_bytes()).collect::<String>();
    let attempts: [(&str, &str, bool); 3] = [
        (&cfg.edge_host(), "/v1/iptv/resolve", false),
        (&cfg.vps_host(), "/api/iptv_resolve.php", true),
        (&cfg.edge_host(), "/api/iptv_resolve.php", true),
    ];
    let mut errors: Vec<String> = Vec::new();
    for (host, path, signed) in attempts {
        let path_q = format!("{path}?provider={enc_provider}&cid={cid}");
        let url = format!("{host}{path_q}");
        let mut req = client
            .get(&url)
            .header("Accept", "application/json")
            .header("User-Agent", CHROME_UA)
            .timeout(std::time::Duration::from_secs(15));
        if signed {
            let ts = (now_secs()).to_string();
            let sig = iptv_signature(&path_q, &ts);
            req = req
                .header("X-Ts", &ts)
                .header("X-Sig", &sig)
                .header("X-Dev-Id", dev_id)
                .header("X-Ver", "1");
        }
        match req.send().await {
            Ok(resp) => {
                let status = resp.status();
                match resp.text().await {
                    Ok(text) => {
                        if !status.is_success() {
                            errors.push(format!("{path} HTTP {status}"));
                            continue;
                        }
                        match parse_iptv_response(&text, provider, cid) {
                            Ok(r) => return Ok(r),
                            Err(e) => {
                                errors.push(format!("{path}: {e}"));
                                continue;
                            }
                        }
                    }
                    Err(e) => errors.push(format!("{path} read failed: {e}")),
                }
            }
            Err(e) => errors.push(format!("{path} request failed: {e}")),
        }
    }
    Err(format!(
        "iptv_resolve failed: edge /v1: {}; vps /api: {}; edge /api: {}",
        errors.first().cloned().unwrap_or_default(),
        errors.get(1).cloned().unwrap_or_default(),
        errors.get(2).cloned().unwrap_or_default(),
    ))
}

/// SecureLive resolve (`Lx4/b`): signed GET on the worker, 60 s cache,
/// `okru` results via ok.ru metadata.
async fn resolve_securelive(
    client: &reqwest::Client,
    cfg: &RuntimeConfig,
    state: &mut ResolverState,
    ch_raw: &str,
) -> Result<String, String> {
    let mut ch = ch_raw.trim().to_string();
    if ch.to_ascii_lowercase().starts_with("securelive:") {
        ch = ch["securelive:".len()..].to_string();
    }
    let ch = ch.trim().trim_start_matches('/').to_string();
    if ch.is_empty() {
        return Err("securelive: empty channel after prefix".to_string());
    }
    if let Some((url, expiry)) = state.securelive_cache.get(&ch) {
        if now_secs() < *expiry {
            return Ok(url.clone());
        }
    }
    let base = if cfg.secure_live_base.is_empty() {
        SECURELIVE_BASE.to_string()
    } else {
        cfg.secure_live_base.trim_end_matches('/').to_string()
    };
    let path_q = format!("/live/resolve?ch={ch}");
    let ts = now_secs().to_string();
    let sig = securelive_signature(&path_q, &ts);
    let url = format!("{base}{path_q}");
    let resp = client
        .get(&url)
        .header("X-Ts", &ts)
        .header("X-Sig", &sig)
        .header("X-Dev-Id", "live")
        .header("User-Agent", CHROME_UA)
        .timeout(std::time::Duration::from_secs(15))
        .send()
        .await
        .map_err(|e| format!("securelive request failed: {e}"))?;
    let status = resp.status();
    let text = resp
        .text()
        .await
        .map_err(|e| format!("securelive response read failed: {e}"))?;
    if !status.is_success() {
        return Err(format!("securelive resolve HTTP {status}"));
    }
    match parse_securelive_response(&text)? {
        Some((url, None)) => {
            state
                .securelive_cache
                .insert(ch, (url.clone(), now_secs() + 60));
            Ok(url)
        }
        Some((_, Some(mid))) => {
            // ok.ru: POST metadata, read the HLS master URL.
            let resp = client
                .post(format!("{OKRU_METADATA_URL}&mid={mid}"))
                .header("User-Agent", CHROME_UA)
                .timeout(std::time::Duration::from_secs(15))
                .send()
                .await
                .map_err(|e| format!("ok.ru metadata request failed: {e}"))?;
            let status = resp.status();
            let text = resp
                .text()
                .await
                .map_err(|e| format!("ok.ru metadata read failed: {e}"))?;
            if !status.is_success() {
                return Err(format!("ok.ru metadata HTTP {status}"));
            }
            let url = parse_okru_response(&text)?;
            state
                .securelive_cache
                .insert(ch, (url.clone(), now_secs() + 60));
            Ok(url)
        }
        None => Err("securelive: empty resolve result".to_string()),
    }
}

/// Per-request tv_link timeout. A shared-pass open answers in
/// about a second even from a slow network; 15 s per request let
/// pass+open+retry stacks eat the whole latency-probe budget.
const TV_LINK_REQUEST_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(8);

/// Whether a tv_link request error is a transport drop worth a
/// short-backoff retry (connection reset/refused, request or body
/// failure). Timeouts are not retried — the host is saturated or
/// unreachable and another attempt only adds load — and HTTP
/// responses are verdicts, handled by the caller, never retried.
fn tv_link_transport_retryable(e: &reqwest::Error) -> bool {
    !e.is_timeout() && (e.is_connect() || e.is_request() || e.is_body())
}

/// A 422 / `cannot_open` open verdict is about the token, not the
/// pass: fetching a fresh pass cannot change it, so it is never
/// retried (neither transport retry nor fresh-pass retry).
fn tv_link_cannot_open(err: &str) -> bool {
    err.contains("422") || err.contains("cannot_open")
}

async fn tv_link_backoff(attempt: usize) {
    tokio::time::sleep(std::time::Duration::from_millis(250 << attempt.min(2))).await;
}

/// tv_link hosts in try order: the host that worked last time
/// first, then the rest of the config list.
fn tv_link_ordered_hosts(cfg: &RuntimeConfig, state: &ResolverState) -> Vec<String> {
    let hosts = cfg.tv_link_hosts();
    let mut ordered: Vec<String> = Vec::new();
    if let Some(good) = &state.tv_link_good_url {
        if hosts.contains(good) {
            ordered.push(good.clone());
        }
    }
    for h in &hosts {
        if !ordered.contains(h) {
            ordered.push(h.clone());
        }
    }
    ordered
}

/// tv_link `op=pass` (`LE4/u.d`): fetch a fresh pass, or return the
/// cached one when `use_cached` and one exists. Transport drops
/// retry twice per host with short backoff; an HTTP error status
/// moves to the next host without retrying.
async fn tv_link_pass(
    client: &reqwest::Client,
    cfg: &RuntimeConfig,
    state: &mut ResolverState,
    use_cached: bool,
) -> Result<String, String> {
    if use_cached {
        if let Some(pass) = &state.tv_link_pass {
            return Ok(pass.clone());
        }
    }
    let ordered = tv_link_ordered_hosts(cfg, state);
    if ordered.is_empty() {
        return Err("tv_link: no tv_link_url in config".to_string());
    }
    let device_id = state.device_id.clone();
    let mut last_err = String::new();
    for host in &ordered {
        let body = serde_json::json!({"op": "pass", "app_key": APP_KEY, "device_id": device_id});
        for attempt in 0..3 {
            match post_json(client, host, &body)
                .timeout(TV_LINK_REQUEST_TIMEOUT)
                .send()
                .await
            {
                Ok(resp) => {
                    let status = resp.status();
                    if !status.is_success() {
                        last_err = format!("tv_link pass HTTP {status}");
                        break;
                    }
                    match resp.json::<serde_json::Value>().await {
                        Ok(v) => {
                            if let Some(pass) = v.get("pass").and_then(|p| p.as_str()) {
                                if !pass.is_empty() {
                                    state.tv_link_pass = Some(pass.to_string());
                                    state.tv_link_good_url = Some(host.clone());
                                    return Ok(pass.to_string());
                                }
                            }
                            last_err = "tv_link pass response has no pass".to_string();
                        }
                        Err(e) => last_err = format!("tv_link pass is not JSON: {e}"),
                    }
                    break;
                }
                Err(e) => {
                    let retryable = tv_link_transport_retryable(&e);
                    last_err = format!("tv_link pass request failed: {e}");
                    if retryable && attempt < 2 {
                        tv_link_backoff(attempt).await;
                        continue;
                    }
                    break;
                }
            }
        }
    }
    Err(format!("tv_link pass failed: {last_err}"))
}

/// tv_link `op=open` (`LE4/t;b`): exchange a pass + token blob for a
/// playable URL. Transport drops retry twice per host with short
/// backoff (the server occasionally drops the connection with no
/// response, especially under concurrent load); HTTP verdicts —
/// 401 (pass expired, returned at once so the caller can fetch a
/// fresh pass), 422 cannot_open and every other status or
/// ok=false body — are never retried.
async fn tv_link_open(
    client: &reqwest::Client,
    cfg: &RuntimeConfig,
    state: &ResolverState,
    pass: &str,
    blob: &str,
) -> Result<String, String> {
    let ordered = tv_link_ordered_hosts(cfg, state);
    if ordered.is_empty() {
        return Err("tv_link: no tv_link_url in config".to_string());
    }
    let body = serde_json::json!({"op": "open", "app_key": APP_KEY, "pass": pass, "blob": blob});
    let mut last_err = String::new();
    for host in &ordered {
        for attempt in 0..3 {
            match post_json(client, host, &body)
                .timeout(TV_LINK_REQUEST_TIMEOUT)
                .send()
                .await
            {
                Ok(resp) => {
                    let status = resp.status();
                    match resp.text().await {
                        Ok(text) => {
                            if status.as_u16() == 401 {
                                return Err("tv_link open: 401 (pass expired)".to_string());
                            }
                            if !status.is_success() {
                                last_err = format!("tv_link open HTTP {status}");
                                if tv_link_cannot_open(&last_err) {
                                    return Err(format!("tv_link open failed: {last_err}"));
                                }
                                break;
                            }
                            match parse_tv_link_open(&text) {
                                Ok(url) => return Ok(url),
                                Err(e) => {
                                    if tv_link_cannot_open(&e) {
                                        return Err(format!("tv_link open failed: {e}"));
                                    }
                                    last_err = e;
                                    break;
                                }
                            }
                        }
                        Err(e) => {
                            let retryable = tv_link_transport_retryable(&e);
                            last_err = format!("tv_link open read failed: {e}");
                            if retryable && attempt < 2 {
                                tv_link_backoff(attempt).await;
                                continue;
                            }
                            break;
                        }
                    }
                }
                Err(e) => {
                    let retryable = tv_link_transport_retryable(&e);
                    last_err = format!("tv_link open request failed: {e}");
                    if retryable && attempt < 2 {
                        tv_link_backoff(attempt).await;
                        continue;
                    }
                    break;
                }
            }
        }
    }
    Err(format!("tv_link open failed: {last_err}"))
}

/// Resolve one encrypted token to a playable URL: local decrypt first,
/// then the tv_link `pass`/`open` flow with the CACHED pass first —
/// a fresh pass is fetched only when the cached one is rejected
/// (401) or the open fails in transport. Fetching a fresh pass for
/// every resolve was the saturation bug: a latency-probe grid ran
/// 12 pass+open pairs at once and tv_link dropped a quarter to a
/// third of first opens, so probes timed out and play resolves
/// queued behind the same storm. A 422 cannot_open verdict is
/// about the token and returns at once. Returns `(url, headers)`.
async fn resolve_token_to_url(
    client: &reqwest::Client,
    cfg: &RuntimeConfig,
    state: &mut ResolverState,
    token: &str,
) -> Result<(String, HashMap<String, String>), String> {
    // 1. Local decrypt (dex candidates: safe + config dynamic parts).
    if let Some(plain) = decrypt_token_with_parts(token, SAFE_PART, &cfg.dynamic_parts()) {
        let lower = plain.to_ascii_lowercase();
        if lower.starts_with("http") {
            return Ok((plain, HashMap::new()));
        }
        if let Some(rest) = lower.strip_prefix("iptv://") {
            let (provider, cid) = parse_iptv_token(rest)?;
            let r = resolve_iptv(client, cfg, &state.iptv_dev_id.clone(), &provider, cid).await?;
            return Ok((r.url, r.headers));
        }
        if lower.starts_with("securelive:") {
            let url = resolve_securelive(client, cfg, state, &plain).await?;
            return Ok((url, HashMap::new()));
        }
        if lower.starts_with("yacine://") {
            return Err("yacine:// streams are out of scope for v0.1.0".to_string());
        }
        return Err("token decrypt produced an unsupported scheme".to_string());
    }
    // 2. tv_link: cached pass first; fresh pass only on 401 /
    // transport failure. With no cached pass the first attempt
    // fetches (and caches) one, so there is no second attempt.
    let had_cached_pass = state.tv_link_pass.is_some();
    let mut last_err = String::new();
    for use_cached in [true, false] {
        if !use_cached && !had_cached_pass {
            break;
        }
        match tv_link_pass(client, cfg, state, use_cached).await {
            Ok(pass) => {
                let snapshot = state.clone();
                match tv_link_open(client, cfg, &snapshot, &pass, token).await {
                    Ok(url) => return Ok((url, HashMap::new())),
                    Err(e) => {
                        if tv_link_cannot_open(&e) {
                            return Err(format!("token resolve failed: {e}"));
                        }
                        if e.contains("401") {
                            // Dead pass: drop it so no later resolve
                            // reuses it, then fetch a fresh one.
                            state.tv_link_pass = None;
                        }
                        last_err = e;
                    }
                }
            }
            Err(e) => last_err = e,
        }
    }
    Err(format!("token resolve failed: {last_err}"))
}

/// Parse an `iptv://` token body into `(provider, cid)`. Accepts
/// `provider:cid`, `provider/cid` and `provider?cid=…` spellings.
fn parse_iptv_token(rest: &str) -> Result<(String, i64), String> {
    let rest = rest.trim().trim_start_matches('/');
    let (provider, cid_str) = match rest.split_once(':') {
        Some((p, c)) => (p.to_string(), c.to_string()),
        None => match rest.split_once('/') {
            Some((p, c)) => (p.to_string(), c.to_string()),
            None => return Err("iptv token has an unparsable provider/cid".to_string()),
        },
    };
    let cid_str = cid_str
        .split(['?', '&'])
        .next()
        .unwrap_or("")
        .trim()
        .trim_start_matches("cid=")
        .to_string();
    let cid: i64 = cid_str
        .parse()
        .map_err(|_| "iptv token cid is not a number".to_string())?;
    if provider.is_empty() {
        return Err("iptv token has an empty provider".to_string());
    }
    Ok((provider, cid))
}

/// Stream kind from a response Content-Type, when it names one
/// (parameters such as `; charset=utf-8` are ignored).
fn kind_from_content_type(content_type: &str) -> Option<StreamKind> {
    let mime = content_type
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    match mime.as_str() {
        "application/vnd.apple.mpegurl"
        | "application/x-mpegurl"
        | "audio/mpegurl"
        | "audio/x-mpegurl" => Some(StreamKind::Hls),
        "application/dash+xml" => Some(StreamKind::Dash),
        "video/mp4" => Some(StreamKind::Mp4),
        "video/mp2t" => Some(StreamKind::Ts),
        _ => None,
    }
}

/// Stream kind from the feed `stream_type` hint (last resort — see
/// `sniff_kind` for when the hint is and is not trusted).
fn kind_from_hint(stream_type_hint: &str) -> StreamKind {
    let hint = stream_type_hint.to_ascii_lowercase();
    if hint.contains("dash") || hint.contains("mpd") {
        StreamKind::Dash
    } else if hint.contains("hls") || hint.contains("m3u8") {
        StreamKind::Hls
    } else if hint.contains("mp4") {
        StreamKind::Mp4
    } else if hint == "ts" || hint.ends_with(".ts") {
        StreamKind::Ts
    } else {
        StreamKind::Unknown
    }
}

/// One sniff fetch: GET (ranged when `range`), status checked, body
/// read capped at 8 KiB (a server ignoring Range must not make the
/// sniff download a whole MP4 / live TS). `Ok((body_kind,
/// content_type_kind))` on a successful response; `Err(())` on any
/// transport failure, non-success status, or body read failure —
/// the caller decides whether that is fatal. The URL is never
/// logged.
async fn sniff_attempt(
    client: &reqwest::Client,
    url: &str,
    headers: &HashMap<String, String>,
    range: bool,
) -> Result<(StreamKind, Option<StreamKind>), ()> {
    let mut req = client.get(url).timeout(std::time::Duration::from_secs(15));
    if range {
        req = req.header("Range", "bytes=0-8191");
    }
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let mut resp = req.send().await.map_err(|_| ())?;
    if !resp.status().is_success() {
        return Err(());
    }
    let content_type_kind = resp
        .headers()
        .get(reqwest::header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .and_then(kind_from_content_type);
    let mut body: Vec<u8> = Vec::new();
    while body.len() < 8192 {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                let take = (8192 - body.len()).min(chunk.len());
                body.extend_from_slice(&chunk[..take]);
            }
            Ok(None) => break,
            Err(_) => return Err(()),
        }
    }
    Ok((hls::sniff_kind(&body), content_type_kind))
}

/// Sniff a resolved URL's kind: `#EXTM3U` -> HLS, `<MPD` -> DASH,
/// `ftyp` box -> MP4, `0x47` sync byte -> raw MPEG-TS.
///
/// Order of evidence: ranged GET body, then (when the ranged fetch
/// itself fails — transport error or non-success status, e.g. a
/// host that 403s Range requests) a plain GET retry, then the
/// response Content-Type, then the feed `stream_type` hint. The
/// hint is only trusted when a fetch actually succeeded but was
/// inconclusive: when both fetches fail the result is `Unknown`,
/// never the hint — channels carry a default `"hls"` hint, and
/// reporting HLS for a stream that could not even be fetched sent
/// the player down the wrong engine path with no signal anything
/// was wrong.
pub async fn sniff_kind(
    client: &reqwest::Client,
    url: &str,
    headers: &HashMap<String, String>,
    stream_type_hint: &str,
) -> StreamKind {
    let attempt = match sniff_attempt(client, url, headers, true).await {
        Ok(a) => Some(a),
        Err(()) => sniff_attempt(client, url, headers, false).await.ok(),
    };
    let Some((body_kind, content_type_kind)) = attempt else {
        return StreamKind::Unknown;
    };
    if body_kind != StreamKind::Unknown {
        return body_kind;
    }
    if let Some(kind) = content_type_kind {
        return kind;
    }
    kind_from_hint(stream_type_hint)
}

fn id_matches(value: &serde_json::Value, wanted: &str) -> bool {
    match value.get("id") {
        Some(serde_json::Value::String(s)) => s == wanted,
        Some(serde_json::Value::Number(n)) => n.to_string() == wanted,
        _ => false,
    }
}

/// What a resolve command returns to the frontend. `proxy_url` is the
/// loopback token URL only — the resolved URL never leaves Rust.
/// `drm` carries the ClearKey material parsed out of the resolved URL
/// so the player can feed it to EME;
/// it is absent for clear streams, whose shape is unchanged.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolveResult {
    pub proxy_url: String,
    pub title: String,
    pub stream_type: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drm: Option<DrmInfo>,
}

async fn register_resolved(
    state: &crate::AppState,
    url: String,
    headers: HashMap<String, String>,
    kind: StreamKind,
    title: String,
    stream_type: String,
    drm: Option<DrmInfo>,
) -> ResolveResult {
    let (proxy_url, _token) =
        hls::register_session(&state.proxy, url, headers, kind.clone(), drm.clone());
    ResolveResult {
        proxy_url,
        title,
        stream_type,
        kind: kind.as_str().to_string(),
        drm,
    }
}

// ---------------------------------------------------------------------------
// Last-good stream links (see last_good.rs)
// ---------------------------------------------------------------------------
//
// Every successful playback resolve saves its link under a
// namespaced key; every failed one (feed gone, token removed or
// emptied upstream, resolve chain error, Durbar server dropped)
// falls back to the saved link for that channel/match. Keys:
// `vertex:event:<event>:<stream>`, `vertex:channel:<id>:<index>`,
// `vertex:playlist:<id>:<index>`, `vertex:highlight:<id>`,
// `durbar:event:<event>:<stream>`, `durbar:channel:<id>:<index>`.

/// Persist a just-resolved link (cleaned URL + headers + DRM) as
/// the last-good copy for `key`. The new link leads; an older
/// different link is kept behind it (never-delete).
fn save_last_good(
    state: &crate::AppState,
    key: &str,
    url: &str,
    headers: &HashMap<String, String>,
    title: &str,
    stream_type: &str,
    drm: &Option<DrmInfo>,
) {
    crate::last_good::save_stream(
        &state.cache_dir,
        key,
        crate::last_good::StreamEntry {
            url: url.to_string(),
            headers: headers.clone(),
            title: title.to_string(),
            stream_type: stream_type.to_string(),
            drm: drm.as_ref().and_then(|d| serde_json::to_value(d).ok()),
            saved_at: crate::last_good::now_secs(),
        },
    );
}

/// Save the link as last-good, then register it with the proxy —
/// the single exit every successful playback resolve takes.
async fn register_and_save(
    state: &crate::AppState,
    key: &str,
    url: String,
    headers: HashMap<String, String>,
    kind: StreamKind,
    title: String,
    stream_type: String,
    drm: Option<DrmInfo>,
) -> ResolveResult {
    save_last_good(state, key, &url, &headers, &title, &stream_type, &drm);
    register_resolved(state, url, headers, kind, title, stream_type, drm).await
}

/// A fresh resolve failed: play the saved last-good link for the
/// first of `keys` that has one, through the same sniff + proxy
/// registration as a fresh resolve (the frontend still only sees
/// the proxy token URL). With nothing saved, the original error
/// surfaces unchanged.
async fn last_good_result(
    state: &crate::AppState,
    keys: &[String],
    err: String,
) -> Result<ResolveResult, String> {
    // Newest saved link first, then each superseded `#lastgood`
    // link behind it (never-delete chain).
    let mut candidates: Vec<crate::last_good::StreamEntry> = Vec::new();
    for key in keys {
        candidates.extend(crate::last_good::load_stream_variants(
            &state.cache_dir,
            key,
        ));
    }
    for entry in candidates {
        {
            let entry = entry;
            eprintln!("[vertex] resolve failed, playing last-good stream link");
            let drm = entry
                .drm
                .as_ref()
                .and_then(|d| serde_json::from_value::<DrmInfo>(d.clone()).ok());
            let stream_type = if entry.stream_type.is_empty() {
                "hls".to_string()
            } else {
                entry.stream_type.clone()
            };
            let kind = sniff_kind(
                &state.api.client(),
                &entry.url,
                &entry.headers,
                &stream_type,
            )
            .await;
            return Ok(register_resolved(
                state,
                entry.url,
                entry.headers,
                kind,
                entry.title,
                stream_type,
                drm,
            )
            .await);
        }
    }
    Err(err)
}

// ---------------------------------------------------------------------------
// Detached resolves (latency probes, highlight downloads)
// ---------------------------------------------------------------------------
//
// These reuse the resolve chain without registering a loopback
// proxy session and without holding the shared resolver lock across
// the network: the caller clones a `ResolverState` snapshot (device
// ids, cached pass) under a brief lock and hands it over by value.
// Pass/good-host updates learned during a detached resolve are not
// written back; the latency batch instead prefetches ONE fresh pass
// into the snapshot before cloning it per probe (see
// `prepare_latency_snapshot`), and `net.rs` writes that pass back
// to the shared state so playback reuses it too.

/// Resolve one token to a playable URL + its request headers on a
/// detached resolver snapshot (see the section docs). DRM material
/// is stripped from the URL exactly as the playback path does. The
/// URL and headers stay in Rust memory and are never logged; the
/// health probe in `net.rs` needs the headers so its manifest check
/// is player-equivalent (header-gated hosts answer it exactly as
/// they would answer playback).
pub(crate) async fn resolve_token_detached(
    client: &reqwest::Client,
    cfg: &RuntimeConfig,
    mut snapshot: ResolverState,
    token: &str,
) -> Result<(String, HashMap<String, String>), String> {
    // Only when the snapshot does not already carry keys: a latency
    // batch refreshes once up front (see
    // `refresh_snapshot_dynamic_keys`) instead of per probe.
    if snapshot.dynamic_keys.is_none() {
        maybe_refresh_dynamic_keys(client, cfg, &mut snapshot).await;
    }
    let (url, headers) = resolve_token_to_url(client, cfg, &mut snapshot, token).await?;
    let (url, _drm) = extract_drm(&url);
    Ok((url, headers))
}

/// Prepare a detached snapshot once, before it is cloned per
/// latency probe: strip the bulky in-memory caches (parsed M3U
/// lists, securelive results) a probe snapshot does not need —
/// cloning those per probe would dwarf the probe itself — refresh
/// dynamic keys when needed, and prefetch ONE fresh tv_link pass
/// shared by the whole batch. Without the shared pass every probe
/// whose snapshot pass was stale (or absent) fetched its own pass
/// concurrently and saturated tv_link; with it, probes only pay
/// the `open` leg, and a 401 mid-batch is the only path back to a
/// per-probe pass fetch. The prefetch is time-boxed and best
/// effort: on failure the snapshot keeps whatever pass it had and
/// probes fall back to cached-first resolve as usual.
pub(crate) async fn prepare_latency_snapshot(
    client: &reqwest::Client,
    cfg: &RuntimeConfig,
    snapshot: &mut ResolverState,
) {
    snapshot.m3u_cache.clear();
    snapshot.securelive_cache.clear();
    if snapshot.dynamic_keys.is_none() {
        maybe_refresh_dynamic_keys(client, cfg, snapshot).await;
    }
    let _ = tokio::time::timeout(
        std::time::Duration::from_secs(6),
        tv_link_pass(client, cfg, snapshot, false),
    )
    .await;
}

/// Every stream token for a channel in the merged channels feed,
/// in feed order: `Some(token)` per token-bearing stream, `None`
/// for a stream listed without one (the feed-known offline case —
/// no probe is needed or made for it). Token precedence per stream
/// (`stream_url` before `stream_url_n`) matches
/// `find_category_channel_stream`, so index `i` here is the same
/// stream the player resolves as index `i`. `None` when the
/// channel is not in the feed at all.
fn find_category_channel_streams(
    feed: &serde_json::Value,
    channel_id: &str,
) -> Option<Vec<Option<String>>> {
    let source = feed.get("data").unwrap_or(feed);
    let categories = source.get("categories")?.as_array()?;
    for cat in categories {
        let Some(channels) = cat.get("channels").and_then(|v| v.as_array()) else {
            continue;
        };
        for ch in channels {
            if !id_matches(ch, channel_id) {
                continue;
            }
            let streams = ch.get("streams")?.as_array()?;
            return Some(
                streams
                    .iter()
                    .map(|stream| {
                        stream
                            .get("stream_url")
                            .and_then(|v| v.as_str())
                            .filter(|t| !t.trim().is_empty())
                            .map(|t| t.to_string())
                            .or_else(|| {
                                stream
                                    .get("stream_url_n")
                                    .and_then(|v| v.as_str())
                                    .filter(|t| !t.trim().is_empty())
                                    .map(|t| t.to_string())
                            })
                    })
                    .collect(),
            );
        }
    }
    None
}

/// Batch input for `net::channel_latency`: every stream token per
/// requested channel (channels absent from the feed are simply
/// absent from the map) plus the runtime config, from one
/// merged-feed load. The merged feed already carries the mirror's
/// tokens, so — unlike `resolve_channel` — no extra mirror fetch
/// is made per miss; a health badge is not worth a feed refetch.
pub(crate) async fn channel_streams_and_config(
    state: &crate::AppState,
    channel_ids: &[String],
) -> Result<(HashMap<String, Vec<Option<String>>>, RuntimeConfig), String> {
    let client = state.api.client();
    // Feed and config load concurrently: on a cold launch the
    // config is not cached yet, and loading it after the feed
    // gated every latency chip behind two sequential CDN fetches.
    let (feed, cfg) = tokio::join!(
        crate::feeds::load_merged_channels_feed(&client, &state.cache_dir, false),
        load_runtime_config(&client, &state.cache_dir),
    );
    let (feed, _stale) = feed?;
    let mut streams = HashMap::new();
    for id in channel_ids {
        if let Some(list) = find_category_channel_streams(&feed, id) {
            streams.insert(id.clone(), list);
        }
    }
    Ok((streams, cfg))
}

/// One highlight's token + display title from the highlights feed.
/// Highlight entries carry no `title`; it is built from the teams.
fn find_highlight(feed: &serde_json::Value, highlight_id: &str) -> Option<(String, String)> {
    let source = feed.get("data").unwrap_or(feed);
    let highlights = source.get("highlights")?.as_array()?;
    let item = highlights.iter().find(|h| id_matches(h, highlight_id))?;
    let first_of = |key: &str| -> Option<String> {
        item.get(key)
            .and_then(|v| v.as_array())
            .and_then(|a| a.first())
            .and_then(|v| v.as_str())
            .filter(|t| !t.trim().is_empty())
            .map(|t| t.to_string())
    };
    let token = item
        .get("video_url")
        .and_then(|v| v.as_str())
        .filter(|t| !t.trim().is_empty())
        .map(|t| t.to_string())
        .or_else(|| first_of("video_urls"))
        .or_else(|| {
            item.get("video_url_n")
                .and_then(|v| v.as_str())
                .filter(|t| !t.trim().is_empty())
                .map(|t| t.to_string())
        })
        .or_else(|| first_of("video_urls_n"))?;
    let team_name = |key: &str| {
        item.get(key)
            .and_then(|t| t.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string()
    };
    let t1 = team_name("team1");
    let t2 = team_name("team2");
    let title = if !t1.is_empty() && !t2.is_empty() {
        format!("{t1} vs {t2}")
    } else {
        first_of("video_titles").unwrap_or_default()
    };
    Some((token, title))
}

/// Resolve one highlight to its playable URL + headers for the
/// downloader (`highlight::download_highlight`): same feed lookup
/// and resolve chain as `resolve_highlight`, on a detached resolver
/// snapshot, without registering a proxy session. The URL and
/// headers are never logged; a successful resolve refreshes the
/// last-good link and a failed one falls back to it, exactly like
/// playback.
pub(crate) async fn resolve_highlight_url_detached(
    state: &crate::AppState,
    highlight_id: &str,
) -> Result<(String, HashMap<String, String>), String> {
    let key = format!("vertex:highlight:{highlight_id}");
    let attempt = async {
        let client = state.api.client();
        let feed = load_highlights_feed(&client, &state.cache_dir, false).await?;
        let (token, title) = find_highlight(&feed, highlight_id)
            .ok_or_else(|| format!("no highlight with a video token for id {highlight_id}"))?;
        let cfg = load_runtime_config(&client, &state.cache_dir).await;
        let mut snapshot = { state.resolver.lock().await.clone() };
        maybe_refresh_dynamic_keys(&client, &cfg, &mut snapshot).await;
        let (url, headers) = resolve_token_to_url(&client, &cfg, &mut snapshot, &token).await?;
        let (url, drm) = extract_drm(&url);
        save_last_good(state, &key, &url, &headers, &title, "mp4", &drm);
        Ok::<_, String>((url, headers))
    }
    .await;
    match attempt {
        Ok(pair) => Ok(pair),
        Err(e) => match crate::last_good::load_stream(&state.cache_dir, &key) {
            Some(entry) => Ok((entry.url, entry.headers)),
            None => Err(e),
        },
    }
}

// ---------------------------------------------------------------------------
// Tauri commands
// ---------------------------------------------------------------------------

/// Look one stream token up in a live feed by (event_id, stream_id).
/// Returns (token, title, stream_type). A stream listed without a
/// token (empty `stream_url` / `stream_url_n`) is skipped, not
/// returned — the caller may then try the mirror feed.
fn find_event_stream(
    feed: &serde_json::Value,
    event_id: &str,
    stream_id: &str,
) -> Option<(String, String, String)> {
    for section in ["live", "upcoming", "ended"] {
        if let Some(events) = feed.get(section).and_then(|v| v.as_array()) {
            for ev in events {
                if !id_matches(ev, event_id) {
                    continue;
                }
                if let Some(streams) = ev.get("streams").and_then(|v| v.as_array()) {
                    for s in streams {
                        if id_matches(s, stream_id) {
                            let token = s
                                .get("stream_url")
                                .and_then(|v| v.as_str())
                                .filter(|t| !t.trim().is_empty())
                                .map(|t| t.to_string())
                                .or_else(|| {
                                    s.get("stream_url_n")
                                        .and_then(|v| v.as_str())
                                        .filter(|t| !t.trim().is_empty())
                                        .map(|t| t.to_string())
                                });
                            let title = s
                                .get("title")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            let stream_type = s
                                .get("stream_type")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string();
                            if let Some(t) = token {
                                return Some((t, title, stream_type));
                            }
                        }
                    }
                }
            }
        }
    }
    None
}

/// Resolve one Durbar server (found via `durbar.rs`) to a loopback
/// proxy URL, through the same registration as Vertex streams. The
/// server URL stays in Rust memory; its Referer/User-Agent/Origin
/// headers ride the proxy session, a ClearKey pair from the API
/// fields (validated hex32 in `durbar.rs`) becomes the `DrmInfo`,
/// and a DRM block embedded in the URL itself is also parsed out
/// via `extract_drm` (the explicit API pair wins when both exist).
/// `stream_type` keeps the frontend-facing type (`hls`/`dash`/
/// `direct`); `kind` is the sniffed engine kind, with the direct
/// URL extension refining the sniff hint.
async fn resolve_durbar_found(
    state: &crate::AppState,
    found: crate::durbar::FoundServer,
    last_good_key: &str,
) -> Result<ResolveResult, String> {
    let server = found.server;
    if !server.has_url() {
        // Covers both an empty URL and the non-URL placeholder some
        // direct-type servers carry: neither is playable, and the
        // placeholder value itself is never echoed back.
        return Err("Durbar Sportz server has no playable http(s) stream URL".to_string());
    }
    let headers = server.headers();
    let stream_type = server.stream_type();
    let hint = server.resolve_hint();
    let (url, drm_from_url) = extract_drm(server.url.trim());
    let drm = server
        .clearkey_pair()
        .map(|(kid, key)| DrmInfo {
            scheme: "clearkey".to_string(),
            keys: vec![DrmKeyPair { kid, key }],
        })
        .or(drm_from_url);
    let kind = sniff_kind(&state.api.client(), &url, &headers, &hint).await;
    Ok(register_and_save(
        state,
        last_good_key,
        url,
        headers,
        kind,
        found.title,
        stream_type,
        drm,
    )
    .await)
}

/// Whether a resolve call targets Durbar: an explicit
/// `source: "durbar"`, or — when the frontend omits `source` — a
/// `durbar:`-prefixed id (those ids only ever come from the Durbar
/// lists, so they cannot collide with Vertex ids).
fn resolve_is_durbar(source: Option<&str>, id: &str) -> Result<bool, String> {
    if source.is_some() {
        return crate::durbar::source_is_durbar(source);
    }
    Ok(id.starts_with(crate::durbar::ID_PREFIX))
}

/// Resolve one event stream to a loopback proxy URL. Tokens are looked
/// up from the merged live feed (primary + mirror, same feed the list
/// came from) by (event_id, stream_id) — the frontend never sees them.
/// The direct mirror fetch stays as a safety net for a stream the
/// merged feed somehow missed. Any failure (feed gone, token
/// removed/emptied upstream, resolve chain error, Durbar server
/// dropped) falls back to the last-good link saved for this
/// event stream, when one exists.
#[tauri::command]
pub async fn resolve_stream(
    state: State<'_, crate::AppState>,
    event_id: String,
    stream_id: String,
    source: Option<String>,
) -> Result<ResolveResult, String> {
    let durbar = resolve_is_durbar(source.as_deref(), &event_id)?;
    let key = if durbar {
        format!("durbar:event:{event_id}:{stream_id}")
    } else {
        format!("vertex:event:{event_id}:{stream_id}")
    };
    match resolve_stream_fresh(&state, &event_id, &stream_id, durbar, &key).await {
        Ok(result) => Ok(result),
        Err(e) => last_good_result(&state, &[key], e).await,
    }
}

async fn resolve_stream_fresh(
    state: &crate::AppState,
    event_id: &str,
    stream_id: &str,
    durbar: bool,
    last_good_key: &str,
) -> Result<ResolveResult, String> {
    if durbar {
        let found = crate::durbar::find_event_server(
            &state.api.client(),
            &state.cache_dir,
            event_id,
            stream_id,
        )
        .await?;
        return resolve_durbar_found(state, found, last_good_key).await;
    }
    let (_result, feed) =
        crate::feeds::load_merged_live_feeds(&state.api.client(), &state.cache_dir, false).await?;
    // The primary feed currently lists live streams without tokens;
    // the merged feed already carries the mirror's tokens, so the
    // lookup below normally succeeds on the first try.
    let found = find_event_stream(&feed, &event_id, &stream_id);
    let found = match found {
        Some(f) => Some(f),
        None => match crate::feeds::load_live_feed_mirror(&state.api.client()).await {
            Ok(mirror) => find_event_stream(&mirror, &event_id, &stream_id),
            Err(e) => {
                eprintln!("[vertex] mirror live feed fallback failed: {e}");
                None
            }
        },
    };
    let (token, title, stream_type) = found.ok_or_else(|| {
        format!("no stream token for event {event_id} stream {stream_id} (feed lists the stream without a URL or the ids do not match)")
    })?;
    let cfg = load_runtime_config(&state.api.client(), &state.cache_dir).await;
    let mut guard = state.resolver.lock().await;
    maybe_refresh_dynamic_keys(&state.api.client(), &cfg, &mut guard).await;
    let (url, headers) =
        resolve_token_to_url(&state.api.client(), &cfg, &mut guard, &token).await?;
    // A DRM block in the resolved URL is player-side: parse the key
    // material out and strip it before the sniff + proxy fetch.
    let (url, drm) = extract_drm(&url);
    let kind = sniff_kind(&state.api.client(), &url, &headers, &stream_type).await;
    save_device_state(&state.cache_dir, &guard);
    drop(guard);
    Ok(register_and_save(
        state,
        last_good_key,
        url,
        headers,
        kind,
        title,
        stream_type,
        drm,
    )
    .await)
}

/// Find a channel stream in the feed's categories
/// (`data.categories[].channels[]` or top-level `categories`), by
/// channel id + stream index. Returns (token, title, stream_type).
/// The feed's real shape is top-level; the `data` wrapper is accepted
/// too (see `get_channels`).
fn find_category_channel_stream(
    feed: &serde_json::Value,
    channel_id: &str,
    stream_index: u32,
) -> Option<(String, String, String)> {
    let source = feed.get("data").unwrap_or(feed);
    let categories = source.get("categories")?.as_array()?;
    for cat in categories {
        let channels = cat.get("channels")?.as_array()?;
        for ch in channels {
            if !id_matches(ch, channel_id) {
                continue;
            }
            let streams = ch.get("streams")?.as_array()?;
            let stream = streams.get(stream_index as usize)?;
            let token = stream
                .get("stream_url")
                .and_then(|v| v.as_str())
                .filter(|t| !t.trim().is_empty())
                .map(|t| t.to_string())
                .or_else(|| {
                    stream
                        .get("stream_url_n")
                        .and_then(|v| v.as_str())
                        .filter(|t| !t.trim().is_empty())
                        .map(|t| t.to_string())
                })?;
            let channel_name = ch
                .get("name")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let stream_title = stream
                .get("title")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let title = if channel_name.is_empty() {
                stream_title
            } else {
                channel_name
            };
            let stream_type = stream
                .get("stream_type")
                .and_then(|v| v.as_str())
                .unwrap_or("hls")
                .to_string();
            return Some((token, title, stream_type));
        }
    }
    None
}

/// Resolve one channel to a loopback proxy URL.
///
/// Primary path: `channel_id` is a channel id from `get_channels()`
/// (`data.categories[].channels[]`) and `stream_index` is the 0-based
/// index into that channel's `streams` array — the token runs the same
/// resolve chain as event streams. Fallback: `channel_id` is a playlist
/// id and `stream_index` is the 0-based channel index inside that
/// playlist's M3U (the playlist's `m3u_url` is decrypted/fetched
/// server-side and parsed in Rust memory — the frontend never sees the
/// M3U or its URLs). If a channel entry carries a plain HLS URL it is
/// proxied directly; if it carries an encrypted token the same chain
/// runs. Any failure falls back to the last-good link saved for
/// this channel (category or playlist key), when one exists.
#[tauri::command]
pub async fn resolve_channel(
    state: State<'_, crate::AppState>,
    channel_id: String,
    stream_index: u32,
    source: Option<String>,
) -> Result<ResolveResult, String> {
    let durbar = resolve_is_durbar(source.as_deref(), &channel_id)?;
    let keys = if durbar {
        vec![format!("durbar:channel:{channel_id}:{stream_index}")]
    } else {
        vec![
            format!("vertex:channel:{channel_id}:{stream_index}"),
            format!("vertex:playlist:{channel_id}:{stream_index}"),
        ]
    };
    match resolve_channel_fresh(&state, &channel_id, stream_index, durbar).await {
        Ok(result) => Ok(result),
        Err(e) => last_good_result(&state, &keys, e).await,
    }
}

async fn resolve_channel_fresh(
    state: &crate::AppState,
    channel_id: &str,
    stream_index: u32,
    durbar: bool,
) -> Result<ResolveResult, String> {
    if durbar {
        let key = format!("durbar:channel:{channel_id}:{stream_index}");
        let found = crate::durbar::find_channel_server(
            &state.api.client(),
            &state.cache_dir,
            channel_id,
            stream_index,
        )
        .await?;
        return resolve_durbar_found(state, found, &key).await;
    }
    let (feed, _stale) =
        crate::feeds::load_merged_channels_feed(&state.api.client(), &state.cache_dir, false)
            .await?;
    // 1. Category channel (the normal path). The merged feed already
    // carries the mirror's tokens for the primary's tokenless channel
    // streams, so the lookup below normally succeeds on the first try.
    let mut found = find_category_channel_stream(&feed, channel_id, stream_index);
    if found.is_none() {
        if let Ok(mirror) = crate::feeds::load_channels_feed_mirror(&state.api.client()).await {
            found = find_category_channel_stream(&mirror, channel_id, stream_index);
        }
    }
    if let Some((token, title, stream_type)) = found {
        let cfg = load_runtime_config(&state.api.client(), &state.cache_dir).await;
        let mut guard = state.resolver.lock().await;
        maybe_refresh_dynamic_keys(&state.api.client(), &cfg, &mut guard).await;
        let (url, headers) =
            resolve_token_to_url(&state.api.client(), &cfg, &mut guard, &token).await?;
        // A DRM block in the resolved URL is player-side: parse the key
        // material out and strip it before the sniff + proxy fetch.
        let (url, drm) = extract_drm(&url);
        let kind = sniff_kind(&state.api.client(), &url, &headers, &stream_type).await;
        save_device_state(&state.cache_dir, &guard);
        drop(guard);
        return Ok(register_and_save(
            state,
            &format!("vertex:channel:{channel_id}:{stream_index}"),
            url,
            headers,
            kind,
            title,
            stream_type,
            drm,
        )
        .await);
    }
    // 2. Playlist / M3U fallback.
    let source = feed.get("data").unwrap_or(&feed);
    let playlists = source
        .get("playlists")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let playlist = playlists
        .iter()
        .find(|p| id_matches(p, channel_id))
        .ok_or_else(|| format!("no channel or playlist with id {channel_id}"))?;
    let token = playlist
        .get("m3u_url")
        .and_then(|v| v.as_str())
        .filter(|t| !t.trim().is_empty())
        .map(|t| t.to_string())
        .or_else(|| {
            playlist
                .get("m3u_url_n")
                .and_then(|v| v.as_str())
                .filter(|t| !t.trim().is_empty())
                .map(|t| t.to_string())
        })
        .ok_or_else(|| format!("playlist {channel_id} has no m3u token"))?;
    let playlist_name = playlist
        .get("name")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_string();
    let cfg = load_runtime_config(&state.api.client(), &state.cache_dir).await;
    let mut guard = state.resolver.lock().await;
    maybe_refresh_dynamic_keys(&state.api.client(), &cfg, &mut guard).await;
    // Parsed M3U, cached in memory for one hour. (The played
    // channel's link is saved encrypted as last-good below; the
    // whole list is not persisted.)
    let channels = match guard.m3u_cache.get(channel_id) {
        Some((list, fetched_at)) if now_secs().saturating_sub(*fetched_at) < 3600 => list.clone(),
        _ => {
            let (m3u_url, headers) =
                resolve_token_to_url(&state.api.client(), &cfg, &mut guard, &token).await?;
            let mut req = state.api.client().get(&m3u_url);
            for (k, v) in &headers {
                req = req.header(k.as_str(), v.as_str());
            }
            // Errors are classified, never forwarded: reqwest's
            // Display embeds the resolved playlist URL.
            let text = req
                .send()
                .await
                .map_err(|e| {
                    format!(
                        "playlist fetch failed ({})",
                        if e.is_timeout() {
                            "timed out"
                        } else {
                            "request failed"
                        }
                    )
                })?
                .text()
                .await
                .map_err(|_| "playlist read failed".to_string())?;
            let list = parse_m3u(&text);
            if list.is_empty() {
                return Err(format!("playlist {channel_id} parsed to no channels"));
            }
            guard
                .m3u_cache
                .insert(channel_id.to_string(), (list.clone(), now_secs()));
            list
        }
    };
    let channel = channels
        .get(stream_index as usize)
        .ok_or_else(|| {
            format!(
                "playlist {channel_id} has {} channels, index {stream_index} is out of range",
                channels.len()
            )
        })?
        .clone();
    save_device_state(&state.cache_dir, &guard);
    let channel_url = channel.url.clone();
    let title = if channel.name.is_empty() {
        playlist_name
    } else {
        channel.name.clone()
    };
    drop(guard);
    // The channel entry itself: plain URL -> proxy directly, token -> chain.
    let (url, headers) = if channel_url.to_ascii_lowercase().starts_with("http") {
        (channel_url, HashMap::new())
    } else if channel_url.trim().is_empty() {
        return Err(format!(
            "channel {stream_index} in playlist {channel_id} has no URL"
        ));
    } else {
        let mut guard = state.resolver.lock().await;
        let r = resolve_token_to_url(&state.api.client(), &cfg, &mut guard, &channel_url).await;
        save_device_state(&state.cache_dir, &guard);
        drop(guard);
        r?
    };
    // A DRM block in the channel URL is player-side: parse the key
    // material out and strip it before the sniff + proxy fetch.
    let (url, drm) = extract_drm(&url);
    let kind = sniff_kind(&state.api.client(), &url, &headers, "hls").await;
    Ok(register_and_save(
        state,
        &format!("vertex:playlist:{channel_id}:{stream_index}"),
        url,
        headers,
        kind,
        title,
        "hls".to_string(),
        drm,
    )
    .await)
}

/// Resolve one highlight to a loopback proxy URL. (Additive command —
/// the contract has no highlight resolve; highlights carry `video_url`
/// tokens and would otherwise be unplayable.) `highlight_id` is the
/// highlight's id from `get_highlights()`.
///
/// A downloaded highlight (see `highlight.rs`) plays from local disk
/// through the proxy's `/file` route — no token resolve, no upstream
/// fetch, Range served locally — and stays playable even if the feed
/// no longer lists it or cannot be fetched. Otherwise the token
/// resolves and streams exactly as before.
#[tauri::command]
pub async fn resolve_highlight(
    state: State<'_, crate::AppState>,
    highlight_id: String,
) -> Result<ResolveResult, String> {
    match resolve_highlight_fresh(&state, &highlight_id).await {
        Ok(result) => Ok(result),
        Err(e) => last_good_result(&state, &[format!("vertex:highlight:{highlight_id}")], e).await,
    }
}

async fn resolve_highlight_fresh(
    state: &crate::AppState,
    highlight_id: &str,
) -> Result<ResolveResult, String> {
    let cached = crate::highlight::cached_highlight_path(&state.cache_dir, highlight_id);
    let feed = load_highlights_feed(&state.api.client(), &state.cache_dir, false).await;
    let found = match &feed {
        Ok(feed) => find_highlight(feed, highlight_id),
        Err(_) => None,
    };
    if let Some(path) = cached {
        // Local playback. Title from the feed when it has the item;
        // a downloaded highlight outlives its feed entry.
        crate::highlight::touch_highlight(&path);
        let title = found.map(|(_, title)| title).unwrap_or_default();
        let (proxy_url, _token) = hls::register_file_session(&state.proxy, path);
        return Ok(ResolveResult {
            proxy_url,
            title,
            stream_type: "mp4".to_string(),
            kind: StreamKind::Mp4.as_str().to_string(),
            drm: None,
        });
    }
    // Not downloaded: the feed (and the token in it) is required.
    let _feed = feed?;
    let (token, title) =
        found.ok_or_else(|| format!("no highlight with a video token for id {highlight_id}"))?;
    let cfg = load_runtime_config(&state.api.client(), &state.cache_dir).await;
    let mut guard = state.resolver.lock().await;
    maybe_refresh_dynamic_keys(&state.api.client(), &cfg, &mut guard).await;
    let (url, headers) =
        resolve_token_to_url(&state.api.client(), &cfg, &mut guard, &token).await?;
    // A DRM block in the resolved URL is player-side: parse the key
    // material out and strip it before the sniff + proxy fetch.
    let (url, drm) = extract_drm(&url);
    let kind = sniff_kind(&state.api.client(), &url, &headers, "mp4").await;
    save_device_state(&state.cache_dir, &guard);
    drop(guard);
    Ok(register_and_save(
        state,
        &format!("vertex:highlight:{highlight_id}"),
        url,
        headers,
        kind,
        title,
        "mp4".to_string(),
        drm,
    )
    .await)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixed fixture: the plaintext `iptv://sky:42` encrypted with
    /// key = SHA-256 of the safe part, IV = bytes 0..16, AES-256-CBC.
    const TOKEN_BLOB: &str = "AAECAwQFBgcICQoLDA0OD/pGyhx67q1wKF5mHrZgycI=";
    /// Fixed fixture: `dynamic-part-abc` AES-256-GCM under
    /// SHA-256("STAT" || "PART"), nonce 12 zero bytes.
    const GCM_BLOB: &str = "AAAAAAAAAAAAAAAA0GC6mdcLTt71cxgOuDDstdL1sOMfvxTva29Gh/Mi0A0=";

    #[test]
    fn token_decrypt_fixture_with_safe_part() {
        let plain = decrypt_token_with_parts(TOKEN_BLOB, SAFE_PART, &[])
            .expect("safe part alone decrypts the fixture");
        assert_eq!(plain, "iptv://sky:42");
        // Wrong safe part must not decrypt.
        assert!(decrypt_token_with_parts(TOKEN_BLOB, "wrongpart", &[]).is_none());
        // Extra dynamic parts do not disturb the safe-alone candidate,
        // which is always tried first.
        assert_eq!(
            decrypt_token_with_parts(TOKEN_BLOB, SAFE_PART, &["somepart".to_string()]),
            Some("iptv://sky:42".to_string())
        );
        // Legacy base64-reverse fallback: build the legacy encoding
        // (reverse(b64(plain)) then b64) and check it decodes.
        let legacy = {
            let inner = B64.encode(b"http://example.invalid/live.mp4");
            let reversed: String = inner.chars().rev().collect();
            B64.encode(reversed.as_bytes())
        };
        assert_eq!(
            decrypt_token_with_parts(&legacy, SAFE_PART, &[]).as_deref(),
            Some("http://example.invalid/live.mp4")
        );
    }

    #[test]
    fn hmac_signing_format_matches_independent_vectors() {
        // Vectors computed with Python's hmac (independent implementation).
        assert_eq!(
            iptv_signature("/api/iptv_resolve.php?provider=sky&cid=42", "1764600000"),
            "F3UzhfhZzSCHJjzJ7s11NIuJLIFiXQpUp7X/CEibmIw="
        );
        assert_eq!(
            securelive_signature("/live/resolve?ch=TESTCH", "1764600000"),
            "BKZSrlvPD3k96qeNuUG9G3AKhm44IPKy6b/mWPVo1E0="
        );
        // Base64 is standard, padded, no line wrapping.
        let sig = hmac_sha256_b64(b"k", b"m");
        assert_eq!(sig.len(), 44);
        assert!(sig.ends_with('='));
        assert!(!sig.contains('\n'));
    }

    #[test]
    fn kphp_signature_and_body_shape() {
        let body = kphp_body();
        let parsed: serde_json::Value = serde_json::from_str(&body).expect("body is JSON");
        assert_eq!(parsed.get("app_key").and_then(|v| v.as_str()), Some("001"));
        assert_eq!(parsed.get("cfg_version").and_then(|v| v.as_i64()), Some(2));
        assert_eq!(
            parsed
                .get("keys")
                .and_then(|v| v.as_array())
                .map(|a| a.len()),
            Some(7)
        );
        // Signature: HMAC key = body bytes, msg = static || nonce || install id.
        let static_key = [7u8; 32];
        let nonce = [3u8; 16];
        let sig = kphp_signature(&static_key, &nonce, "install-1", &body);
        let mut msg = Vec::new();
        msg.extend_from_slice(&static_key);
        msg.extend_from_slice(&nonce);
        msg.extend_from_slice(b"install-1");
        assert_eq!(sig, hmac_sha256_b64(body.as_bytes(), &msg));
        // The same construction must be reproducible by hand.
        let expected = hmac_sha256_b64(body.as_bytes(), &msg);
        assert_eq!(sig, expected);
    }

    #[test]
    fn kphp_response_parsing_with_fixture() {
        // GCM fixture decrypts under SHA-256("STAT" || "PART").
        let body = serde_json::json!({
            "ok": true,
            "keys": {"enc_dynamic_part": GCM_BLOB, "api_base_url": GCM_BLOB}
        })
        .to_string();
        let keys = parse_kphp_response(&body, b"STAT", "PART").expect("parses");
        assert_eq!(
            keys.get("enc_dynamic_part").map(|s| s.as_str()),
            Some("dynamic-part-abc")
        );
        assert_eq!(
            keys.get("api_base_url").map(|s| s.as_str()),
            Some("dynamic-part-abc")
        );
        // ok=false is an error naming the step.
        let bad = serde_json::json!({"ok": false, "error": "bad sig"}).to_string();
        assert!(parse_kphp_response(&bad, b"STAT", "PART").is_err());
        // All keys undecryptable is an error.
        let badkeys = serde_json::json!({"ok": true, "keys": {"x": "AAAA"}}).to_string();
        assert!(parse_kphp_response(&badkeys, b"STAT", "PART").is_err());
    }

    #[test]
    fn iptv_response_parsing_with_fixture() {
        let body = serde_json::json!({
            "url": "https://example.invalid/stream.m3u8",
            "headers": {"Referer": "https://example.invalid/", "User-Agent": "UA/1"},
            "expires_at": 1764603600
        })
        .to_string();
        let r = parse_iptv_response(&body, "sky", 42).expect("parses");
        assert_eq!(r.url, "https://example.invalid/stream.m3u8");
        assert_eq!(
            r.headers.get("Referer").map(|s| s.as_str()),
            Some("https://example.invalid/")
        );
        assert_eq!(r.expires_at, Some(1764603600));
        // Error field -> error naming the step.
        let err = serde_json::json!({"error": "unknown provider"}).to_string();
        assert!(parse_iptv_response(&err, "sky", 42).is_err());
        // Empty url -> error naming provider:cid.
        let empty = serde_json::json!({"url": ""}).to_string();
        let e = parse_iptv_response(&empty, "sky", 42).unwrap_err();
        assert!(e.contains("sky:42"), "{e}");
        // Missing expires_at is fine (None).
        let noexp = serde_json::json!({"url": "https://example.invalid/x"}).to_string();
        assert!(parse_iptv_response(&noexp, "p", 1)
            .expect("parses")
            .expires_at
            .is_none());
    }

    #[test]
    fn securelive_and_okru_response_parsing() {
        let hls =
            serde_json::json!({"type": "hls", "url": "https://example.invalid/l.m3u8"}).to_string();
        assert_eq!(
            parse_securelive_response(&hls).expect("hls parses"),
            Some(("https://example.invalid/l.m3u8".to_string(), None))
        );
        let okru = serde_json::json!({"type": "okru", "mid": "12345"}).to_string();
        assert_eq!(
            parse_securelive_response(&okru).expect("okru parses"),
            Some((String::new(), Some("12345".to_string())))
        );
        let bad = serde_json::json!({"type": "unknown"}).to_string();
        assert!(parse_securelive_response(&bad).is_err());
        let okru_body =
            serde_json::json!({"hlsMasterPlaylistUrl": "https://example.invalid/o.m3u8"})
                .to_string();
        assert_eq!(
            parse_okru_response(&okru_body).expect("okru url parses"),
            "https://example.invalid/o.m3u8"
        );
        let fallback =
            serde_json::json!({"hlsPlaybackMasterPlaylistUrl": "https://example.invalid/p.m3u8"})
                .to_string();
        assert_eq!(
            parse_okru_response(&fallback).expect("fallback parses"),
            "https://example.invalid/p.m3u8"
        );
        assert!(parse_okru_response(r#"{"videos": []}"#).is_err());
    }

    #[test]
    fn tv_link_open_parsing() {
        let ok =
            serde_json::json!({"ok": true, "url": "https://example.invalid/s.mpd"}).to_string();
        assert_eq!(
            parse_tv_link_open(&ok).expect("parses"),
            "https://example.invalid/s.mpd"
        );
        let bad = serde_json::json!({"ok": false, "error": "bad pass"}).to_string();
        assert!(parse_tv_link_open(&bad).is_err());
        let empty = serde_json::json!({"ok": true, "url": ""}).to_string();
        assert!(parse_tv_link_open(&empty).is_err());
    }

    #[test]
    fn tv_link_cannot_open_is_never_retried() {
        // Token verdicts: no transport retry, no fresh-pass retry.
        assert!(tv_link_cannot_open(
            "tv_link open HTTP 422 Unprocessable Entity"
        ));
        assert!(tv_link_cannot_open(
            "tv_link open returned ok=false: cannot_open"
        ));
        // Pass/transport failures stay retryable paths.
        assert!(!tv_link_cannot_open("tv_link open: 401 (pass expired)"));
        assert!(!tv_link_cannot_open("tv_link open request failed: reset"));
        assert!(!tv_link_cannot_open("tv_link open HTTP 503"));
    }

    #[test]
    fn drm_url_extraction() {
        // Synthetic fixtures only (fake hex kid/key, fake host).
        let kid = "0123456789abcdef0123456789abcdef";
        let key = "fedcba9876543210fedcba9876543210";
        let pair = DrmKeyPair {
            kid: kid.to_string(),
            key: key.to_string(),
        };
        // Observed form: the query IS the `|...` block (`|` = %7C),
        // plus an unrelated User-Agent param that must survive.
        let url = format!(
            "https://example.invalid/live/manifest.mpd?%7CdrmScheme=clearkey&drmLicense={kid}:{key}&User-Agent=Chrome%2F120"
        );
        let (clean, drm) = extract_drm(&url);
        assert_eq!(
            clean,
            "https://example.invalid/live/manifest.mpd?User-Agent=Chrome%2F120"
        );
        assert_eq!(
            drm,
            Some(DrmInfo {
                scheme: "clearkey".to_string(),
                keys: vec![pair.clone()],
            })
        );
        // No DRM params: untouched, None.
        let plain = "https://example.invalid/live/manifest.mpd?token=abc&x=1";
        assert_eq!(extract_drm(plain), (plain.to_string(), None));
        // Widevine: scheme recorded, no keys, params stripped.
        let wv = "https://example.invalid/live/manifest.mpd?%7CdrmScheme=widevine&drmLicense=https%3A%2F%2Fexample.invalid%2Flicense";
        let (clean, drm) = extract_drm(wv);
        assert_eq!(clean, "https://example.invalid/live/manifest.mpd");
        assert_eq!(
            drm,
            Some(DrmInfo {
                scheme: "widevine".to_string(),
                keys: vec![],
            })
        );
        // Bare `|...` suffix on a URL with no query string.
        let bare = format!(
            "https://example.invalid/live/manifest.mpd|drmScheme=clearkey&drmLicense={kid}:{key}"
        );
        let (clean, drm) = extract_drm(&bare);
        assert_eq!(clean, "https://example.invalid/live/manifest.mpd");
        assert_eq!(
            drm,
            Some(DrmInfo {
                scheme: "clearkey".to_string(),
                keys: vec![pair.clone()],
            })
        );
        // `|` embedded in a param value.
        let emb = format!(
            "https://example.invalid/live/manifest.mpd?token=abc%7CdrmScheme=clearkey&drmLicense={kid}:{key}"
        );
        let (clean, drm) = extract_drm(&emb);
        assert_eq!(clean, "https://example.invalid/live/manifest.mpd?token=abc");
        assert_eq!(drm.as_ref().map(|d| d.keys.len()), Some(1));
        // A `|` in an unrelated value, with no DRM tail, is data:
        // the URL must survive byte-for-byte.
        let data_pipe = "https://example.invalid/live/manifest.mpd?token=ab%7Ccd";
        assert_eq!(extract_drm(data_pipe), (data_pipe.to_string(), None));
        // Multiple comma-separated pairs, and case-insensitive
        // scheme/keys (upper-case hex normalises to lower-case).
        let kid2 = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";
        let key2 = "bbbbbbbbbbbbbbbbbbbbbbbbbbbbbbbb";
        let multi = format!(
            "https://example.invalid/x.mpd?%7CDRMSCHEME=ClearKey&DRMLICENSE={}:{}%2C{}:{}",
            kid.to_ascii_uppercase(),
            key.to_ascii_uppercase(),
            kid2,
            key2
        );
        let (clean, drm) = extract_drm(&multi);
        assert_eq!(clean, "https://example.invalid/x.mpd");
        assert_eq!(
            drm,
            Some(DrmInfo {
                scheme: "clearkey".to_string(),
                keys: vec![
                    pair.clone(),
                    DrmKeyPair {
                        kid: kid2.to_string(),
                        key: key2.to_string(),
                    }
                ],
            })
        );
        // Malformed license: URL untouched, no DRM (same as today's
        // no-DRM path, never a changed fetch).
        let badlic = "https://example.invalid/x.mpd?%7CdrmScheme=clearkey&drmLicense=nothex";
        assert_eq!(extract_drm(badlic), (badlic.to_string(), None));
        // Blank scheme: plain source, untouched.
        let blanks = "https://example.invalid/x.mpd?%7CdrmScheme=&drmLicense=abc";
        assert_eq!(extract_drm(blanks), (blanks.to_string(), None));
        // Fragment is preserved on the cleaned URL.
        let frag = format!(
            "https://example.invalid/x.mpd?%7CdrmScheme=clearkey&drmLicense={kid}:{key}#frag"
        );
        let (clean, drm) = extract_drm(&frag);
        assert_eq!(clean, "https://example.invalid/x.mpd#frag");
        assert!(drm.is_some());
        // Bare key + explicit key id fallback.
        let bare_key = format!(
            "https://example.invalid/x.mpd?%7CdrmScheme=clearkey&drmKey={key}&drmKeyId={kid}"
        );
        let (clean, drm) = extract_drm(&bare_key);
        assert_eq!(clean, "https://example.invalid/x.mpd");
        assert_eq!(
            drm,
            Some(DrmInfo {
                scheme: "clearkey".to_string(),
                keys: vec![pair],
            })
        );
    }

    #[test]
    fn iptv_token_parsing() {
        assert_eq!(
            parse_iptv_token("sky:42").expect("colon form"),
            ("sky".to_string(), 42)
        );
        assert_eq!(
            parse_iptv_token("sky/42").expect("slash form"),
            ("sky".to_string(), 42)
        );
        assert!(parse_iptv_token("sky").is_err());
        assert!(parse_iptv_token("sky:abc").is_err());
        assert!(parse_iptv_token(":42").is_err());
    }

    #[test]
    fn event_stream_lookup_skips_tokenless_streams() {
        // A stream listed without a token must NOT match: resolve_stream
        // then falls back to the mirror feed instead of failing on an
        // empty token.
        let feed = serde_json::json!({
            "live": [{
                "id": 123,
                "streams": [
                    {"id": 5, "title": "HD", "stream_type": "dash", "stream_url": "", "stream_url_n": ""},
                    {"id": 6, "title": "FHD", "stream_type": "dash", "stream_url": "TOKEN-X"}
                ]
            }],
            "upcoming": [], "ended": []
        });
        assert!(find_event_stream(&feed, "123", "5").is_none());
        assert_eq!(
            find_event_stream(&feed, "123", "6"),
            Some(("TOKEN-X".to_string(), "FHD".to_string(), "dash".to_string()))
        );
        assert!(find_event_stream(&feed, "999", "6").is_none());
        assert!(find_event_stream(&feed, "123", "9").is_none());
    }

    #[test]
    fn category_channel_stream_lookup() {
        // Real feed shape: top-level `categories`, each with `channels`
        // carrying `streams` (tokens live on the stream entries).
        let feed = serde_json::json!({
            "status": true,
            "playlists": [],
            "categories": [{
                "id": 30, "name": "SPORTS CHANNEL",
                "channels": [
                    {"id": 179, "name": "BeIN XTRA", "streams": [
                        {"id": 230, "title": "", "position": 1, "stream_url": "TOKEN-A", "stream_url_n": ""},
                        {"id": 231, "title": "SERVER 2", "position": 2, "stream_url": "", "stream_url_n": "TOKEN-B"}
                    ]},
                    {"id": 204, "name": "WIN SPORTS", "streams": [
                        {"id": 263, "title": "WIN SPORTS", "position": 1, "stream_url": "TOKEN-C", "stream_url_n": ""}
                    ]}
                ]
            }]
        });
        assert_eq!(
            find_category_channel_stream(&feed, "179", 0),
            Some((
                "TOKEN-A".to_string(),
                "BeIN XTRA".to_string(),
                "hls".to_string()
            ))
        );
        // Second stream falls back to `stream_url_n`.
        assert_eq!(
            find_category_channel_stream(&feed, "179", 1),
            Some((
                "TOKEN-B".to_string(),
                "BeIN XTRA".to_string(),
                "hls".to_string()
            ))
        );
        assert_eq!(
            find_category_channel_stream(&feed, "204", 0),
            Some((
                "TOKEN-C".to_string(),
                "WIN SPORTS".to_string(),
                "hls".to_string()
            ))
        );
        // Unknown channel / out-of-range index -> None.
        assert!(find_category_channel_stream(&feed, "999", 0).is_none());
        assert!(find_category_channel_stream(&feed, "179", 5).is_none());
        // A `data`-wrapped feed is accepted too.
        let wrapped = serde_json::json!({"status": true, "data": feed});
        assert_eq!(
            find_category_channel_stream(&wrapped, "204", 0),
            Some((
                "TOKEN-C".to_string(),
                "WIN SPORTS".to_string(),
                "hls".to_string()
            ))
        );
    }

    #[test]
    fn m3u_parsing() {
        let text = "#EXTM3U\n#EXTINF:-1 tvg-id=\"sky1\" tvg-logo=\"https://example.invalid/l.png\" group-title=\"Sports\",Sky Sports 1\nhttps://example.invalid/sky1.m3u8\n#EXTINF:-1 tvg-id=\"\" group-title=\"News\",Nameless\nhttps://example.invalid/n.m3u8\n";
        let chans = parse_m3u(text);
        assert_eq!(chans.len(), 2);
        assert_eq!(chans[0].id, "sky1");
        assert_eq!(chans[0].name, "Sky Sports 1");
        assert_eq!(chans[0].group, "Sports");
        assert_eq!(chans[0].url, "https://example.invalid/sky1.m3u8");
        assert_eq!(chans[1].id, "ch-1");
        assert_eq!(chans[1].name, "Nameless");
        assert!(parse_m3u("#EXTM3U\n").is_empty());
        // Commas inside quoted attribute values must not split the name
        // (same rule as iptv::parse_m3u_full — DMAX regression, v0.3.3).
        let ua_text = "#EXTM3U\n#EXTINF:-1 tvg-id=\"dmax\" http-user-agent=\"Mozilla/5.0 (KHTML, like Gecko) Chrome/156\" group-title=\"Lifestyle\",DMAX (Spain)\nhttps://example.invalid/dmax.m3u8\n";
        let ua_chans = parse_m3u(ua_text);
        assert_eq!(ua_chans.len(), 1);
        assert_eq!(ua_chans[0].name, "DMAX (Spain)");
        assert_eq!(ua_chans[0].group, "Lifestyle");
    }

    #[test]
    fn dynamic_keys_status_reports_unavailable_without_static_key() {
        // The wall v2 static key was not recovered, so the k.php path
        // can never run on this build — the UI must say so instead of
        // failing silently. (If the key is ever recovered, this test
        // must be updated alongside the constant.)
        assert!(WALL_V2_STATIC_KEY_HEX.is_empty());
        let cfg = RuntimeConfig {
            use_v2_keys: true,
            ..RuntimeConfig::default()
        };
        assert_eq!(dynamic_keys_status(&cfg), (true, false));
        let cfg = RuntimeConfig::default();
        assert_eq!(dynamic_keys_status(&cfg), (false, false));
    }

    /// WORKER C spot-check (ignored, needs network): the picker's
    /// availability counts must equal what `resolve_stream` can
    /// actually resolve. Loads the merged live feed, picks the live
    /// event with the most streams, and resolves every stream the
    /// merge flags `has_token`. Prints counts + kinds only — never
    /// tokens or URLs.
    #[tokio::test]
    #[ignore]
    async fn step0_spot_check_merged_resolve_counts() {
        use crate::feeds::{load_merged_live_feeds, load_runtime_config, ApiClient};
        let client = ApiClient::new().client();
        let dir = std::env::temp_dir().join("vertex-spot-check-merged");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let (result, merged) = load_merged_live_feeds(&client, &dir, true)
            .await
            .expect("merged live feeds load");
        let best = result
            .live
            .iter()
            .max_by_key(|ev| ev.streams.len())
            .expect("at least one live event");
        println!(
            "SPOT event id={} teams={} vs {} streams={} available={} server_time={} mirror_time={}",
            best.id,
            best.team1.name,
            best.team2.name,
            best.streams.len(),
            best.streams.iter().filter(|s| s.has_token).count(),
            result.server_time_utc,
            result.mirror_server_time_utc,
        );
        assert!(!best.streams.is_empty(), "picked event lists streams");
        let cfg = load_runtime_config(&client, &dir).await;
        let mut state = ResolverState {
            device_id: new_uuid(),
            install_id: new_uuid(),
            ..Default::default()
        };
        let mut resolved = 0usize;
        let mut failed = 0usize;
        for s in &best.streams {
            // Look the token up exactly the way resolve_stream does.
            let found = find_event_stream(&merged, &best.id, &s.id);
            if !s.has_token {
                assert!(
                    found.is_none(),
                    "tokenless stream {} must not resolve",
                    s.id
                );
                println!(
                    "SPOT stream {} ({}): flagged unavailable, lookup none as expected",
                    s.id, s.title
                );
                continue;
            }
            let (token, _title, stream_type) =
                found.unwrap_or_else(|| panic!("flagged-available stream {} has no token", s.id));
            match resolve_token_to_url(&client, &cfg, &mut state, &token).await {
                Ok((url, headers)) => {
                    let kind = sniff_kind(&client, &url, &headers, &stream_type).await;
                    resolved += 1;
                    println!(
                        "SPOT stream {} ({}): resolved kind={}",
                        s.id,
                        s.title,
                        kind.as_str()
                    );
                }
                Err(_) => {
                    failed += 1;
                    println!("SPOT stream {} ({}): resolve FAILED", s.id, s.title);
                }
            }
        }
        let available = best.streams.iter().filter(|s| s.has_token).count();
        println!("SPOT available={available} resolved={resolved} failed={failed}");
        assert_eq!(resolved + failed, available);
    }

    /// Live check (ignored, needs network): resolve the first
    /// mirror-feed live token end to end through the tv_link chain
    /// and confirm it yields a playable stream kind. Restored after
    /// the diagnostics cleanup accidentally removed it with the TEMP
    /// tests. Prints the kind only, never tokens or URLs.
    #[tokio::test]
    #[ignore]
    async fn live_tv_link_resolve_of_mirror_token() {
        use crate::feeds::{load_live_feed_mirror, load_runtime_config, ApiClient};
        let client = ApiClient::new().client();
        let feed = load_live_feed_mirror(&client)
            .await
            .expect("mirror live feed loads");
        let mut token: Option<String> = None;
        if let Some(events) = feed.get("live").and_then(|v| v.as_array()) {
            'outer: for ev in events {
                if let Some(streams) = ev.get("streams").and_then(|v| v.as_array()) {
                    for s in streams {
                        let t = s
                            .get("stream_url")
                            .and_then(|v| v.as_str())
                            .filter(|t| !t.trim().is_empty())
                            .map(|t| t.to_string())
                            .or_else(|| {
                                s.get("stream_url_n")
                                    .and_then(|v| v.as_str())
                                    .filter(|t| !t.trim().is_empty())
                                    .map(|t| t.to_string())
                            });
                        if let Some(t) = t {
                            token = Some(t);
                            break 'outer;
                        }
                    }
                }
            }
        }
        let token = token.expect("mirror feed has a live stream with a token");
        let dir = std::env::temp_dir().join("vertex-live-test-resolve");
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(&dir);
        let cfg = load_runtime_config(&client, &dir).await;
        let mut state = ResolverState {
            device_id: new_uuid(),
            install_id: new_uuid(),
            ..Default::default()
        };
        let (url, headers) = resolve_token_to_url(&client, &cfg, &mut state, &token)
            .await
            .expect("tv_link resolve works");
        let kind = sniff_kind(&client, &url, &headers, "").await;
        println!("resolved kind: {}", kind.as_str());
        assert!(matches!(
            kind,
            StreamKind::Hls | StreamKind::Dash | StreamKind::Mp4
        ));
    }

    // ---- DASH decode probe + coverage sweep (2026-12-02) ----
    // Ignored live tests. Resolve + probe in memory; segments are saved
    // ONLY under krira-desktop/scratch-probe/ and deleted after probing.
    // Nothing here prints or stores a stream URL (proxy token URLs only,
    // and even those are not printed).

    struct StreamProbe {
        label: String,
        sport: String,
        server: String,
        kind: String,
        resolved: bool,
        manifest_ok: bool,
        segments_ok: usize,
        segments_tried: usize,
        frames: Option<u64>,
        codec: String,
        note: String,
    }

    impl StreamProbe {
        fn failed(label: &str, sport: &str, server: &str, note: String) -> Self {
            Self {
                label: label.to_string(),
                sport: sport.to_string(),
                server: server.to_string(),
                kind: "n/a".to_string(),
                resolved: false,
                manifest_ok: false,
                segments_ok: 0,
                segments_tried: 0,
                frames: None,
                codec: String::new(),
                note,
            }
        }
        fn ok(&self) -> bool {
            self.resolved
                && self.manifest_ok
                && self.segments_ok > 0
                && self.frames.unwrap_or(0) > 0
        }
    }

    fn scratch_dir() -> std::path::PathBuf {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("scratch-probe");
        let _ = std::fs::create_dir_all(&dir);
        dir
    }

    /// Decode the XML entities a real XML parser strips from attribute
    /// values. The proxy now escapes `&` as `&amp;` in rewritten MPDs
    /// (a raw `&` is invalid XML and ffmpeg rejects the manifest), so
    /// this regex-based probe parser must decode them back before
    /// requesting the template URLs — exactly what dash.js's XML
    /// parser does on the player path. `&amp;` decodes first so the
    /// entities introduced by the other replacements are not decoded
    /// themselves.
    fn xml_unescape(s: &str) -> String {
        s.replace("&amp;", "&")
            .replace("&lt;", "<")
            .replace("&gt;", ">")
            .replace("&quot;", "\"")
            .replace("&apos;", "'")
    }

    /// All values of `prefix="..."` in `text`.
    fn attr_values(text: &str, prefix: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut rest = text;
        while let Some(idx) = rest.find(prefix) {
            let after = &rest[idx + prefix.len()..];
            match after.find('"') {
                Some(end) => {
                    out.push(after[..end].to_string());
                    rest = &after[end + 1..];
                }
                None => break,
            }
        }
        out
    }

    /// ffprobe with frame counting (decodes). Returns parsed JSON.
    fn ffprobe_count(path: &std::path::Path) -> Option<serde_json::Value> {
        let out = std::process::Command::new("timeout")
            .args([
                "180",
                "ffprobe",
                "-v",
                "error",
                "-count_frames",
                "-select_streams",
                "v:0",
                "-show_entries",
                "stream=codec_name,width,height,nb_read_frames",
                "-of",
                "json",
            ])
            .arg(path)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        serde_json::from_slice(&out.stdout).ok()
    }

    /// Plain ffprobe (no decode): stream list only.
    fn ffprobe_streams(path: &std::path::Path) -> Option<serde_json::Value> {
        let out = std::process::Command::new("timeout")
            .args([
                "120",
                "ffprobe",
                "-v",
                "error",
                "-show_entries",
                "stream=codec_name,codec_type,width,height,avg_frame_rate,r_frame_rate",
                "-show_entries",
                "format=duration",
                "-of",
                "json",
            ])
            .arg(path)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        serde_json::from_slice(&out.stdout).ok()
    }

    /// Lenient ffmpeg decode: ignore decode errors, conceal missing
    /// references. Reports the frame= count even when the strict
    /// decoder aborts — distinguishes "content is broken" from
    /// "strict decoder gives up at the first bad macroblock".
    fn ffmpeg_lenient_frame_count(path: &std::path::Path) -> Option<u64> {
        let out = std::process::Command::new("timeout")
            .args([
                "180",
                "ffmpeg",
                "-v",
                "info",
                "-err_detect",
                "ignore_err",
                "-i",
            ])
            .arg(path)
            .args([
                "-map",
                "0:v:0",
                "-ec",
                "guess_mvs+deblock",
                "-f",
                "null",
                "-",
            ])
            .output()
            .ok()?;
        let err = String::from_utf8_lossy(&out.stderr);
        let mut best: Option<u64> = None;
        for line in err.lines() {
            if let Some(idx) = line.find("frame=") {
                let num: String = line[idx + 6..]
                    .chars()
                    .skip_while(|c| *c == ' ')
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(n) = num.parse::<u64>() {
                    best = Some(n);
                }
            }
        }
        best.filter(|n| *n > 0)
    }

    /// ffmpeg full decode frame count (fallback when ffprobe counting fails).
    fn ffmpeg_frame_count(path: &std::path::Path) -> Option<u64> {
        let out = std::process::Command::new("timeout")
            .args(["180", "ffmpeg", "-v", "info", "-i"])
            .arg(path)
            .args(["-map", "0:v:0", "-f", "null", "-"])
            .output()
            .ok()?;
        let err = String::from_utf8_lossy(&out.stderr);
        let mut best: Option<u64> = None;
        for line in err.lines() {
            if let Some(idx) = line.find("frame=") {
                let num: String = line[idx + 6..]
                    .chars()
                    .skip_while(|c| *c == ' ')
                    .take_while(|c| c.is_ascii_digit())
                    .collect();
                if let Ok(n) = num.parse::<u64>() {
                    best = Some(n);
                }
            }
        }
        best.filter(|n| *n > 0)
    }

    /// (frames, codec/desc) from an ffprobe-count JSON value.
    fn frames_and_codec(v: &serde_json::Value) -> (Option<u64>, String) {
        let stream = v
            .get("streams")
            .and_then(|s| s.as_array())
            .and_then(|a| a.first());
        let Some(s) = stream else {
            return (None, String::new());
        };
        let frames = s
            .get("nb_read_frames")
            .and_then(|f| f.as_str())
            .and_then(|f| f.parse::<u64>().ok());
        let codec = s
            .get("codec_name")
            .and_then(|c| c.as_str())
            .unwrap_or("")
            .to_string();
        let w = s.get("width").and_then(|x| x.as_i64()).unwrap_or(0);
        let h = s.get("height").and_then(|x| x.as_i64()).unwrap_or(0);
        let desc = if w > 0 {
            format!("{codec} {w}x{h}")
        } else {
            codec
        };
        (frames, desc)
    }

    fn codec_desc_plain(v: &serde_json::Value) -> String {
        let mut parts = Vec::new();
        if let Some(streams) = v.get("streams").and_then(|s| s.as_array()) {
            for s in streams {
                let c = s.get("codec_name").and_then(|x| x.as_str()).unwrap_or("?");
                let t = s.get("codec_type").and_then(|x| x.as_str()).unwrap_or("?");
                let w = s.get("width").and_then(|x| x.as_i64()).unwrap_or(0);
                let h = s.get("height").and_then(|x| x.as_i64()).unwrap_or(0);
                if w > 0 {
                    parts.push(format!("{t}:{c} {w}x{h}"));
                } else {
                    parts.push(format!("{t}:{c}"));
                }
                if let Some(fps) = s.get("avg_frame_rate").and_then(|x| x.as_str()) {
                    if fps != "0/0" {
                        parts.push(format!("fps={fps}"));
                    }
                }
            }
        }
        if let Some(d) = v
            .get("format")
            .and_then(|f| f.get("duration"))
            .and_then(|x| x.as_str())
        {
            parts.push(format!("dur={d}s"));
        }
        parts.join(", ")
    }

    struct ProbeCtx {
        client: reqwest::Client,
        cfg: crate::feeds::RuntimeConfig,
        state: ResolverState,
        proxy: std::sync::Arc<hls::ProxyState>,
        pclient: reqwest::Client,
        scratch: std::path::PathBuf,
    }

    async fn probe_setup() -> ProbeCtx {
        use crate::feeds::{load_runtime_config, ApiClient};
        let client = ApiClient::new().client();
        let scratch = scratch_dir();
        let cfg = load_runtime_config(&client, &scratch).await;
        let proxy = std::sync::Arc::new(hls::ProxyState::new());
        hls::start_proxy(std::sync::Arc::clone(&proxy))
            .await
            .expect("loopback proxy starts");
        let pclient = reqwest::Client::builder()
            .no_proxy()
            .timeout(std::time::Duration::from_secs(120))
            .build()
            .expect("proxy test client builds");
        ProbeCtx {
            client,
            cfg,
            state: ResolverState {
                device_id: new_uuid(),
                install_id: new_uuid(),
                ..Default::default()
            },
            proxy,
            pclient,
            scratch,
        }
    }

    async fn proxy_get(
        pclient: &reqwest::Client,
        url: &str,
        range: Option<&str>,
    ) -> Result<(u16, Vec<u8>), String> {
        let mut req = pclient.get(url);
        if let Some(r) = range {
            req = req.header("Range", r);
        }
        let resp = req
            .send()
            .await
            .map_err(|e| format!("proxy fetch failed: {e}"))?;
        let status = resp.status().as_u16();
        let bytes = resp
            .bytes()
            .await
            .map_err(|e| format!("proxy read failed: {e}"))?;
        Ok((status, bytes.to_vec()))
    }

    /// Resolve one token and register the loopback session.
    /// Returns (proxy_url, kind, resolved url, headers).
    async fn resolve_for_probe(
        ctx: &mut ProbeCtx,
        token: &str,
        hint: &str,
    ) -> Result<(String, StreamKind, String, HashMap<String, String>), String> {
        let (url, headers) =
            resolve_token_to_url(&ctx.client, &ctx.cfg, &mut ctx.state, token).await?;
        let kind = sniff_kind(&ctx.client, &url, &headers, hint).await;
        let (proxy_url, _tok) =
            hls::register_session(&ctx.proxy, url.clone(), headers.clone(), kind.clone(), None);
        Ok((proxy_url, kind, url, headers))
    }

    /// Probe one resolved stream through the loopback proxy.
    /// Returns a filled StreamProbe. Files under scratch are deleted.
    async fn probe_stream(
        ctx: &mut ProbeCtx,
        label: &str,
        sport: &str,
        server: &str,
        token: &str,
        hint: &str,
        tag: &str,
    ) -> StreamProbe {
        let (proxy_url, kind, url, headers) = match resolve_for_probe(ctx, token, hint).await {
            Ok(r) => r,
            Err(e) => {
                return StreamProbe::failed(label, sport, server, format!("resolve failed: {e}"));
            }
        };
        let kind_s = kind.as_str().to_string();
        if kind == StreamKind::Unknown {
            // Diagnose: ranged GET of the resolved URL — status,
            // content-type and first printable bytes (never the URL).
            let mut req = ctx.client.get(&url).header("Range", "bytes=0-8191");
            for (k, v) in &headers {
                req = req.header(k.as_str(), v.as_str());
            }
            let diag = match req.send().await {
                Ok(resp) => {
                    let status = resp.status().as_u16();
                    let ctype = resp
                        .headers()
                        .get(reqwest::header::CONTENT_TYPE)
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string();
                    let body = resp.bytes().await.unwrap_or_default();
                    let head: String = body
                        .iter()
                        .take(48)
                        .map(|b| {
                            if b.is_ascii_graphic() || *b == b' ' {
                                *b as char
                            } else {
                                '.'
                            }
                        })
                        .collect();
                    format!("sniff inconclusive; direct ranged GET HTTP {status} ctype={ctype} first_bytes={head:?}")
                }
                // Never print the raw error: reqwest errors embed the
                // request URL, which must never leave Rust memory.
                Err(_) => {
                    "sniff inconclusive; direct ranged GET failed (network error)".to_string()
                }
            };
            return StreamProbe {
                label: label.to_string(),
                sport: sport.to_string(),
                server: server.to_string(),
                kind: kind_s,
                resolved: true,
                manifest_ok: false,
                segments_ok: 0,
                segments_tried: 0,
                frames: None,
                codec: String::new(),
                note: format!("resolve OK but sniffed kind is unknown; {diag}"),
            };
        }
        let mut probe = StreamProbe {
            label: label.to_string(),
            sport: sport.to_string(),
            server: server.to_string(),
            kind: kind_s,
            resolved: true,
            manifest_ok: false,
            segments_ok: 0,
            segments_tried: 0,
            frames: None,
            codec: String::new(),
            note: String::new(),
        };
        match kind {
            StreamKind::Dash => probe_dash(ctx, &proxy_url, tag, &mut probe).await,
            StreamKind::Hls => probe_hls(ctx, &proxy_url, tag, &mut probe).await,
            // Raw TS is media like MP4 for probing: ffprobe reads it.
            StreamKind::Mp4 | StreamKind::Ts => probe_mp4(ctx, &proxy_url, tag, &mut probe).await,
            StreamKind::Unknown => unreachable!(),
        }
        probe
    }

    /// One video Representation inside an MPD, with its templates.
    struct DashRep {
        id: String,
        bandwidth: String,
        media: String,
        init: String,
        start_number: u64,
        /// SegmentTimeline entries: (t, d, r).
        timeline: Vec<(u64, u64, i64)>,
    }

    /// Parse the video AdaptationSet of an MPD into its Representations.
    /// Templates are taken per-Representation when present, else from
    /// the AdaptationSet. Only the video set is returned (audio sets
    /// decode to zero video frames by definition).
    fn parse_mpd_video_reps(mpd: &str) -> Vec<DashRep> {
        let mut out = Vec::new();
        let mut rest = mpd;
        while let Some(start) = rest.find("<AdaptationSet") {
            let seg = &rest[start..];
            let Some(tag_end) = seg.find('>') else { break };
            let open_tag = &seg[..tag_end];
            let mime = attr_values(open_tag, "mimeType=\"")
                .into_iter()
                .next()
                .unwrap_or_default();
            let ctype = attr_values(open_tag, "contentType=\"")
                .into_iter()
                .next()
                .unwrap_or_default();
            let is_video = mime.contains("video") || ctype == "video";
            let Some(close_rel) = seg.find("</AdaptationSet>") else {
                break;
            };
            let block = &seg[..close_rel];
            rest = &seg[close_rel + "</AdaptationSet>".len()..];
            if !is_video {
                continue;
            }
            // AdaptationSet-level SegmentTemplate (fallback).
            let set_tpl = block
                .find("<SegmentTemplate")
                .map(|i| {
                    let t = &block[i..];
                    let end = t.find('>').unwrap_or(t.len());
                    t[..end].to_string()
                })
                .unwrap_or_default();
            let set_media = attr_values(&set_tpl, "media=\"")
                .into_iter()
                .next()
                .map(|v| xml_unescape(&v))
                .unwrap_or_default();
            let set_init = attr_values(&set_tpl, "initialization=\"")
                .into_iter()
                .next()
                .map(|v| xml_unescape(&v))
                .unwrap_or_default();
            let set_start: u64 = attr_values(&set_tpl, "startNumber=\"")
                .into_iter()
                .next()
                .and_then(|s| s.parse().ok())
                .unwrap_or(1);
            // SegmentTimeline (AdaptationSet or Representation level).
            let timeline_of = |text: &str| -> Vec<(u64, u64, i64)> {
                let mut tl = Vec::new();
                if let Some(tl_start) = text.find("<SegmentTimeline") {
                    let tl_seg = &text[tl_start..];
                    let tl_end = tl_seg.find("</SegmentTimeline>").unwrap_or(tl_seg.len());
                    let tl_body = &tl_seg[..tl_end];
                    // Parse <S .../> elements directly.
                    let mut r = tl_body;
                    while let Some(si) = r.find("<S ") {
                        let sseg = &r[si..];
                        let send = sseg.find('>').unwrap_or(sseg.len());
                        let stag = &sseg[..send];
                        let t: u64 = attr_values(stag, "t=\"")
                            .into_iter()
                            .next()
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0);
                        let d: u64 = attr_values(stag, "d=\"")
                            .into_iter()
                            .next()
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0);
                        let rep: i64 = attr_values(stag, "r=\"")
                            .into_iter()
                            .next()
                            .and_then(|v| v.parse().ok())
                            .unwrap_or(0);
                        tl.push((t, d, rep));
                        r = &sseg[send..];
                    }
                }
                tl
            };
            let set_timeline = timeline_of(block);
            // Representations inside this set.
            let mut rrest = block;
            while let Some(ri) = rrest.find("<Representation") {
                let rseg = &rrest[ri..];
                let Some(rend) = rseg.find('>') else { break };
                let rtag = &rseg[..rend];
                let self_closing = rtag.ends_with('/');
                let id = attr_values(rtag, "id=\"")
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                let bw = attr_values(rtag, "bandwidth=\"")
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                // Representation body (up to </Representation>) for its
                // own SegmentTemplate / SegmentTimeline.
                let body = if self_closing {
                    ""
                } else {
                    match rseg.find("</Representation>") {
                        Some(e) => &rseg[..e],
                        None => "",
                    }
                };
                let rep_tpl = body.find("<SegmentTemplate").map(|i| {
                    let t = &body[i..];
                    let end = t.find('>').unwrap_or(t.len());
                    t[..end].to_string()
                });
                let media = rep_tpl
                    .as_ref()
                    .and_then(|t| {
                        attr_values(t, "media=\"")
                            .into_iter()
                            .next()
                            .map(|v| xml_unescape(&v))
                    })
                    .unwrap_or_else(|| set_media.clone());
                let init = rep_tpl
                    .as_ref()
                    .and_then(|t| {
                        attr_values(t, "initialization=\"")
                            .into_iter()
                            .next()
                            .map(|v| xml_unescape(&v))
                    })
                    .unwrap_or_else(|| set_init.clone());
                let start_number: u64 = rep_tpl
                    .as_ref()
                    .and_then(|t| {
                        attr_values(t, "startNumber=\"")
                            .into_iter()
                            .next()
                            .and_then(|s| s.parse().ok())
                    })
                    .unwrap_or(set_start);
                let timeline = {
                    let rt = timeline_of(body);
                    if rt.is_empty() {
                        set_timeline.clone()
                    } else {
                        rt
                    }
                };
                if !media.is_empty() {
                    out.push(DashRep {
                        id,
                        bandwidth: bw,
                        media,
                        init,
                        start_number,
                        timeline,
                    });
                }
                rrest = if self_closing {
                    &rseg[rend + 1..]
                } else {
                    match rseg.find("</Representation>") {
                        Some(e) => &rseg[e + "</Representation>".len()..],
                        None => break,
                    }
                };
            }
        }
        out
    }

    /// DASH: MPD via proxy, init + 3 media segments via proxy, concat,
    /// ffprobe frame count. Segment numbers come from the live edge:
    /// SegmentTimeline's last entries (live MPDs number segments far
    /// past 1), falling back to startNumber..+2 for static MPDs.
    async fn probe_dash(ctx: &mut ProbeCtx, proxy_url: &str, tag: &str, probe: &mut StreamProbe) {
        let (status, body) = match proxy_get(&ctx.pclient, proxy_url, None).await {
            Ok(r) => r,
            Err(e) => {
                probe.note = format!("MPD fetch failed: {e}");
                return;
            }
        };
        if status != 200 {
            probe.note = format!("MPD HTTP {status}");
            return;
        }
        let mpd = String::from_utf8_lossy(&body).into_owned();
        if !mpd.contains("<MPD") {
            probe.note = "MPD body is not a manifest".to_string();
            return;
        }
        // Keep the rewritten manifest as served by the proxy, so the
        // strict-XML check (python xml.etree / ffmpeg) can run on the
        // real bytes instead of a unit-test sample.
        let _ = std::fs::write(ctx.scratch.join(format!("{tag}-rewritten.mpd")), &mpd);
        probe.manifest_ok = true;
        let reps = parse_mpd_video_reps(&mpd);
        if reps.is_empty() {
            // No video AdaptationSet parsed: fall back to any media
            // template in the manifest (old behaviour) so the probe
            // still says something instead of nothing.
            probe.note =
                "MPD has no parsable video Representation (no media template found)".to_string();
            return;
        }
        // First video Representation (lowest bandwidth is usually first;
        // any decodable video rep proves the stream).
        let rep = &reps[0];
        let subst = |u: &str, n: u64, t: u64| {
            u.replace("$Number$", &n.to_string())
                .replace("$Time$", &t.to_string())
                .replace("$RepresentationID$", &rep.id)
                .replace("$Bandwidth$", &rep.bandwidth)
        };
        // Candidate (number, time) pairs: live edge from the timeline,
        // else startNumber..+2. Eight consecutive segments: these
        // packagers' sub-second segments do not each start with a
        // keyframe, so a 3-segment cold start can land mid-GOP and
        // decode nothing even when the content is fine — a longer run
        // reaches the next IDR.
        let mut candidates: Vec<(u64, u64)> = Vec::new();
        if !rep.timeline.is_empty() {
            // Expand the timeline into (number, time) per segment.
            let mut n = rep.start_number;
            let mut pairs: Vec<(u64, u64)> = Vec::new();
            let mut cur_t: Option<u64> = None;
            for (t, d, r) in &rep.timeline {
                let mut tt = *t;
                if tt == 0 {
                    if let Some(prev_t) = cur_t {
                        tt = prev_t;
                    }
                }
                for _ in 0..=*r {
                    pairs.push((n, tt));
                    n += 1;
                    tt += *d;
                }
                cur_t = Some(tt);
            }
            let take = pairs.len().min(8);
            candidates = pairs[pairs.len() - take..].to_vec();
        }
        if candidates.is_empty() {
            for k in 0..3u64 {
                candidates.push((rep.start_number + k, 0));
            }
        }
        let mut note_parts: Vec<String> = vec![format!(
            "video reps={} picked id={} timeline_entries={} timeline_d={:?}",
            reps.len(),
            if rep.id.is_empty() { "(none)" } else { &rep.id },
            rep.timeline.len(),
            rep.timeline.first().map(|(_, d, _)| *d),
        )];
        let mut fetched: Vec<std::path::PathBuf> = Vec::new();
        let mut seg_paths: Vec<std::path::PathBuf> = Vec::new();
        let mut init_path: Option<std::path::PathBuf> = None;
        if !rep.init.is_empty() {
            let u = subst(&rep.init, candidates[0].0, candidates[0].1);
            let path = ctx.scratch.join(format!("{tag}-init.bin"));
            match proxy_get(&ctx.pclient, &u, None).await {
                Ok((200, bytes)) if !bytes.is_empty() => {
                    if std::fs::write(&path, &bytes).is_ok() {
                        init_path = Some(path.clone());
                        fetched.push(path);
                    }
                }
                Ok((s, _)) => note_parts.push(format!("init HTTP {s}")),
                Err(e) => note_parts.push(format!("init fetch failed: {e}")),
            }
        } else {
            note_parts.push("no initialization template".to_string());
        }
        for (i, (n, t)) in candidates.iter().enumerate() {
            let u = subst(&rep.media, *n, *t);
            probe.segments_tried += 1;
            let path = ctx.scratch.join(format!("{tag}-seg{i}.m4s"));
            match proxy_get(&ctx.pclient, &u, None).await {
                Ok((200, bytes)) if !bytes.is_empty() => {
                    if std::fs::write(&path, &bytes).is_ok() {
                        probe.segments_ok += 1;
                        seg_paths.push(path.clone());
                        fetched.push(path);
                    }
                }
                Ok((s, _)) => note_parts.push(format!("seg n={n} HTTP {s}")),
                Err(e) => note_parts.push(format!("seg n={n} fetch failed: {e}")),
            }
        }
        // Decode evidence, per segment AND combined. A naive init+3-seg
        // concat is unreliable for live DASH (absolute timestamps,
        // possible discontinuities), so a segment only counts as
        // decodable when init+that-segment alone yields frames.
        let init_bytes: Vec<u8> = init_path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .unwrap_or_default();
        let has_init = !init_bytes.is_empty();
        let mut per_seg_frames: Vec<u64> = Vec::new();
        let mut seg_sizes: Vec<usize> = Vec::new();
        for (i, sp) in seg_paths.iter().enumerate() {
            let seg = std::fs::read(sp).unwrap_or_default();
            seg_sizes.push(seg.len());
            if !has_init {
                continue;
            }
            let single = ctx.scratch.join(format!("{tag}-single{i}.mp4"));
            let mut buf = init_bytes.clone();
            buf.extend_from_slice(&seg);
            if std::fs::write(&single, &buf).is_ok() {
                if let Some(v) = ffprobe_count(&single) {
                    let (frames, codec) = frames_and_codec(&v);
                    if let Some(f) = frames {
                        per_seg_frames.push(f);
                        if probe.codec.is_empty() {
                            probe.codec = codec;
                        }
                    }
                }
                if per_seg_frames.len() <= i {
                    if let Some(n) = ffmpeg_frame_count(&single) {
                        per_seg_frames.push(n);
                    }
                }
                let _ = std::fs::remove_file(&single);
            }
        }
        note_parts.push(format!("seg_bytes={seg_sizes:?}"));
        if !per_seg_frames.is_empty() {
            let total: u64 = per_seg_frames.iter().sum();
            probe.frames = Some(total);
            note_parts.push(format!("per_seg_frames={per_seg_frames:?}"));
        }
        if probe.frames.is_none() && !seg_paths.is_empty() && !fetched.is_empty() {
            let combined = ctx.scratch.join(format!("{tag}-combined.mp4"));
            let mut buf: Vec<u8> = Vec::new();
            for p in &fetched {
                if let Ok(b) = std::fs::read(p) {
                    buf.extend_from_slice(&b);
                }
            }
            if std::fs::write(&combined, &buf).is_ok() {
                if let Some(v) = ffprobe_count(&combined) {
                    let (frames, codec) = frames_and_codec(&v);
                    probe.frames = frames;
                    if probe.codec.is_empty() {
                        probe.codec = codec;
                    }
                }
                if probe.frames.is_none() || probe.frames == Some(0) {
                    if let Some(n) = ffmpeg_frame_count(&combined) {
                        probe.frames = Some(n);
                    }
                }
                if probe.frames.is_none() {
                    if let Some(v) = ffprobe_streams(&combined) {
                        probe.codec = codec_desc_plain(&v);
                        let derr = ffmpeg_decode_error(&combined);
                        note_parts.push(format!(
                            "combined file probes but frame count failed{}",
                            derr.map(|e| format!("; ffmpeg: {e}")).unwrap_or_default()
                        ));
                    } else {
                        note_parts.push("combined init+segments do not ffprobe".to_string());
                    }
                }
                let _ = std::fs::remove_file(&combined);
            }
        } else if probe.segments_ok == 0 {
            note_parts.push("no media segments fetched".to_string());
        }
        for p in fetched {
            let _ = std::fs::remove_file(p);
        }
        probe.note = note_parts.join("; ");
    }

    /// Informative ffmpeg decode error lines (truncated, no paths/URLs):
    /// lines mentioning an error first, else the last line.
    fn ffmpeg_decode_error(path: &std::path::Path) -> Option<String> {
        let out = std::process::Command::new("timeout")
            .args(["120", "ffmpeg", "-v", "error", "-i"])
            .arg(path)
            .args(["-map", "0:v:0", "-f", "null", "-"])
            .output()
            .ok()?;
        let err = String::from_utf8_lossy(&out.stderr);
        let mut picked: Vec<String> = Vec::new();
        for line in err.lines() {
            let l = line.trim();
            if l.is_empty() {
                continue;
            }
            let low = l.to_ascii_lowercase();
            if low.contains("error")
                || low.contains("invalid")
                || low.contains("corrupt")
                || low.contains("moov")
                || low.contains("no such")
                || low.contains("failed")
            {
                picked.push(l.chars().take(160).collect());
            }
            if picked.len() >= 2 {
                break;
            }
        }
        if picked.is_empty() {
            picked.push(
                err.lines()
                    .last()
                    .map(|l| l.trim().chars().take(160).collect())
                    .unwrap_or_default(),
            );
        }
        let joined = picked.join(" | ");
        if joined.trim().is_empty() {
            None
        } else {
            Some(joined)
        }
    }

    /// HLS: playlist via proxy, variant if master, first 3 segments,
    /// ffprobe each (TS) or concat (fMP4 + EXT-X-MAP). A non-200
    /// playlist fetch is retried once with a Range header: some hosts
    /// only answer ranged media requests.
    async fn probe_hls(ctx: &mut ProbeCtx, proxy_url: &str, tag: &str, probe: &mut StreamProbe) {
        let mut note_parts: Vec<String> = Vec::new();
        let (status, body) = match proxy_get(&ctx.pclient, proxy_url, None).await {
            Ok((200, b)) => (200u16, b),
            Ok((s, _)) => match proxy_get(&ctx.pclient, proxy_url, Some("bytes=0-1048575")).await {
                Ok((200, b)) => {
                    note_parts.push(format!("playlist HTTP {s} plain, 200 with Range"));
                    (200u16, b)
                }
                Ok((s2, _)) => {
                    probe.note = format!("playlist HTTP {s} plain, HTTP {s2} with Range");
                    return;
                }
                Err(e) => {
                    probe.note = format!("playlist HTTP {s} plain, Range retry failed: {e}");
                    return;
                }
            },
            Err(e) => {
                probe.note = format!("playlist fetch failed: {e}");
                return;
            }
        };
        let _ = status;
        let playlist = String::from_utf8_lossy(&body).into_owned();
        if !playlist.contains("#EXTM3U") {
            probe.note = "playlist body is not HLS".to_string();
            return;
        }
        probe.manifest_ok = true;
        // Master playlist -> first variant; media playlist -> segments.
        let mut media_text = playlist.clone();
        if playlist.contains("#EXT-X-STREAM-INF") {
            let variant = playlist
                .lines()
                .find(|l| !l.starts_with('#') && !l.trim().is_empty())
                .map(|l| l.trim().to_string());
            match variant {
                Some(v) => match proxy_get(&ctx.pclient, &v, None).await {
                    Ok((200, b)) => media_text = String::from_utf8_lossy(&b).into_owned(),
                    Ok((s, _)) => {
                        probe.note = format!("variant playlist HTTP {s}");
                        return;
                    }
                    Err(e) => {
                        probe.note = format!("variant fetch failed: {e}");
                        return;
                    }
                },
                None => {
                    probe.note = "master playlist has no variant line".to_string();
                    return;
                }
            }
        }
        let seg_urls: Vec<String> = media_text
            .lines()
            .filter(|l| !l.starts_with('#') && !l.trim().is_empty())
            .take(3)
            .map(|l| l.trim().to_string())
            .collect();
        if seg_urls.is_empty() {
            probe.note = "media playlist has no segment lines".to_string();
            return;
        }
        // EXT-X-MAP init (fMP4 HLS).
        let mut init_path: Option<std::path::PathBuf> = None;
        for uri in attr_values(&media_text, "URI=\"") {
            if media_text.contains("#EXT-X-MAP") {
                let path = ctx.scratch.join(format!("{tag}-map.bin"));
                if let Ok((200, bytes)) = proxy_get(&ctx.pclient, &uri, None).await {
                    if std::fs::write(&path, &bytes).is_ok() {
                        init_path = Some(path);
                    }
                }
                break;
            }
        }
        let mut seg_paths: Vec<std::path::PathBuf> = Vec::new();
        let mut total_frames: u64 = 0;
        let mut any_frames = false;
        for (i, u) in seg_urls.iter().enumerate() {
            probe.segments_tried += 1;
            let path = ctx.scratch.join(format!("{tag}-seg{i}.ts"));
            match proxy_get(&ctx.pclient, u, None).await {
                Ok((200, bytes)) if !bytes.is_empty() => {
                    if std::fs::write(&path, &bytes).is_err() {
                        continue;
                    }
                    probe.segments_ok += 1;
                    seg_paths.push(path.clone());
                    if let Some(v) = ffprobe_count(&path) {
                        let (frames, codec) = frames_and_codec(&v);
                        if probe.codec.is_empty() {
                            probe.codec = codec;
                        }
                        if let Some(f) = frames {
                            total_frames += f;
                            any_frames = true;
                        }
                    }
                }
                Ok((s, _)) => note_parts.push(format!("seg {i} HTTP {s}")),
                Err(e) => note_parts.push(format!("seg {i} fetch failed: {e}")),
            }
        }
        if any_frames {
            probe.frames = Some(total_frames);
        } else if !seg_paths.is_empty() {
            // Try init + segments concatenated (fMP4 HLS).
            let combined = ctx.scratch.join(format!("{tag}-combined.mp4"));
            let mut buf: Vec<u8> = Vec::new();
            if let Some(ip) = &init_path {
                if let Ok(b) = std::fs::read(ip) {
                    buf.extend_from_slice(&b);
                }
            }
            for p in &seg_paths {
                if let Ok(b) = std::fs::read(p) {
                    buf.extend_from_slice(&b);
                }
            }
            if std::fs::write(&combined, &buf).is_ok() {
                if let Some(v) = ffprobe_count(&combined) {
                    let (frames, codec) = frames_and_codec(&v);
                    probe.frames = frames;
                    if probe.codec.is_empty() {
                        probe.codec = codec;
                    }
                }
                if probe.frames.is_none() {
                    probe.frames = ffmpeg_frame_count(&combined);
                }
                if probe.frames.is_none() {
                    if let Some(v) = ffprobe_streams(&combined) {
                        probe.codec = codec_desc_plain(&v);
                        note_parts.push("segments probe but frame count failed".to_string());
                    }
                }
                let _ = std::fs::remove_file(&combined);
            }
        }
        if let Some(ip) = init_path {
            let _ = std::fs::remove_file(ip);
        }
        for p in seg_paths {
            let _ = std::fs::remove_file(p);
        }
        probe.note = note_parts.join("; ");
    }

    /// MP4: first ~1 MB via proxy range request + ffprobe; if the
    /// partial file is inconclusive, fetch the whole file (capped) once.
    async fn probe_mp4(ctx: &mut ProbeCtx, proxy_url: &str, tag: &str, probe: &mut StreamProbe) {
        let path = ctx.scratch.join(format!("{tag}-part.mp4"));
        match proxy_get(&ctx.pclient, proxy_url, Some("bytes=0-1048575")).await {
            Ok((status, bytes)) if (status == 200 || status == 206) && !bytes.is_empty() => {
                probe.manifest_ok = true;
                probe.segments_tried = 1;
                probe.segments_ok = 1;
                if std::fs::write(&path, &bytes).is_ok() {
                    if let Some(v) = ffprobe_count(&path) {
                        let (frames, codec) = frames_and_codec(&v);
                        probe.frames = frames;
                        probe.codec = codec;
                    }
                    if probe.frames.is_none() {
                        probe.frames = ffmpeg_frame_count(&path);
                    }
                    if probe.frames.is_none() {
                        if let Some(v) = ffprobe_streams(&path) {
                            probe.codec = codec_desc_plain(&v);
                            probe.note =
                                "partial (1 MB) file probes but no frames decoded yet".to_string();
                        } else {
                            probe.note =
                                "partial (1 MB) file does not ffprobe (moov may be at file end)"
                                    .to_string();
                        }
                    }
                    let _ = std::fs::remove_file(&path);
                }
                if probe.frames.is_some() {
                    return;
                }
                // Full fetch (cap 200 MB) as a second attempt.
                match proxy_get(&ctx.pclient, proxy_url, None).await {
                    Ok((200, full)) if full.len() < 200_000_000 => {
                        let full_path = ctx.scratch.join(format!("{tag}-full.mp4"));
                        if std::fs::write(&full_path, &full).is_ok() {
                            if let Some(v) = ffprobe_count(&full_path) {
                                let (frames, codec) = frames_and_codec(&v);
                                probe.frames = frames;
                                probe.codec = codec;
                            }
                            if probe.frames.is_none() {
                                probe.frames = ffmpeg_frame_count(&full_path);
                            }
                            if probe.frames.is_none() {
                                probe.note = format!(
                                    "{}; full file ({} bytes) also yields no frames",
                                    probe.note,
                                    full.len()
                                );
                            } else {
                                probe.note =
                                    format!("frames from full file ({} bytes)", full.len());
                            }
                            let _ = std::fs::remove_file(&full_path);
                        }
                    }
                    Ok((s, _)) => probe.note = format!("{}; full fetch HTTP {s}", probe.note),
                    Err(e) => probe.note = format!("{}; full fetch failed: {e}", probe.note),
                }
            }
            Ok((s, _)) => probe.note = format!("MP4 range fetch HTTP {s}"),
            Err(e) => probe.note = format!("MP4 fetch failed: {e}"),
        }
    }

    fn event_label(ev: &serde_json::Value) -> String {
        let team = |k: &str| {
            ev.get(k)
                .and_then(|t| t.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string()
        };
        let t1 = team("team1");
        let t2 = team("team2");
        let tourn = ev
            .get("tournament")
            .and_then(|t| t.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        if !t1.is_empty() && !t2.is_empty() {
            format!("{t1} vs {t2} [{tourn}]")
        } else {
            ev.get("event")
                .and_then(|e| e.get("name"))
                .and_then(|v| v.as_str())
                .unwrap_or("?")
                .to_string()
        }
    }

    fn event_sport(ev: &serde_json::Value) -> String {
        ev.get("sport")
            .and_then(|s| s.get("name"))
            .and_then(|v| v.as_str())
            .unwrap_or("?")
            .to_string()
    }

    /// (label, sport, [(server title, stream_type, token)]) for live
    /// events carrying at least one token.
    #[allow(clippy::type_complexity)]
    fn live_events_with_tokens(
        feed: &serde_json::Value,
    ) -> Vec<(String, String, Vec<(String, String, String)>)> {
        let mut out = Vec::new();
        let Some(events) = feed.get("live").and_then(|v| v.as_array()) else {
            return out;
        };
        for ev in events {
            let mut streams = Vec::new();
            if let Some(list) = ev.get("streams").and_then(|v| v.as_array()) {
                for s in list {
                    let token = s
                        .get("stream_url")
                        .and_then(|v| v.as_str())
                        .filter(|t| !t.trim().is_empty())
                        .map(|t| t.to_string())
                        .or_else(|| {
                            s.get("stream_url_n")
                                .and_then(|v| v.as_str())
                                .filter(|t| !t.trim().is_empty())
                                .map(|t| t.to_string())
                        });
                    if let Some(t) = token {
                        streams.push((
                            s.get("title")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            s.get("stream_type")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                            t,
                        ));
                    }
                }
            }
            if !streams.is_empty() {
                out.push((event_label(ev), event_sport(ev), streams));
            }
        }
        out
    }

    /// (channel name, [(server title, stream_type, token)]) for channels
    /// carrying at least one token.
    #[allow(clippy::type_complexity)]
    fn channels_with_tokens(
        feed: &serde_json::Value,
    ) -> Vec<(String, Vec<(String, String, String)>)> {
        let mut out = Vec::new();
        let source = feed.get("data").unwrap_or(feed);
        let Some(cats) = source.get("categories").and_then(|v| v.as_array()) else {
            return out;
        };
        for cat in cats {
            let Some(channels) = cat.get("channels").and_then(|v| v.as_array()) else {
                continue;
            };
            for ch in channels {
                let name = ch
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let mut streams = Vec::new();
                if let Some(list) = ch.get("streams").and_then(|v| v.as_array()) {
                    for s in list {
                        let token = s
                            .get("stream_url")
                            .and_then(|v| v.as_str())
                            .filter(|t| !t.trim().is_empty())
                            .map(|t| t.to_string())
                            .or_else(|| {
                                s.get("stream_url_n")
                                    .and_then(|v| v.as_str())
                                    .filter(|t| !t.trim().is_empty())
                                    .map(|t| t.to_string())
                            });
                        if let Some(t) = token {
                            streams.push((
                                s.get("title")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                s.get("stream_type")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("")
                                    .to_string(),
                                t,
                            ));
                        }
                    }
                }
                if !streams.is_empty() {
                    out.push((name, streams));
                }
            }
        }
        out
    }

    fn print_probe(p: &StreamProbe) {
        println!(
            "  [{}] {} ({}) | server={} | kind={} | resolved={} manifest={} segs={}/{} frames={} codec={} {}",
            if p.ok() { "OK " } else { "FAIL" },
            p.label,
            p.sport,
            if p.server.is_empty() { "(unnamed)" } else { &p.server },
            p.kind,
            p.resolved,
            p.manifest_ok,
            p.segments_ok,
            p.segments_tried,
            p.frames.map(|f| f.to_string()).unwrap_or_else(|| "-".to_string()),
            if p.codec.is_empty() { "-" } else { &p.codec },
            if p.note.is_empty() { String::new() } else { format!("// {}", p.note) },
        );
    }

    fn print_summary(title: &str, probes: &[StreamProbe]) {
        let total = probes.len();
        let ok = probes.iter().filter(|p| p.ok()).count();
        println!("\n=== {title}: {ok} of {total} stream OK ===");
        for kind in ["hls", "dash", "mp4", "n/a"] {
            let ks: Vec<&StreamProbe> = probes.iter().filter(|p| p.kind == kind).collect();
            if !ks.is_empty() {
                let kok = ks.iter().filter(|p| p.ok()).count();
                println!("  {kind}: {kok} of {} OK", ks.len());
            }
        }
        for p in probes {
            println!(
                "  {} | {} | {} | {}",
                if p.ok() { "OK  " } else { "FAIL" },
                p.label,
                if p.server.is_empty() {
                    "(unnamed)"
                } else {
                    &p.server
                },
                p.kind,
            );
        }
    }

    /// Task 1: DASH decode probe. The feed's `stream_type` hint is not
    /// trusted (live DASH streams have been listed as other types), so
    /// each live token stream is resolved + sniffed first and the DASH
    /// ones are probed. Target: 3 different live events (mixed sports
    /// when the feed allows); if the feed currently carries fewer DASH
    /// streams, that is reported, not invented.
    #[tokio::test]
    #[ignore]
    #[allow(clippy::type_complexity)]
    async fn probe_dash_decode() {
        use crate::feeds::load_live_feed_mirror;
        let mut ctx = probe_setup().await;
        let feed = load_live_feed_mirror(&ctx.client)
            .await
            .expect("mirror live feed loads");
        let events = live_events_with_tokens(&feed);
        println!("live events with tokens: {}", events.len());
        // Sport-diverse order: one event per sport first, then the rest.
        let mut ordered: Vec<(String, String, Vec<(String, String, String)>)> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for ev in &events {
            if !seen.contains(&ev.1) {
                seen.push(ev.1.clone());
                ordered.push(ev.clone());
            }
        }
        for ev in &events {
            if !ordered.iter().any(|p| p.0 == ev.0) {
                ordered.push(ev.clone());
            }
        }
        let mut probes: Vec<StreamProbe> = Vec::new();
        let mut dash_events = 0usize;
        let mut sniffed: Vec<(String, String)> = Vec::new(); // (label, kind)
        for (i, (label, sport, streams)) in ordered.iter().enumerate() {
            if dash_events >= 3 {
                break;
            }
            for (j, (server, stype, token)) in streams.iter().enumerate() {
                if dash_events >= 3 {
                    break;
                }
                println!(" resolving {label} / {server} (hint={stype}) ...");
                let (proxy_url, kind, _url, _headers) =
                    match resolve_for_probe(&mut ctx, token, stype).await {
                        Ok(r) => r,
                        Err(e) => {
                            println!("  resolve failed: {e}");
                            probes.push(StreamProbe::failed(
                                label,
                                sport,
                                server,
                                format!("resolve failed: {e}"),
                            ));
                            continue;
                        }
                    };
                sniffed.push((label.clone(), kind.as_str().to_string()));
                if kind != StreamKind::Dash {
                    println!(
                        "  sniffed kind={} (not DASH, skipping decode probe)",
                        kind.as_str()
                    );
                    continue;
                }
                dash_events += 1;
                let tag = format!("dash-{i}-{j}");
                let mut p = StreamProbe {
                    label: label.clone(),
                    sport: sport.clone(),
                    server: server.clone(),
                    kind: "dash".to_string(),
                    resolved: true,
                    manifest_ok: false,
                    segments_ok: 0,
                    segments_tried: 0,
                    frames: None,
                    codec: String::new(),
                    note: String::new(),
                };
                println!(" probing DASH {label} / {server} ...");
                probe_dash(&mut ctx, &proxy_url, &tag, &mut p).await;
                print_probe(&p);
                probes.push(p);
            }
        }
        println!("sniffed kinds across live token streams:");
        for (label, kind) in &sniffed {
            println!("  {label}: {kind}");
        }
        print_summary("TASK 1 — DASH decode probe", &probes);
        println!("DASH events probed: {dash_events} (target 3)");
        assert!(
            !probes.is_empty(),
            "no live token stream could be resolved at all"
        );
    }

    /// Keepalive helper for the dash.js-in-WebKit check (Worker A):
    /// resolve the first live DASH stream, print its loopback proxy
    /// URL, then sleep so the proxy stays up while an external
    /// dash.js client loads the rewritten manifest through it. The
    /// proxy URL is printed only to this test's own stdout — it
    /// carries a random session token and must not be copied into any
    /// report or file outside scratch.
    #[tokio::test]
    #[ignore]
    async fn probe_dash_keepalive() {
        use crate::feeds::load_live_feed_mirror;
        let mut ctx = probe_setup().await;
        let feed = load_live_feed_mirror(&ctx.client)
            .await
            .expect("mirror live feed loads");
        let events = live_events_with_tokens(&feed);
        for (label, _sport, streams) in &events {
            for (server, stype, token) in streams {
                let (proxy_url, kind, _url, _headers) =
                    match resolve_for_probe(&mut ctx, token, stype).await {
                        Ok(r) => r,
                        Err(e) => {
                            println!("  resolve failed {label}/{server}: {e}");
                            continue;
                        }
                    };
                println!("KEEPALIVE {label} / {server} kind={}", kind.as_str());
                if kind == StreamKind::Dash {
                    println!("KEEPALIVE proxy_url={proxy_url}");
                    println!("KEEPALIVE ready — sleeping 600s (proxy stays up)");
                    tokio::time::sleep(std::time::Duration::from_secs(600)).await;
                    return;
                }
            }
        }
        println!("KEEPALIVE: no DASH stream found");
    }

    /// Count (total frames, keyframes) in a file via ffprobe show_frames.
    fn ffprobe_frame_kinds(path: &std::path::Path) -> Option<(u64, u64)> {
        let out = std::process::Command::new("timeout")
            .args([
                "180",
                "ffprobe",
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "frame=key_frame",
                "-of",
                "csv=p=0",
            ])
            .arg(path)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut total = 0u64;
        let mut keys = 0u64;
        for line in text.lines() {
            let l = line.trim();
            if l == "0" || l == "1" {
                total += 1;
                if l == "1" {
                    keys += 1;
                }
            }
        }
        Some((total, keys))
    }

    /// Task 1 follow-up: keyframe spacing. For each live DASH stream,
    /// fetch init + the last 24 segments and count total frames and
    /// keyframes in the run. Sparse/absent keyframes explain flaky
    /// cold-start decode (open GOP / long GOP); a healthy stream shows
    /// an IDR every few seconds.
    #[tokio::test]
    #[ignore]
    async fn probe_dash_keyframes() {
        use crate::feeds::load_live_feed_mirror;
        let mut ctx = probe_setup().await;
        let feed = load_live_feed_mirror(&ctx.client)
            .await
            .expect("mirror live feed loads");
        let events = live_events_with_tokens(&feed);
        let mut done = 0;
        for (i, (label, sport, streams)) in events.iter().enumerate() {
            if done >= 3 {
                break;
            }
            for (j, (server, stype, token)) in streams.iter().enumerate() {
                if done >= 3 {
                    break;
                }
                let (proxy_url, kind, _u, _h) =
                    match resolve_for_probe(&mut ctx, token, stype).await {
                        Ok(r) => r,
                        Err(e) => {
                            println!("{label} / {server}: resolve failed: {e}");
                            continue;
                        }
                    };
                if kind != StreamKind::Dash {
                    continue;
                }
                done += 1;
                let tag = format!("kf-{i}-{j}");
                let (status, body) = match proxy_get(&ctx.pclient, &proxy_url, None).await {
                    Ok(r) => r,
                    Err(e) => {
                        println!("{label} / {server}: MPD fetch failed: {e}");
                        continue;
                    }
                };
                if status != 200 {
                    println!("{label} / {server}: MPD HTTP {status}");
                    continue;
                }
                let mpd = String::from_utf8_lossy(&body).into_owned();
                let reps = parse_mpd_video_reps(&mpd);
                if reps.is_empty() {
                    println!("{label} / {server}: no video reps parsed");
                    continue;
                }
                let rep = &reps[0];
                let subst = |u: &str, n: u64, t: u64| {
                    u.replace("$Number$", &n.to_string())
                        .replace("$Time$", &t.to_string())
                        .replace("$RepresentationID$", &rep.id)
                        .replace("$Bandwidth$", &rep.bandwidth)
                };
                let mut pairs: Vec<(u64, u64)> = Vec::new();
                let mut n = rep.start_number;
                let mut cur_t: Option<u64> = None;
                for (t, d, r) in &rep.timeline {
                    let mut tt = *t;
                    if cur_t.is_some() && tt == 0 {
                        tt = cur_t.unwrap();
                    }
                    for _ in 0..=*r {
                        pairs.push((n, tt));
                        n += 1;
                        tt += *d;
                    }
                    cur_t = Some(tt);
                }
                let take = pairs.len().min(24);
                let cands = pairs[pairs.len() - take..].to_vec();
                let mut fetched: Vec<std::path::PathBuf> = Vec::new();
                let mut segs_ok = 0usize;
                if !rep.init.is_empty() {
                    let u = subst(&rep.init, cands[0].0, cands[0].1);
                    let path = ctx.scratch.join(format!("{tag}-init.bin"));
                    if let Ok((200, bytes)) = proxy_get(&ctx.pclient, &u, None).await {
                        if !bytes.is_empty() && std::fs::write(&path, &bytes).is_ok() {
                            fetched.push(path);
                        }
                    }
                }
                for (k, (num, tm)) in cands.iter().enumerate() {
                    let u = subst(&rep.media, *num, *tm);
                    let path = ctx.scratch.join(format!("{tag}-seg{k}.m4s"));
                    if let Ok((200, bytes)) = proxy_get(&ctx.pclient, &u, None).await {
                        if !bytes.is_empty() && std::fs::write(&path, &bytes).is_ok() {
                            segs_ok += 1;
                            fetched.push(path);
                        }
                    }
                }
                let combined = ctx.scratch.join(format!("{tag}-combined.mp4"));
                let mut buf: Vec<u8> = Vec::new();
                for p in &fetched {
                    if let Ok(b) = std::fs::read(p) {
                        buf.extend_from_slice(&b);
                    }
                }
                let _ = std::fs::write(&combined, &buf);
                let counted = ffprobe_count(&combined);
                let (cframes, codec) = counted
                    .as_ref()
                    .map(frames_and_codec)
                    .unwrap_or((None, String::new()));
                let kinds = ffprobe_frame_kinds(&combined);
                let lenient = ffmpeg_lenient_frame_count(&combined);
                let streams_desc = ffprobe_streams(&combined)
                    .map(|v| codec_desc_plain(&v))
                    .unwrap_or_default();
                println!(
                    "{label} ({sport}) / {server}: segs {segs_ok}/{} counted_frames={} codec={} show_frames={:?} lenient_frames={} streams={}",
                    cands.len(),
                    cframes.map(|f| f.to_string()).unwrap_or_else(|| "-".to_string()),
                    codec,
                    kinds.map(|(t, k)| format!("total={t} keyframes={k}")).unwrap_or_else(|| "-".to_string()),
                    lenient.map(|f| f.to_string()).unwrap_or_else(|| "-".to_string()),
                    streams_desc,
                );
                let _ = std::fs::remove_file(&combined);
                for p in fetched {
                    let _ = std::fs::remove_file(p);
                }
            }
        }
        println!("DASH streams keyframe-probed: {done}");
        assert!(done > 0, "no live DASH stream found to keyframe-probe");
    }

    /// Box-level check of one channel DASH init: is the video sample
    /// entry `avc1` (clear) or `encv` (encrypted), and is a `pssh`
    /// box present? Decides whether a stream whose segments decode
    /// clean in ffmpeg is clear-but-protection-signalled or actually
    /// encrypted. Prints names/kinds/counts only, no URLs.
    #[tokio::test]
    #[ignore]
    async fn probe_dash_init_boxes() {
        use crate::feeds::load_channels_feed_mirror;
        let mut ctx = probe_setup().await;
        let feed = load_channels_feed_mirror(&ctx.client)
            .await
            .expect("mirror channels feed loads");
        let channels = channels_with_tokens(&feed);
        println!("channels with tokens: {}", channels.len());
        // Prefer DAZN 1 (the clean-decode control), else any DASH channel.
        let mut target: Option<(String, String, String, String)> = None;
        'outer: for (name, streams) in &channels {
            for (server, stype, token) in streams {
                if server.to_ascii_lowercase().contains("dazn 1") {
                    target = Some((name.clone(), server.clone(), stype.clone(), token.clone()));
                    break 'outer;
                }
            }
        }
        if target.is_none() {
            'outer2: for (name, streams) in &channels {
                for (server, stype, token) in streams {
                    let (_proxy_url, kind, _u, _h) =
                        match resolve_for_probe(&mut ctx, token, stype).await {
                            Ok(r) => r,
                            Err(_) => continue,
                        };
                    if kind == StreamKind::Dash {
                        target = Some((name.clone(), server.clone(), stype.clone(), token.clone()));
                        break 'outer2;
                    }
                }
            }
        }
        let (name, server, stype, token) = target.expect("a DASH channel exists");
        println!("target channel: {name} / {server}");
        let (proxy_url, kind, _u, _h) = resolve_for_probe(&mut ctx, &token, &stype)
            .await
            .expect("resolve works");
        assert_eq!(kind, StreamKind::Dash, "target is DASH");
        let (status, body) = proxy_get(&ctx.pclient, &proxy_url, None)
            .await
            .expect("MPD fetch");
        assert_eq!(status, 200, "MPD HTTP {status}");
        let mpd = String::from_utf8_lossy(&body).into_owned();
        let has_cp = mpd.contains("ContentProtection");
        println!("MPD has ContentProtection element: {has_cp}");
        let reps = parse_mpd_video_reps(&mpd);
        let rep = reps.first().expect("video rep");
        let subst = |u: &str, n: u64, t: u64| {
            u.replace("$Number$", &n.to_string())
                .replace("$Time$", &t.to_string())
                .replace("$RepresentationID$", &rep.id)
                .replace("$Bandwidth$", &rep.bandwidth)
        };
        let mut pairs: Vec<(u64, u64)> = Vec::new();
        let mut n = rep.start_number;
        let mut cur_t: Option<u64> = None;
        for (t, d, r) in &rep.timeline {
            let mut tt = *t;
            if cur_t.is_some() && tt == 0 {
                tt = cur_t.unwrap();
            }
            for _ in 0..=*r {
                pairs.push((n, tt));
                n += 1;
                tt += *d;
            }
            cur_t = Some(tt);
        }
        let (num, tm) = *pairs.last().expect("timeline non-empty");
        let mut init_bytes: Vec<u8> = Vec::new();
        if !rep.init.is_empty() {
            let u = subst(&rep.init, num, tm);
            if let Ok((200, bytes)) = proxy_get(&ctx.pclient, &u, None).await {
                init_bytes = bytes;
            }
        }
        println!("init bytes={}", init_bytes.len());
        // Minimal box scan: top-level types, stsd entry type, pssh count.
        let mut off = 0usize;
        let mut top: Vec<String> = Vec::new();
        let mut pssh = 0usize;
        let mut entry = String::new();
        while off + 8 <= init_bytes.len() {
            let size = u32::from_be_bytes(init_bytes[off..off + 4].try_into().unwrap()) as usize;
            let typ = String::from_utf8_lossy(&init_bytes[off + 4..off + 8]).into_owned();
            if size < 8 || off + size > init_bytes.len() {
                break;
            }
            top.push(typ.clone());
            let body = &init_bytes[off + 8..off + size];
            if typ == "moov" {
                // Find stsd entry type + pssh inside moov.
                let mut j = 0usize;
                while j + 8 <= body.len() {
                    if &body[j + 4..j + 8] == b"pssh" {
                        pssh += 1;
                    }
                    if &body[j + 4..j + 8] == b"stsd" && j + 16 <= body.len() {
                        entry = String::from_utf8_lossy(&body[j + 16..j + 20]).into_owned();
                    }
                    j += 1;
                }
            }
            off += size;
        }
        println!(
            "init top boxes={top:?} pssh_in_moov={pssh} stsd_entry={entry} ffprobe={}",
            {
                let p = ctx.scratch.join("init-box-check.bin");
                let _ = std::fs::write(&p, &init_bytes);
                let d = ffprobe_streams(&p)
                    .map(|v| codec_desc_plain(&v))
                    .unwrap_or_default();
                let _ = std::fs::remove_file(&p);
                d
            }
        );
    }

    /// Worker A (2026-12-03): parse the pssh boxes of a LIVE event DASH
    /// init segment. Resolves live-event tokens until a DASH stream is
    /// found, fetches its init segment through the loopback proxy, and
    /// fully parses every pssh box in memory: system IDs, Widevine key
    /// IDs, and the PlayReady header object (incl. any LA_URL). Prints
    /// only DRM metadata (system IDs, key IDs, license-server host/path)
    /// — no stream URLs, no keys, no tokens. Nothing is written to disk.
    #[tokio::test]
    #[ignore]
    async fn probe_dash_pssh_parse() {
        use crate::feeds::load_live_feed_mirror;
        let mut ctx = probe_setup().await;
        let feed = load_live_feed_mirror(&ctx.client)
            .await
            .expect("mirror live feed loads");
        let events = live_events_with_tokens(&feed);
        println!("live events with tokens: {}", events.len());
        let mut init_bytes: Option<Vec<u8>> = None;
        let mut mpd_text = String::new();
        let mut found = String::new();
        'outer: for (label, sport, streams) in &events {
            for (server, stype, token) in streams {
                let (proxy_url, kind, _u, _h) =
                    match resolve_for_probe(&mut ctx, token, stype).await {
                        Ok(r) => r,
                        Err(e) => {
                            println!("  resolve fail {label} / {server}: {e}");
                            continue;
                        }
                    };
                if kind != StreamKind::Dash {
                    println!("  skip {label} / {server}: kind {}", kind.as_str());
                    continue;
                }
                let (status, body) = proxy_get(&ctx.pclient, &proxy_url, None)
                    .await
                    .expect("MPD fetch");
                if status != 200 {
                    println!("  MPD HTTP {status} for {label} / {server}");
                    continue;
                }
                let mpd = String::from_utf8_lossy(&body).into_owned();
                let reps = parse_mpd_video_reps(&mpd);
                let Some(rep) = reps.first() else {
                    println!("  no video reps for {label} / {server}");
                    continue;
                };
                // Live-edge segment number/time from the timeline.
                let mut pairs: Vec<(u64, u64)> = Vec::new();
                let mut n = rep.start_number;
                let mut cur_t: Option<u64> = None;
                for (t, d, r) in &rep.timeline {
                    let mut tt = *t;
                    if cur_t.is_some() && tt == 0 {
                        tt = cur_t.unwrap();
                    }
                    for _ in 0..=*r {
                        pairs.push((n, tt));
                        n += 1;
                        tt += *d;
                    }
                    cur_t = Some(tt);
                }
                let Some((num, tm)) = pairs.last().copied() else {
                    continue;
                };
                let subst = |u: &str| {
                    u.replace("$Number$", &num.to_string())
                        .replace("$Time$", &tm.to_string())
                        .replace("$RepresentationID$", &rep.id)
                        .replace("$Bandwidth$", &rep.bandwidth)
                };
                if rep.init.is_empty() {
                    println!("  no init template for {label} / {server}");
                    continue;
                }
                match proxy_get(&ctx.pclient, &subst(&rep.init), None).await {
                    Ok((200, bytes)) if !bytes.is_empty() => {
                        init_bytes = Some(bytes);
                        mpd_text = mpd;
                        found = format!("{label} [{sport}] / {server} rep={}", rep.id);
                        break 'outer;
                    }
                    Ok((s, _)) => println!("  init HTTP {s} for {label} / {server}"),
                    Err(e) => println!("  init fetch fail for {label} / {server}: {e}"),
                }
            }
        }
        let init_bytes = init_bytes.expect("no live DASH init segment fetched");
        println!("target: {found}");
        println!("init bytes={}", init_bytes.len());

        // --- MPD ContentProtection elements (structure only) ---
        let mut rest = mpd_text.as_str();
        let mut cp_count = 0;
        while let Some(i) = rest.find("<ContentProtection") {
            let seg = &rest[i..];
            let end = seg.find('>').unwrap_or(seg.len());
            let tag = &seg[..end];
            let scheme = attr_values(tag, "schemeIdUri=\"")
                .into_iter()
                .next()
                .unwrap_or_default();
            let value = attr_values(tag, "value=\"")
                .into_iter()
                .next()
                .unwrap_or_default();
            let has_pssh =
                seg[..seg.find("</ContentProtection>").unwrap_or(seg.len())].contains("cenc:pssh");
            println!("  MPD ContentProtection #{cp_count}: scheme={scheme} value={value} has_cenc_pssh={has_pssh}");
            cp_count += 1;
            rest = &seg[end..];
        }
        println!("MPD ContentProtection elements: {cp_count}");

        // --- pssh box scan over the whole init segment ---
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        let fmt_uuid = |b: &[u8]| {
            format!(
                "{}-{}-{}-{}-{}",
                hex(&b[0..4]),
                hex(&b[4..6]),
                hex(&b[6..8]),
                hex(&b[8..10]),
                hex(&b[10..16])
            )
        };
        let mut off = 0usize;
        let mut pssh_count = 0usize;
        while off + 8 <= init_bytes.len() {
            // Find next "pssh" box header by scanning for the type bytes.
            let Some(rel) = init_bytes[off..].windows(4).position(|w| w == b"pssh") else {
                break;
            };
            let typ_off = off + rel;
            if typ_off < 4 {
                off = typ_off + 4;
                continue;
            }
            let size =
                u32::from_be_bytes(init_bytes[typ_off - 4..typ_off].try_into().unwrap()) as usize;
            if size < 32 || typ_off - 4 + size > init_bytes.len() {
                off = typ_off + 4;
                continue;
            }
            let body = &init_bytes[typ_off + 4..typ_off - 4 + size];
            let version = body[0];
            let system_id = &body[4..20];
            let sys = fmt_uuid(system_id);
            println!("pssh #{pssh_count}: size={size} version={version} system_id={sys}");
            if version == 1 {
                let kid_count = u32::from_be_bytes(body[20..24].try_into().unwrap());
                println!("  version=1 kid_count={kid_count}");
                for k in 0..kid_count as usize {
                    let s = 24 + k * 16;
                    if s + 16 <= body.len() {
                        println!("  KID[{k}]={}", hex(&body[s..s + 16]));
                    }
                }
                let data_off = 24 + kid_count as usize * 16;
                if data_off + 4 <= body.len() {
                    let dlen = u32::from_be_bytes(body[data_off..data_off + 4].try_into().unwrap())
                        as usize;
                    println!("  data_len={dlen}");
                    parse_pssh_data(&body[data_off + 4..], &sys, dlen);
                }
            } else {
                let dlen = u32::from_be_bytes(body[20..24].try_into().unwrap()) as usize;
                println!("  version=0 data_len={dlen}");
                if 24 + dlen <= body.len() {
                    parse_pssh_data(&body[24..24 + dlen], &sys, dlen);
                }
            }
            pssh_count += 1;
            off = typ_off - 4 + size;
        }
        println!("pssh boxes in init segment: {pssh_count}");
        assert!(pssh_count > 0, "expected at least one pssh box");
    }

    /// Parse the data payload of one pssh box. Widevine v0 data is a
    /// protobuf (field 2 = key_id, 16 bytes); PlayReady data is a
    /// PlayReady object (LE length + record count, record type 1 =
    /// Rights Management header, UTF-16LE XML). Prints DRM metadata
    /// only: key IDs and the PlayReady header XML with any LA_URL
    /// reduced to host+path in the caller-facing report (the full XML
    /// is printed here for the worker's own analysis; it contains no
    /// content keys or tokens).
    fn parse_pssh_data(data: &[u8], sys: &str, dlen: usize) {
        let hex = |b: &[u8]| b.iter().map(|x| format!("{x:02x}")).collect::<String>();
        let data = &data[..dlen.min(data.len())];
        if sys == "edef8ba9-79d6-4ace-a3c8-27dcd51d21ed" {
            // Widevine protobuf: scan fields, field 2 wire-type 2 = key_id.
            let mut i = 0usize;
            let mut kids = 0;
            while i < data.len() {
                let (tag, ni) = match read_varint(&data[i..]) {
                    Some(v) => v,
                    None => break,
                };
                i += ni;
                let field = tag >> 3;
                let wire = tag & 7;
                match wire {
                    0 => {
                        let Some((_, n)) = read_varint(&data[i..]) else {
                            break;
                        };
                        i += n;
                    }
                    2 => {
                        let Some((len, n)) = read_varint(&data[i..]) else {
                            break;
                        };
                        i += n;
                        if i + len as usize > data.len() {
                            break;
                        }
                        let val = &data[i..i + len as usize];
                        if field == 2 && len == 16 {
                            println!("  Widevine KID[{kids}]={}", hex(val));
                            kids += 1;
                        } else if field == 2 {
                            println!("  Widevine field2 len={len} hex={}", hex(val));
                        }
                        i += len as usize;
                    }
                    5 => {
                        i += 4;
                    }
                    1 => {
                        i += 8;
                    }
                    _ => break,
                }
            }
            if kids == 0 {
                println!(
                    "  Widevine: no 16-byte key_id field found in protobuf ({} bytes)",
                    data.len()
                );
            }
        } else if sys.starts_with("9a04f079-9840-4286-ab92-") {
            // PlayReady object (note: these streams carry the
            // non-standard system ID ...e65be0885f95, not the usual
            // ...e65e5a9b98a9 — same value in MPD and init segment).
            // PlayReady object: u32 LE total length, u16 LE record count.
            if data.len() < 6 {
                println!("  PlayReady: data too short ({} bytes)", data.len());
                return;
            }
            let total = u32::from_le_bytes(data[0..4].try_into().unwrap());
            let count = u16::from_le_bytes(data[4..6].try_into().unwrap());
            println!("  PlayReady object: total_len={total} record_count={count}");
            let mut p = 6usize;
            for r in 0..count as usize {
                if p + 4 > data.len() {
                    println!("  PlayReady record {r}: truncated header");
                    break;
                }
                let rtype = u16::from_le_bytes(data[p..p + 2].try_into().unwrap());
                let rlen = u16::from_le_bytes(data[p + 2..p + 4].try_into().unwrap()) as usize;
                println!("  PlayReady record {r}: type={rtype} len={rlen}");
                let val = &data[p + 4..(p + 4 + rlen).min(data.len())];
                if rtype == 1 {
                    // UTF-16LE XML header.
                    let units: Vec<u16> = val
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|c| u16::from_le_bytes([c[0], c[1]]))
                        .collect();
                    let xml = String::from_utf16_lossy(&units);
                    println!("  PlayReady RM header XML:\n{xml}");
                } else {
                    println!(
                        "  PlayReady record {r} raw hex (first 128 B): {}",
                        hex(&val[..val.len().min(128)])
                    );
                }
                p += 4 + rlen;
            }
        } else {
            println!(
                "  unknown system {sys}: data first 64 B hex={}",
                hex(&data[..data.len().min(64)])
            );
        }
    }

    fn read_varint(b: &[u8]) -> Option<(u64, usize)> {
        let mut v: u64 = 0;
        for (i, &byte) in b.iter().take(10).enumerate() {
            v |= ((byte & 0x7f) as u64) << (7 * i);
            if byte & 0x80 == 0 {
                return Some((v, i + 1));
            }
        }
        None
    }

    /// Worker A (2026-12-03): dump the STRUCTURE of a tv_link `op=open`
    /// response for a live DASH token — top-level keys, value types and
    /// lengths only — to learn whether the backend supplies DRM fields
    /// (drmScheme / drmLicense / drmKey / drmKeyId) alongside `url`.
    /// Also reports whether the resolved URL itself carries drm query
    /// params (names only). Prints no URLs, keys, tokens or blobs.
    #[tokio::test]
    #[ignore]
    async fn probe_dash_resolve_drm_fields() {
        use crate::feeds::load_live_feed_mirror;
        let mut ctx = probe_setup().await;
        let feed = load_live_feed_mirror(&ctx.client)
            .await
            .expect("mirror live feed loads");
        let events = live_events_with_tokens(&feed);
        println!("live events with tokens: {}", events.len());
        let mut done = 0;
        // Known pssh KID (hex) from probe_dash_pssh_parse on the same
        // event family — used only for boolean equality checks below.
        let pssh_kid = "69a5aa835a061ce64a630d1046727e40";
        let mut licenses: Vec<String> = Vec::new();
        'outer: for (label, sport, streams) in &events {
            for (server, stype, token) in streams {
                // Resolve normally first (proves the token works + kind).
                let (proxy_url, kind, url, _h) =
                    match resolve_for_probe(&mut ctx, token, stype).await {
                        Ok(r) => r,
                        Err(e) => {
                            println!("  resolve fail {label} / {server}: {e}");
                            continue;
                        }
                    };
                if kind != StreamKind::Dash {
                    continue;
                }
                println!("target: {label} [{sport}] / {server} kind=dash");
                // Resolved URL query params: names only, plus the DRM
                // scheme value and the license URL's host+path only
                // (never the full value: it may carry tokens).
                let qparams: Vec<String> = url
                    .split_once('?')
                    .map(|(_, q)| {
                        q.split('&')
                            .filter_map(|p| p.split_once('=').map(|(k, _)| k.to_string()))
                            .collect()
                    })
                    .unwrap_or_default();
                println!("  resolved url query param names: {qparams:?}");
                println!("  resolved url host-present: {}", url.contains("://"));
                if let Some((_, q)) = url.split_once('?') {
                    for pair in q.split('&') {
                        if let Some((k, v)) = pair.split_once('=') {
                            let key = percent_decode(k);
                            let key = key.trim_start_matches('|');
                            if key == "drmScheme" {
                                println!("  drmScheme value: {}", percent_decode(v));
                            } else if key == "drmLicense" {
                                let dec1 = percent_decode(v);
                                licenses.push(dec1.clone());
                                let is_kid_key = {
                                    let parts: Vec<&str> = dec1.split(':').collect();
                                    parts.len() == 2
                                        && parts[0].len() == 32
                                        && parts[1].len() == 32
                                        && parts
                                            .iter()
                                            .all(|p| p.chars().all(|c| c.is_ascii_hexdigit()))
                                };
                                let kid_matches_pssh = dec1
                                    .split(':')
                                    .next()
                                    .map(|kid| kid.eq_ignore_ascii_case(pssh_kid))
                                    .unwrap_or(false);
                                println!(
                                    "  drmLicense: len={} shape_hexkid_hexkey={} kid_matches_pssh_kid={}",
                                    dec1.len(),
                                    is_kid_key,
                                    kid_matches_pssh
                                );
                                let dec2 = percent_decode(&dec1);
                                for (round, dec) in [("decode1", &dec1), ("decode2", &dec2)] {
                                    let host_path = dec.split("://").nth(1).map(|rest| {
                                        let (h, p) = match rest.split_once('/') {
                                            Some((h, p)) => (h, format!("/{p}")),
                                            None => (rest, String::new()),
                                        };
                                        let p =
                                            p.split(['?', '#']).next().unwrap_or("").to_string();
                                        format!("{h}{p}")
                                    });
                                    println!(
                                        "  drmLicense {round}: len={} has_scheme={} host+path={}",
                                        dec.len(),
                                        dec.contains("://"),
                                        host_path.unwrap_or_else(|| "-".to_string())
                                    );
                                }
                            }
                        }
                    }
                }
                let _ = proxy_url;
                // Raw tv_link open: fresh pass, then POST op=open, dump keys.
                let pass = match tv_link_pass(&ctx.client, &ctx.cfg, &mut ctx.state, false).await {
                    Ok(p) => p,
                    Err(e) => {
                        println!("  note: tv_link pass failed ({e}); skipping key dump");
                        done += 1;
                        if done >= 2 {
                            break 'outer;
                        }
                        continue;
                    }
                };
                let body = serde_json::json!({"op": "open", "app_key": APP_KEY, "pass": pass, "blob": token});
                let mut raw: Option<String> = None;
                for host in ctx.cfg.tv_link_hosts() {
                    match post_json(&ctx.client, &host, &body)
                        .timeout(std::time::Duration::from_secs(15))
                        .send()
                        .await
                    {
                        Ok(resp) if resp.status().is_success() => {
                            if let Ok(t) = resp.text().await {
                                raw = Some(t);
                                break;
                            }
                        }
                        _ => continue,
                    }
                }
                let raw = match raw {
                    Some(t) => t,
                    None => {
                        println!("  note: raw tv_link re-open failed (transient); skipping key dump for this stream");
                        done += 1;
                        if done >= 2 {
                            break 'outer;
                        }
                        continue;
                    }
                };
                let v: serde_json::Value =
                    serde_json::from_str(&raw).expect("open response is JSON");
                let obj = v.as_object().expect("open response is an object");
                println!("  tv_link open top-level keys ({}):", obj.len());
                for (k, val) in obj {
                    match val {
                        serde_json::Value::String(s) => {
                            let host_part = s
                                .split("://")
                                .nth(1)
                                .map(|rest| {
                                    rest.split(['/', '?', '#']).next().unwrap_or("").to_string()
                                })
                                .filter(|h| !h.is_empty());
                            println!(
                                "    {k}: string len={} url_host={}",
                                s.len(),
                                host_part.unwrap_or_else(|| "-".to_string())
                            );
                        }
                        serde_json::Value::Bool(b) => println!("    {k}: bool {b}"),
                        serde_json::Value::Number(n) => println!("    {k}: number {n}"),
                        serde_json::Value::Null => println!("    {k}: null"),
                        serde_json::Value::Array(a) => {
                            println!("    {k}: array len={}", a.len())
                        }
                        serde_json::Value::Object(o) => {
                            println!("    {k}: object keys={:?}", o.keys().collect::<Vec<_>>())
                        }
                    }
                }
                done += 1;
                if done >= 2 {
                    break 'outer;
                }
            }
        }
        assert!(done > 0, "no live DASH token resolved");
        if licenses.len() > 1 {
            println!(
                "  drmLicense identical across {} streams: {}",
                licenses.len(),
                licenses.windows(2).all(|w| w[0] == w[1])
            );
        }
    }

    /// Worker (Phase 2, ignored, needs network): resolve live DASH
    /// tokens, run `extract_drm` on each raw resolved URL, and prove
    /// the cleaned URL still fetches an MPD through the loopback proxy
    /// — with the ClearKey ContentProtection injected. Prints
    /// counts/booleans only: no URLs, keys, tokens, or license values.
    #[tokio::test]
    #[ignore]
    async fn probe_drm_extract_live() {
        use crate::feeds::load_live_feed_mirror;
        let mut ctx = probe_setup().await;
        let feed = load_live_feed_mirror(&ctx.client)
            .await
            .expect("mirror live feed loads");
        let events = live_events_with_tokens(&feed);
        let mut dash_total = 0usize;
        let mut clearkey = 0usize;
        let mut widevine = 0usize;
        let mut cleaned_mpd_ok = 0usize;
        let mut injected_ok = 0usize;
        'outer: for (label, _sport, streams) in &events {
            for (server, stype, token) in streams {
                let (_proxy_url, kind, url, headers) =
                    match resolve_for_probe(&mut ctx, token, stype).await {
                        Ok(r) => r,
                        Err(e) => {
                            println!("  resolve fail {label} / {server}: {e}");
                            continue;
                        }
                    };
                if kind != StreamKind::Dash {
                    continue;
                }
                dash_total += 1;
                let (clean, drm) = extract_drm(&url);
                // The cleaned URL must not carry DRM params any more.
                assert!(
                    !clean.to_ascii_lowercase().contains("drmscheme")
                        && !clean.to_ascii_lowercase().contains("drmlicense"),
                    "cleaned URL still carries DRM params"
                );
                match drm.as_ref().map(|d| d.scheme.as_str()) {
                    Some("clearkey") => {
                        clearkey += 1;
                        let d = drm.as_ref().expect("clearkey drm");
                        assert!(!d.keys.is_empty(), "clearkey with no keys");
                        assert!(d
                            .keys
                            .iter()
                            .all(|p| p.kid.len() == 32 && p.key.len() == 32));
                    }
                    Some("widevine") => widevine += 1,
                    Some(other) => {
                        println!("  unexpected scheme {other} for {label} / {server}")
                    }
                    None => println!("  no DRM params for {label} / {server}"),
                }
                // Cleaned URL through the proxy (with the drm
                // attached): the MPD must still fetch, and carry the
                // injected ClearKey ContentProtection.
                let (proxy_url, _tok) = hls::register_session(
                    &ctx.proxy,
                    clean,
                    headers.clone(),
                    StreamKind::Dash,
                    drm,
                );
                match proxy_get(&ctx.pclient, &proxy_url, None).await {
                    Ok((200, body)) => {
                        let mpd = String::from_utf8_lossy(&body).into_owned();
                        if mpd.contains("<MPD") {
                            cleaned_mpd_ok += 1;
                            if mpd.contains("e2719d58-a985-b3c9-781a-b030af78d30e") {
                                injected_ok += 1;
                            }
                        }
                    }
                    Ok((s, _)) => {
                        println!("  cleaned MPD HTTP {s} for {label} / {server}")
                    }
                    Err(e) => {
                        println!("  cleaned MPD fetch failed for {label} / {server}: {e}")
                    }
                }
                if dash_total >= 3 {
                    break 'outer;
                }
            }
        }
        println!("DASH={dash_total} clearkey={clearkey} widevine={widevine} cleaned_mpd_ok={cleaned_mpd_ok} injected_ok={injected_ok}");
        assert!(dash_total > 0, "no live DASH stream resolved");
        assert!(clearkey > 0, "no live DASH stream carried clearkey params");
        assert_eq!(
            cleaned_mpd_ok, clearkey,
            "cleaned MPD fetch failed for a clearkey stream"
        );
        assert_eq!(
            injected_ok, clearkey,
            "ClearKey CP missing from a served clearkey MPD"
        );
    }

    /// Save a small sample (init + first 8 live-edge segments of the
    /// first live DASH stream's first video Representation) under
    /// scratch-probe/sample/ WITHOUT deleting it, for offline
    /// inspection (box parsing, GStreamer/decoder checks). Prints
    /// only names, sizes, and ffprobe stream descriptions — no URLs.
    #[tokio::test]
    #[ignore]
    async fn probe_dash_save_sample() {
        use crate::feeds::load_live_feed_mirror;
        let mut ctx = probe_setup().await;
        let feed = load_live_feed_mirror(&ctx.client)
            .await
            .expect("mirror live feed loads");
        let events = live_events_with_tokens(&feed);
        let mut target: Option<(String, String, String, String, String)> = None;
        'outer: for (label, sport, streams) in &events {
            for (server, stype, token) in streams {
                let (proxy_url, kind, _u, _h) =
                    match resolve_for_probe(&mut ctx, token, stype).await {
                        Ok(r) => r,
                        Err(_) => continue,
                    };
                if kind == StreamKind::Dash {
                    target = Some((
                        label.clone(),
                        sport.clone(),
                        server.clone(),
                        token.clone(),
                        proxy_url,
                    ));
                    break 'outer;
                }
            }
        }
        let (label, sport, server, _token, proxy_url) = target.expect("a live DASH stream exists");
        println!("target: {label} ({sport}) / {server}");
        let (status, body) = proxy_get(&ctx.pclient, &proxy_url, None)
            .await
            .expect("MPD fetch");
        assert_eq!(status, 200, "MPD HTTP {status}");
        let mpd = String::from_utf8_lossy(&body).into_owned();
        let codecs = attr_values(&mpd, "codecs=\"");
        println!("MPD codecs attrs: {codecs:?}");
        let reps = parse_mpd_video_reps(&mpd);
        let rep = reps.first().expect("video rep");
        let subst = |u: &str, n: u64, t: u64| {
            u.replace("$Number$", &n.to_string())
                .replace("$Time$", &t.to_string())
                .replace("$RepresentationID$", &rep.id)
                .replace("$Bandwidth$", &rep.bandwidth)
        };
        let mut pairs: Vec<(u64, u64)> = Vec::new();
        let mut n = rep.start_number;
        let mut cur_t: Option<u64> = None;
        for (t, d, r) in &rep.timeline {
            let mut tt = *t;
            if cur_t.is_some() && tt == 0 {
                tt = cur_t.unwrap();
            }
            for _ in 0..=*r {
                pairs.push((n, tt));
                n += 1;
                tt += *d;
            }
            cur_t = Some(tt);
        }
        let take = pairs.len().min(8);
        let cands = pairs[pairs.len() - take..].to_vec();
        let dir = ctx.scratch.join("sample");
        let _ = std::fs::create_dir_all(&dir);
        if !rep.init.is_empty() {
            let u = subst(&rep.init, cands[0].0, cands[0].1);
            if let Ok((200, bytes)) = proxy_get(&ctx.pclient, &u, None).await {
                let init_bytes = bytes;
                let p = dir.join("init.mp4");
                let _ = std::fs::write(&p, &init_bytes);
                println!("saved init.mp4 bytes={}", init_bytes.len());
            }
        }
        for (k, (num, tm)) in cands.iter().enumerate() {
            let u = subst(&rep.media, *num, *tm);
            if let Ok((200, bytes)) = proxy_get(&ctx.pclient, &u, None).await {
                let p = dir.join(format!("seg{k}.m4s"));
                let _ = std::fs::write(&p, &bytes);
                println!("saved seg{k}.m4s bytes={}", bytes.len());
            } else {
                println!("seg{k}: fetch failed");
            }
        }
        let desc = ffprobe_streams(&dir.join("init.mp4"))
            .map(|v| codec_desc_plain(&v))
            .unwrap_or_default();
        println!("init ffprobe streams: {desc}");
    }

    /// Per-segment ffprobe show_frames detail: (key_frame, pts_time,
    /// pict_type) per decoded frame of one init+segment file.
    fn ffprobe_seg_frames(path: &std::path::Path) -> Option<Vec<(u8, f64, String)>> {
        let out = std::process::Command::new("timeout")
            .args([
                "60",
                "ffprobe",
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "frame=key_frame,pts_time,pict_type",
                "-of",
                "csv=p=0",
            ])
            .arg(path)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut rows = Vec::new();
        for line in text.lines() {
            let mut parts = line.split(',');
            let kf: u8 = parts.next().unwrap_or("").trim().parse().ok()?;
            let pts: f64 = parts.next().unwrap_or("").trim().parse().ok()?;
            let pict = parts.next().unwrap_or("").trim().to_string();
            rows.push((kf, pts, pict));
        }
        Some(rows)
    }

    /// Exact keyframe measurement (Worker A task 2): for each live DASH
    /// stream probed (football match preferred), fetch init + the last
    /// 24 segments and, PER SEGMENT, report decoded frames, keyframes,
    /// whether the segment's first decoded frame is a keyframe, and the
    /// pts of the first keyframe. Keyframe gaps are computed across the
    /// concatenated keyframe pts list. Also reports MPD live attributes
    /// (minimumBufferTime, timeShiftBufferDepth, suggestedPresentation-
    /// Delay) and whether the audio init parses as an audio stream.
    /// No URLs, hosts, or tokens are printed — names/kinds/counts only.
    #[allow(clippy::type_complexity)]
    #[tokio::test]
    #[ignore]
    async fn probe_dash_keyframes_exact() {
        use crate::feeds::load_live_feed_mirror;
        let mut ctx = probe_setup().await;
        let feed = load_live_feed_mirror(&ctx.client)
            .await
            .expect("mirror live feed loads");
        println!(
            "mirror feed server_time_utc={}",
            feed.get("server_time_utc")
                .and_then(|v| v.as_str())
                .unwrap_or("")
        );
        let events = live_events_with_tokens(&feed);
        println!("live events with tokens: {}", events.len());
        for (label, sport, streams) in &events {
            println!("  event: {label} ({sport}) servers={}", streams.len());
        }
        // Prefer a football match (the reported failing match first),
        // then any other live DASH stream. Probe at most 2 streams.
        let mut ordered: Vec<(String, String, Vec<(String, String, String)>)> = Vec::new();
        for ev in &events {
            let l = ev.0.to_ascii_lowercase();
            if l.contains("real sociedad") || l.contains("real madrid") {
                ordered.push(ev.clone());
            }
        }
        for ev in &events {
            if !ordered.iter().any(|p| p.0 == ev.0) {
                ordered.push(ev.clone());
            }
        }
        let mut done = 0usize;
        for (i, (label, sport, streams)) in ordered.iter().enumerate() {
            if done >= 2 {
                break;
            }
            for (j, (server, stype, token)) in streams.iter().enumerate() {
                if done >= 2 {
                    break;
                }
                let (proxy_url, kind, _u, _h) =
                    match resolve_for_probe(&mut ctx, token, stype).await {
                        Ok(r) => r,
                        Err(e) => {
                            println!("{label} / {server}: resolve failed: {e}");
                            continue;
                        }
                    };
                if kind != StreamKind::Dash {
                    println!(
                        "{label} / {server}: kind={} (not DASH, skip)",
                        kind.as_str()
                    );
                    continue;
                }
                done += 1;
                let tag = format!("kfx-{i}-{j}");
                println!("=== {label} ({sport}) / {server} ===");
                let (status, body) = match proxy_get(&ctx.pclient, &proxy_url, None).await {
                    Ok(r) => r,
                    Err(e) => {
                        println!("MPD fetch failed: {e}");
                        continue;
                    }
                };
                if status != 200 {
                    println!("MPD HTTP {status}");
                    continue;
                }
                let mpd = String::from_utf8_lossy(&body).into_owned();
                // MPD-level live attributes.
                let mpd_open = mpd
                    .find("<MPD")
                    .map(|s| {
                        let e = mpd[s..].find('>').unwrap_or(0);
                        mpd[s..s + e].to_string()
                    })
                    .unwrap_or_default();
                let attr = |n: &str| {
                    attr_values(&mpd_open, &format!("{n}=\""))
                        .into_iter()
                        .next()
                        .unwrap_or_default()
                };
                println!(
                    "MPD type={} minimumBufferTime={} timeShiftBufferDepth={} suggestedPresentationDelay={} availabilityStartTime={}",
                    attr("type"),
                    attr("minimumBufferTime"),
                    attr("timeShiftBufferDepth"),
                    attr("suggestedPresentationDelay"),
                    attr("availabilityStartTime"),
                );
                let reps = parse_mpd_video_reps(&mpd);
                println!(
                    "video reps={} ids/bw/codecs: {}",
                    reps.len(),
                    reps.iter()
                        .map(|r| format!("{}:{}", r.id, r.bandwidth))
                        .collect::<Vec<_>>()
                        .join(", ")
                );
                if reps.is_empty() {
                    continue;
                }
                let rep = &reps[0];
                let subst = |u: &str, n: u64, t: u64| {
                    u.replace("$Number$", &n.to_string())
                        .replace("$Time$", &t.to_string())
                        .replace("$RepresentationID$", &rep.id)
                        .replace("$Bandwidth$", &rep.bandwidth)
                };
                let mut pairs: Vec<(u64, u64)> = Vec::new();
                let mut n = rep.start_number;
                let mut cur_t: Option<u64> = None;
                for (t, d, r) in &rep.timeline {
                    let mut tt = *t;
                    if cur_t.is_some() && tt == 0 {
                        tt = cur_t.unwrap();
                    }
                    for _ in 0..=*r {
                        pairs.push((n, tt));
                        n += 1;
                        tt += *d;
                    }
                    cur_t = Some(tt);
                }
                println!(
                    "timeline entries={} expanded={} seg_d={:?} first_pair={:?} last_pair={:?} (seg = {}s at timescale {})",
                    rep.timeline.len(),
                    pairs.len(),
                    rep.timeline.first().map(|(_, d, _)| *d),
                    pairs.first(),
                    pairs.last(),
                    rep.timeline
                        .first()
                        .map(|(_, d, _)| *d as f64 / 25000.0)
                        .unwrap_or(0.0),
                    25000
                );
                let take = pairs.len().min(24);
                let cands = pairs[pairs.len() - take..].to_vec();
                // Init segment.
                let mut init_bytes: Vec<u8> = Vec::new();
                if !rep.init.is_empty() {
                    let u = subst(&rep.init, cands[0].0, cands[0].1);
                    if let Ok((200, bytes)) = proxy_get(&ctx.pclient, &u, None).await {
                        init_bytes = bytes;
                    }
                }
                println!("init bytes={}", init_bytes.len());
                // Init-only parse: does ffprobe see streams in init alone?
                let init_path = ctx.scratch.join(format!("{tag}-init-only.bin"));
                if std::fs::write(&init_path, &init_bytes).is_ok() {
                    let desc = ffprobe_streams(&init_path)
                        .map(|v| codec_desc_plain(&v))
                        .unwrap_or_else(|| "(ffprobe failed)".to_string());
                    println!("init-only ffprobe streams: {desc}");
                    let _ = std::fs::remove_file(&init_path);
                }
                // Audio init parse: first audio AdaptationSet's
                // initialization template, fetched through the proxy
                // like the video init (rewritten MPD carries proxy
                // token URLs with $…$ placeholders).
                let mut audio_init_desc = "(no audio AdaptationSet found)".to_string();
                if let Some(a_start) = mpd.find("mimeType=\"audio") {
                    let block = &mpd[a_start..];
                    let block_end = block.find("</AdaptationSet>").unwrap_or(block.len());
                    let ablock = &block[..block_end];
                    let a_init = attr_values(ablock, "initialization=\"")
                        .into_iter()
                        .next()
                        .unwrap_or_default();
                    let a_rep_tag = ablock
                        .find("<Representation")
                        .map(|i| {
                            let t = &ablock[i..];
                            let e = t.find('>').unwrap_or(t.len());
                            t[..e].to_string()
                        })
                        .unwrap_or_default();
                    let a_id = attr_values(&a_rep_tag, "id=\"")
                        .into_iter()
                        .next()
                        .unwrap_or_default();
                    let a_bw = attr_values(&a_rep_tag, "bandwidth=\"")
                        .into_iter()
                        .next()
                        .unwrap_or_default();
                    if !a_init.is_empty() {
                        let au = a_init
                            .replace("$Number$", &cands[0].0.to_string())
                            .replace("$Time$", &cands[0].1.to_string())
                            .replace("$RepresentationID$", &a_id)
                            .replace("$Bandwidth$", &a_bw);
                        match proxy_get(&ctx.pclient, &au, None).await {
                            Ok((200, bytes)) if !bytes.is_empty() => {
                                let ap = ctx.scratch.join(format!("{tag}-audio-init.bin"));
                                if std::fs::write(&ap, &bytes).is_ok() {
                                    audio_init_desc = ffprobe_streams(&ap)
                                        .map(|v| codec_desc_plain(&v))
                                        .unwrap_or_else(|| "(ffprobe failed)".to_string());
                                    let _ = std::fs::remove_file(&ap);
                                }
                                audio_init_desc = format!(
                                    "audio init bytes={} streams: {audio_init_desc}",
                                    bytes.len()
                                );
                            }
                            Ok((s, _)) => {
                                audio_init_desc = format!("audio init HTTP {s}");
                            }
                            Err(e) => {
                                audio_init_desc = format!("audio init fetch failed: {e}");
                            }
                        }
                    } else {
                        audio_init_desc =
                            "(audio AdaptationSet has no initialization template)".to_string();
                    }
                }
                println!("audio: {audio_init_desc}");
                // Per-segment detail.
                let mut all_key_pts: Vec<f64> = Vec::new();
                let mut segs_with_key = 0usize;
                let mut segs_first_frame_key = 0usize;
                let mut seg_rows: Vec<String> = Vec::new();
                for (k, (num, tm)) in cands.iter().enumerate() {
                    let u = subst(&rep.media, *num, *tm);
                    let (st, bytes) = match proxy_get(&ctx.pclient, &u, None).await {
                        Ok(r) => r,
                        Err(e) => {
                            seg_rows.push(format!("seg{k}: fetch failed: {e}"));
                            continue;
                        }
                    };
                    if st != 200 || bytes.is_empty() {
                        seg_rows.push(format!("seg{k}: HTTP {st}"));
                        continue;
                    }
                    let single = ctx.scratch.join(format!("{tag}-single{k}.mp4"));
                    let mut buf = init_bytes.clone();
                    buf.extend_from_slice(&bytes);
                    if std::fs::write(&single, &buf).is_err() {
                        continue;
                    }
                    let detail = ffprobe_seg_frames(&single);
                    let _ = std::fs::remove_file(&single);
                    match detail {
                        Some(rows) => {
                            let total = rows.len();
                            let keys: Vec<f64> = rows
                                .iter()
                                .filter(|(kf, _, _)| *kf == 1)
                                .map(|(_, pts, _)| *pts)
                                .collect();
                            let first_key = rows.iter().position(|(kf, _, _)| *kf == 1);
                            if !keys.is_empty() {
                                segs_with_key += 1;
                            }
                            if first_key == Some(0) {
                                segs_first_frame_key += 1;
                            }
                            for pts in &keys {
                                all_key_pts.push(*pts);
                            }
                            let first_pts = rows.first().map(|(_, p, _)| *p).unwrap_or(0.0);
                            let last_pts = rows.last().map(|(_, p, _)| *p).unwrap_or(0.0);
                            seg_rows.push(format!(
                                "seg{k} n={num} bytes={} frames={} keys={} first_frame_key={} first_key_idx={:?} pts={:.3}..{:.3} pict={}",
                                bytes.len(),
                                total,
                                keys.len(),
                                first_key == Some(0),
                                first_key,
                                first_pts,
                                last_pts,
                                rows.iter()
                                    .map(|(_, _, p)| p.as_str())
                                    .collect::<Vec<_>>()
                                    .join("")
                            ));
                        }
                        None => seg_rows.push(format!("seg{k}: ffprobe failed")),
                    }
                }
                for r in &seg_rows {
                    println!("  {r}");
                }
                all_key_pts.sort_by(|a, b| a.partial_cmp(b).unwrap());
                let gaps: Vec<f64> = all_key_pts.windows(2).map(|w| w[1] - w[0]).collect();
                println!(
                    "KEYFRAME SUMMARY segs={} segs_with_keyframe={}/{} segs_starting_with_keyframe={}/{} total_keyframes_in_window={} first_key_pts={:?} gaps_s={:?}",
                    cands.len(),
                    segs_with_key,
                    cands.len(),
                    segs_first_frame_key,
                    cands.len(),
                    all_key_pts.len(),
                    all_key_pts.first(),
                    gaps.iter().map(|g| format!("{g:.2}")).collect::<Vec<_>>()
                );
                if !gaps.is_empty() {
                    let mean = gaps.iter().sum::<f64>() / gaps.len() as f64;
                    let max = gaps.iter().cloned().fold(0.0f64, f64::max);
                    println!(
                        "keyframe gap mean={mean:.2}s max={max:.2}s n_gaps={}",
                        gaps.len()
                    );
                }
            }
        }
        println!("exact-keyframe streams probed: {done}");
        assert!(done > 0, "no live DASH stream found to keyframe-probe");
    }

    /// Per-frame detail of one file: (frames, keyframes, first pts,
    /// last pts) via ffprobe show_frames.
    fn ffprobe_frame_detail(path: &std::path::Path) -> Option<(u64, u64, f64, f64)> {
        let out = std::process::Command::new("timeout")
            .args([
                "180",
                "ffprobe",
                "-v",
                "error",
                "-select_streams",
                "v:0",
                "-show_entries",
                "frame=key_frame,pts_time",
                "-of",
                "csv=p=0",
            ])
            .arg(path)
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut total = 0u64;
        let mut keys = 0u64;
        let mut first: Option<f64> = None;
        let mut last: Option<f64> = None;
        for line in text.lines() {
            let mut parts = line.split(',');
            let kf = parts.next().unwrap_or("").trim();
            let pts: f64 = parts.next().unwrap_or("").trim().parse().ok()?;
            if kf != "0" && kf != "1" {
                continue;
            }
            total += 1;
            if kf == "1" {
                keys += 1;
            }
            if first.is_none() {
                first = Some(pts);
            }
            last = Some(pts);
        }
        Some((total, keys, first.unwrap_or(0.0), last.unwrap_or(0.0)))
    }

    /// Task 1 follow-up: MPD structure + per-segment frame detail for
    /// the first live DASH stream. Prints structure only (no URLs):
    /// timescale, template variables, frameRate, timeline shape — plus
    /// per-segment decoded frames and their pts span, to tell a
    /// one-GOP-then-abort apart from sparse decode throughout.
    #[tokio::test]
    #[ignore]
    async fn probe_dash_segment_detail() {
        use crate::feeds::load_live_feed_mirror;
        let mut ctx = probe_setup().await;
        let feed = load_live_feed_mirror(&ctx.client)
            .await
            .expect("mirror live feed loads");
        let events = live_events_with_tokens(&feed);
        let mut target: Option<(String, String, String, String, String)> = None;
        'outer: for (label, sport, streams) in &events {
            for (server, stype, token) in streams {
                let (proxy_url, kind, _u, _h) =
                    match resolve_for_probe(&mut ctx, token, stype).await {
                        Ok(r) => r,
                        Err(_) => continue,
                    };
                if kind == StreamKind::Dash {
                    target = Some((
                        label.clone(),
                        sport.clone(),
                        server.clone(),
                        token.clone(),
                        proxy_url,
                    ));
                    break 'outer;
                }
            }
        }
        let (label, sport, server, _token, proxy_url) = target.expect("a live DASH stream exists");
        println!("target: {label} ({sport}) / {server}");
        let (status, body) = proxy_get(&ctx.pclient, &proxy_url, None)
            .await
            .expect("MPD fetch");
        assert_eq!(status, 200, "MPD HTTP {status}");
        let mpd = String::from_utf8_lossy(&body).into_owned();
        // Structural facts only (no URLs, no hosts).
        let tpl = mpd
            .find("<SegmentTemplate")
            .map(|i| {
                let t = &mpd[i..];
                let end = t.find('>').unwrap_or(t.len());
                t[..end].to_string()
            })
            .unwrap_or_default();
        let timescale = attr_values(&tpl, "timescale=\"")
            .into_iter()
            .next()
            .unwrap_or_default();
        let duration = attr_values(&tpl, "duration=\"")
            .into_iter()
            .next()
            .unwrap_or_default();
        let start_number = attr_values(&tpl, "startNumber=\"")
            .into_iter()
            .next()
            .unwrap_or_default();
        let media_tpl = attr_values(&tpl, "media=\"")
            .into_iter()
            .next()
            .unwrap_or_default();
        let init_tpl = attr_values(&tpl, "initialization=\"")
            .into_iter()
            .next()
            .unwrap_or_default();
        let media_vars = ["$Number$", "$Time$", "$RepresentationID$", "$Bandwidth$"]
            .iter()
            .filter(|v| media_tpl.contains(**v))
            .cloned()
            .collect::<Vec<_>>()
            .join(",");
        let init_vars = ["$Number$", "$Time$", "$RepresentationID$", "$Bandwidth$"]
            .iter()
            .filter(|v| init_tpl.contains(**v))
            .cloned()
            .collect::<Vec<_>>()
            .join(",");
        let framerate = attr_values(&mpd, "frameRate=\"")
            .into_iter()
            .next()
            .unwrap_or_default();
        let codecs = attr_values(&mpd, "codecs=\"")
            .into_iter()
            .next()
            .unwrap_or_default();
        println!(
            "SegmentTemplate timescale={timescale} duration={duration} startNumber={start_number}"
        );
        println!("media vars=[{media_vars}] init vars=[{init_vars}] frameRate={framerate} codecs={codecs}");
        let reps = parse_mpd_video_reps(&mpd);
        println!("video reps parsed: {}", reps.len());
        let rep = reps.first().expect("video rep");
        let mut pairs: Vec<(u64, u64)> = Vec::new();
        let mut n = rep.start_number;
        let mut cur_t: Option<u64> = None;
        for (t, d, r) in &rep.timeline {
            let mut tt = *t;
            if cur_t.is_some() && tt == 0 {
                tt = cur_t.unwrap();
            }
            for _ in 0..=*r {
                pairs.push((n, tt));
                n += 1;
                tt += *d;
            }
            cur_t = Some(tt);
        }
        println!(
            "timeline S entries={} expanded segments={} first pair={:?} last pair={:?} segment_d={:?}",
            rep.timeline.len(),
            pairs.len(),
            pairs.first(),
            pairs.last(),
            rep.timeline.first().map(|(_, d, _)| *d),
        );
        let subst = |u: &str, num: u64, tm: u64| {
            u.replace("$Number$", &num.to_string())
                .replace("$Time$", &tm.to_string())
                .replace("$RepresentationID$", &rep.id)
                .replace("$Bandwidth$", &rep.bandwidth)
        };
        let take = pairs.len().min(4);
        let cands = pairs[pairs.len() - take..].to_vec();
        let mut init_bytes: Vec<u8> = Vec::new();
        if !rep.init.is_empty() {
            let u = subst(&rep.init, cands[0].0, cands[0].1);
            if let Ok((200, bytes)) = proxy_get(&ctx.pclient, &u, None).await {
                init_bytes = bytes;
            }
        }
        println!("init bytes: {}", init_bytes.len());
        for (k, (num, tm)) in cands.iter().enumerate() {
            let u = subst(&rep.media, *num, *tm);
            let path = ctx.scratch.join(format!("detail-seg{k}.m4s"));
            match proxy_get(&ctx.pclient, &u, None).await {
                Ok((200, bytes)) if !bytes.is_empty() => {
                    let single = ctx.scratch.join(format!("detail-single{k}.mp4"));
                    let mut buf = init_bytes.clone();
                    buf.extend_from_slice(&bytes);
                    let _ = std::fs::write(&single, &buf);
                    let detail = ffprobe_frame_detail(&single);
                    println!(
                        "seg {k} (n={num} t={tm}): bytes={} init+seg frames={:?}",
                        bytes.len(),
                        detail.map(|(t, kf, p0, p1)| format!(
                            "total={t} key={kf} pts {p0:.3}..{p1:.3}"
                        )),
                    );
                    let _ = std::fs::remove_file(&single);
                    let _ = std::fs::remove_file(&path);
                }
                Ok((s, _)) => println!("seg {k} (n={num}): HTTP {s}"),
                Err(e) => println!("seg {k} (n={num}): fetch failed: {e}"),
            }
        }
    }

    /// Task 2: coverage sweep. >=5 live events (mixed sports) x all
    /// token streams, plus >=5 channels (DAZN / Star Sports / Willow /
    /// FANCODE when present) x all token streams.
    #[tokio::test]
    #[ignore]
    #[allow(clippy::type_complexity)]
    async fn probe_coverage_sweep() {
        use crate::feeds::{load_channels_feed_mirror, load_live_feed_mirror};
        let mut ctx = probe_setup().await;
        let feed = load_live_feed_mirror(&ctx.client)
            .await
            .expect("mirror live feed loads");
        let events = live_events_with_tokens(&feed);
        println!("live events with tokens: {}", events.len());
        // Sport-diverse pick: one per sport first, then fill to 6.
        let mut picked: Vec<(String, String, Vec<(String, String, String)>)> = Vec::new();
        let mut seen: Vec<String> = Vec::new();
        for ev in &events {
            if picked.len() >= 6 {
                break;
            }
            if !seen.contains(&ev.1) {
                seen.push(ev.1.clone());
                picked.push(ev.clone());
            }
        }
        for ev in &events {
            if picked.len() >= 6 {
                break;
            }
            if !picked.iter().any(|p| p.0 == ev.0) {
                picked.push(ev.clone());
            }
        }
        println!("events picked: {}", picked.len());
        let mut probes: Vec<StreamProbe> = Vec::new();
        for (i, (label, sport, streams)) in picked.iter().enumerate() {
            for (j, (server, stype, token)) in streams.iter().enumerate() {
                let tag = format!("ev-{i}-{j}");
                println!(" probing event {label} / {server} ({stype}) ...");
                let p = probe_stream(&mut ctx, label, sport, server, token, stype, &tag).await;
                print_probe(&p);
                probes.push(p);
            }
        }
        // Channels.
        let cfeed = load_channels_feed_mirror(&ctx.client)
            .await
            .expect("mirror channels feed loads");
        let channels = channels_with_tokens(&cfeed);
        println!("channels with tokens: {}", channels.len());
        let wanted = ["dazn", "star sports", "willow", "fancode"];
        let mut picked_ch: Vec<(String, Vec<(String, String, String)>)> = Vec::new();
        for w in wanted {
            if let Some(ch) = channels
                .iter()
                .find(|(n, _)| n.to_ascii_lowercase().contains(w))
            {
                if !picked_ch.iter().any(|(n, _)| n == &ch.0) {
                    picked_ch.push(ch.clone());
                }
            }
        }
        for ch in &channels {
            if picked_ch.len() >= 5 {
                break;
            }
            if !picked_ch.iter().any(|(n, _)| n == &ch.0) {
                picked_ch.push(ch.clone());
            }
        }
        println!(
            "channels picked: {}",
            picked_ch
                .iter()
                .map(|(n, _)| n.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        );
        for (i, (name, streams)) in picked_ch.iter().enumerate() {
            for (j, (server, stype, token)) in streams.iter().enumerate() {
                let tag = format!("ch-{i}-{j}");
                println!(" probing channel {name} / {server} ({stype}) ...");
                let p = probe_stream(&mut ctx, name, "channel", server, token, stype, &tag).await;
                print_probe(&p);
                probes.push(p);
            }
        }
        print_summary("TASK 2 — coverage sweep", &probes);
        println!(
            "events picked: {} (target >=5), channels picked: {} (target >=5) — shortfall, if any, is the live feed's current content, not a probe skip",
            picked.len(),
            picked_ch.len()
        );
        assert!(!picked.is_empty(), "no live event with a token in the feed");
        assert!(!picked_ch.is_empty(), "no channel with a token in the feed");
    }

    /// Worker-B follow-up: time the manifest leg. The Chromium run
    /// showed dash.js timing out the manifest load (~10 s per attempt,
    /// error 25 after ~4 attempts) while the page's own fetch() of the
    /// same proxy URL never completed in 45 s — so measure, for one
    /// event DASH and the DAZN 1 control DASH: (a) direct upstream
    /// manifest GET time, (b) proxy manifest GET time, repeated.
    /// Distinguishes slow-upstream vs slow-proxy vs host-specific.
    /// Only labels, statuses, byte counts and milliseconds are
    /// printed — no URLs.
    #[allow(clippy::type_complexity)]
    #[tokio::test]
    #[ignore]
    async fn probe_proxy_mpd_timing() {
        use crate::feeds::{load_channels_feed_mirror, load_live_feed_mirror};
        use std::time::Instant;
        let mut ctx = probe_setup().await;
        let feed = load_live_feed_mirror(&ctx.client)
            .await
            .expect("mirror live feed loads");
        let events = live_events_with_tokens(&feed);
        let mut targets: Vec<(String, String, String, String, HashMap<String, String>)> =
            Vec::new();
        // Event DASH.
        'outer: for (label, sport, streams) in &events {
            for (server, stype, token) in streams {
                match resolve_for_probe(&mut ctx, token, stype).await {
                    Ok((proxy, StreamKind::Dash, url, headers)) => {
                        targets.push((
                            format!("event {label} ({sport})"),
                            server.clone(),
                            proxy,
                            url,
                            headers,
                        ));
                        break 'outer;
                    }
                    Ok(_) => continue,
                    Err(_) => continue,
                }
            }
        }
        // DAZN 1 control DASH.
        let cfeed = load_channels_feed_mirror(&ctx.client)
            .await
            .expect("mirror channels feed loads");
        let channels = channels_with_tokens(&cfeed);
        'ctrl: for (name, streams) in &channels {
            if !name.to_ascii_lowercase().contains("dazn") {
                continue;
            }
            for (server, stype, token) in streams {
                match resolve_for_probe(&mut ctx, token, stype).await {
                    Ok((proxy, StreamKind::Dash, url, headers)) => {
                        targets.push((
                            format!("control channel {name}"),
                            server.clone(),
                            proxy,
                            url,
                            headers,
                        ));
                        break 'ctrl;
                    }
                    Ok(_) => continue,
                    Err(_) => continue,
                }
            }
        }
        for (label, server, proxy_url, url, headers) in &targets {
            println!("--- {label} / {server} ---");
            for i in 0..2 {
                let t = Instant::now();
                let mut req = ctx.client.get(url);
                for (k, v) in headers {
                    req = req.header(k.as_str(), v.as_str());
                }
                let r = req.send().await;
                match r {
                    Ok(resp) => {
                        let st = resp.status().as_u16();
                        let body = resp.bytes().await.unwrap_or_default();
                        println!(
                            "  direct upstream GET #{i}: HTTP {st} len={} in {} ms",
                            body.len(),
                            t.elapsed().as_millis()
                        );
                    }
                    Err(_) => println!(
                        "  direct upstream GET #{i}: request failed in {} ms",
                        t.elapsed().as_millis()
                    ),
                }
            }
            for i in 0..3 {
                let t = Instant::now();
                match proxy_get(&ctx.pclient, proxy_url, None).await {
                    Ok((st, body)) => println!(
                        "  proxy manifest GET #{i}: HTTP {st} len={} in {} ms",
                        body.len(),
                        t.elapsed().as_millis()
                    ),
                    Err(e) => println!(
                        "  proxy manifest GET #{i}: failed ({e}) in {} ms",
                        t.elapsed().as_millis()
                    ),
                }
            }
        }
        println!("RESULT: compare direct vs proxy milliseconds — if direct is fast and proxy is slow, the proxy is the bottleneck; if both are ~10 s+, the upstream host is slow and dash.js's ~10 s manifest timeout is what kills playback");
    }

    /// Sanitised first-bytes of a 403 body: printable chars only, and
    /// anything URL-like redacted (a 403 body must never leak a stream
    /// URL into the test output).
    fn sanitised_head(body: &[u8], n: usize) -> String {
        let s: String = body
            .iter()
            .take(n)
            .map(|b| {
                if b.is_ascii_graphic() || *b == b' ' {
                    *b as char
                } else {
                    '.'
                }
            })
            .collect();
        s.replace("http", "[url]")
    }

    /// Direct GET of a resolved URL with an explicit header set.
    /// Returns (status, content-type, body length, sanitised head).
    /// Never prints the URL (reqwest errors embed it, so errors are
    /// reported as a bare "request failed" with no detail).
    async fn direct_get(
        client: &reqwest::Client,
        url: &str,
        headers: &[(&str, &str)],
        range: Option<&str>,
    ) -> (u16, String, usize, String) {
        let mut req = client.get(url);
        for (k, v) in headers {
            req = req.header(*k, *v);
        }
        if let Some(r) = range {
            req = req.header("Range", r);
        }
        match req.send().await {
            Ok(resp) => {
                let status = resp.status().as_u16();
                let ctype = resp
                    .headers()
                    .get(reqwest::header::CONTENT_TYPE)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                let body = resp.bytes().await.unwrap_or_default();
                let len = body.len();
                let head = sanitised_head(&body, 120);
                (status, ctype, len, head)
            }
            Err(_) => (0, "request failed".to_string(), 0, String::new()),
        }
    }

    /// Worker-B task 2: HLS 403 matrix. Resolves live-event streams
    /// until one sniffs as HLS, then fetches its playlist directly
    /// with several header sets (proxy baseline, +Referer, +Origin,
    /// Android UA, kitchen sink, Range) and again 60 s later, plus a
    /// fresh re-resolve. A known-good channel HLS stream is the
    /// control (same matrix, subset). No URL is printed anywhere —
    /// only the event/server labels, the header-set name and the
    /// status / content-type / body length / sanitised head.
    #[allow(clippy::type_complexity)]
    #[tokio::test]
    #[ignore]
    async fn probe_hls403_matrix() {
        use crate::feeds::CHROME_UA;
        use crate::feeds::{load_channels_feed_mirror, load_live_feed_mirror};
        const ANDROID_UA: &str = "Mozilla/5.0 (Linux; Android 13; Pixel 7) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/136.0.0.0 Mobile Safari/537.36";
        let mut ctx = probe_setup().await;
        let feed = load_live_feed_mirror(&ctx.client)
            .await
            .expect("mirror live feed loads");
        let events = live_events_with_tokens(&feed);
        println!("live events with tokens: {}", events.len());

        // Find one event HLS stream (resolve + sniff, max 8 attempts).
        let mut hls_target: Option<(String, String, String, HashMap<String, String>)> = None;
        let mut hls_token: Option<String> = None;
        let mut tried = 0;
        'outer: for (label, sport, streams) in &events {
            for (server, stype, token) in streams {
                if tried >= 8 {
                    break 'outer;
                }
                tried += 1;
                match resolve_for_probe(&mut ctx, token, stype).await {
                    Ok((_proxy, StreamKind::Hls, url, headers)) => {
                        println!("HLS event found: {label} ({sport}) / {server}");
                        hls_target = Some((label.clone(), server.clone(), url, headers));
                        hls_token = Some(token.clone());
                        break 'outer;
                    }
                    Ok((_p, kind, _u, _h)) => {
                        println!("  skip {label} / {server}: kind={}", kind.as_str());
                    }
                    Err(e) => println!("  skip {label} / {server}: resolve failed: {e}"),
                }
            }
        }
        // Control: first channel that resolves to HLS.
        let cfeed = load_channels_feed_mirror(&ctx.client)
            .await
            .expect("mirror channels feed loads");
        let channels = channels_with_tokens(&cfeed);
        let mut control: Option<(String, String, String, HashMap<String, String>)> = None;
        for (name, streams) in &channels {
            for (server, stype, token) in streams {
                match resolve_for_probe(&mut ctx, token, stype).await {
                    Ok((_proxy, StreamKind::Hls, url, headers)) => {
                        println!("HLS control found: channel {name} / {server}");
                        control = Some((name.clone(), server.clone(), url, headers));
                        break;
                    }
                    Ok(_) => continue,
                    Err(_) => continue,
                }
            }
            if control.is_some() {
                break;
            }
        }

        let Some((label, server, url, headers)) = hls_target.clone() else {
            println!("RESULT: no live-event HLS stream found in this feed snapshot ({} events, {} resolve attempts) — matrix cannot run; this is a feed-content outcome, not a probe skip", events.len(), tried);
            return;
        };
        // Upstream origin (host only is never printed; the origin is
        // used as a header value, never logged).
        let origin = url::Url::parse(&url)
            .map(|u| format!("{}://{}", u.scheme(), u.host_str().unwrap_or("")))
            .unwrap_or_default();
        let resolve_headers: Vec<(&str, &str)> = headers
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        let same_host_as_control = match (&control, url::Url::parse(&url)) {
            (Some((_, _, curl, _)), Ok(u)) => url::Url::parse(curl)
                .map(|c| c.host_str() == u.host_str())
                .unwrap_or(false),
            _ => false,
        };
        println!("event HLS host == control HLS host: {same_host_as_control}");
        println!(
            "resolve returned {} extra header(s) for the event URL",
            headers.len()
        );

        // (a) proxy path reproduction: playlist via the loopback proxy.
        let (proxy_url, _, _, _) = resolve_for_probe(&mut ctx, hls_token.as_ref().unwrap(), "hls")
            .await
            .expect("re-resolve for proxy check");
        let (ps, _) = proxy_get(&ctx.pclient, &proxy_url, None)
            .await
            .unwrap_or((0, vec![]));
        println!("(a-proxy) playlist via loopback proxy, plain: HTTP {ps}");

        // Header matrix, direct GETs. Baseline = resolve headers only
        // (the reqwest client already sends the Chrome UA).
        let sets: Vec<(String, Vec<(&str, &str)>, Option<&str>)> = vec![
            {
                let mut h = resolve_headers.clone();
                let _ = &mut h;
                (
                    "A baseline (resolve headers + Chrome UA)".to_string(),
                    h,
                    None,
                )
            },
            {
                let mut h = resolve_headers.clone();
                h.push(("Referer", &origin));
                ("B +Referer=upstream-origin".to_string(), h, None)
            },
            {
                let mut h = resolve_headers.clone();
                h.push(("Origin", &origin));
                ("C +Origin=upstream-origin".to_string(), h, None)
            },
            {
                let mut h = resolve_headers.clone();
                h.push(("User-Agent", ANDROID_UA));
                ("D Android Chrome UA".to_string(), h, None)
            },
            {
                let mut h = resolve_headers.clone();
                h.push(("Referer", &origin));
                h.push(("Origin", &origin));
                h.push(("User-Agent", ANDROID_UA));
                h.push(("Accept", "*/*"));
                h.push(("Accept-Language", "en-US,en;q=0.9"));
                (
                    "E kitchen sink (Referer+Origin+Android UA+Accept)".to_string(),
                    h,
                    None,
                )
            },
            {
                let h = resolve_headers.clone();
                (
                    "F baseline + Range bytes=0-8191".to_string(),
                    h,
                    Some("bytes=0-8191"),
                )
            },
        ];
        println!("--- event {label} / {server} ---");
        for (name, hdrs, range) in &sets {
            let (st, ct, len, head) = direct_get(&ctx.client, &url, hdrs, *range).await;
            println!("  {name}: HTTP {st} ctype={ct} body_len={len} head={head:?}");
        }
        // Control subset (A, B, D) — proves the method + client work.
        if let Some((cname, cserver, curl, cheaders)) = &control {
            println!("--- control channel {cname} / {cserver} ---");
            let chead: Vec<(&str, &str)> = cheaders
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            for (name, mut hdrs, range) in [
                ("A baseline".to_string(), chead.clone(), None),
                (
                    "B +Referer".to_string(),
                    {
                        let mut h = chead.clone();
                        if let Ok(cu) = url::Url::parse(curl) {
                            let o = format!("{}://{}", cu.scheme(), cu.host_str().unwrap_or(""));
                            // Leak-free: origin string is a header value only.
                            h.push(("Referer", Box::leak(o.into_boxed_str()) as &str));
                        }
                        h
                    },
                    None,
                ),
                (
                    "D Android UA".to_string(),
                    {
                        let mut h = chead.clone();
                        h.push(("User-Agent", ANDROID_UA));
                        h
                    },
                    None,
                ),
            ] {
                let _ = &mut hdrs;
                let (st, ct, len, head) = direct_get(&ctx.client, curl, &hdrs, range).await;
                println!("  {name}: HTTP {st} ctype={ct} body_len={len} head={head:?}");
            }
        } else {
            println!("no HLS control channel resolved — control matrix skipped");
        }
        // (e) timing: 60 s later, same URL baseline + fresh re-resolve.
        println!("waiting 60 s for the token-expiry check ...");
        tokio::time::sleep(std::time::Duration::from_secs(60)).await;
        let (st, ct, len, head) = direct_get(&ctx.client, &url, &resolve_headers, None).await;
        println!("  A baseline @+60s, same URL: HTTP {st} ctype={ct} body_len={len} head={head:?}");
        match resolve_token_to_url(
            &ctx.client,
            &ctx.cfg,
            &mut ctx.state,
            hls_token.as_ref().unwrap(),
        )
        .await
        {
            Ok((url2, headers2)) => {
                let same_url = url2 == url;
                println!(
                    "  fresh re-resolve @+60s: same URL as before? {same_url}; extra headers={}",
                    headers2.len()
                );
                let h2: Vec<(&str, &str)> = headers2
                    .iter()
                    .map(|(k, v)| (k.as_str(), v.as_str()))
                    .collect();
                let (st, ct, len, head) = direct_get(&ctx.client, &url2, &h2, None).await;
                println!("  A baseline @+60s, fresh URL: HTTP {st} ctype={ct} body_len={len} head={head:?}");
            }
            Err(e) => println!("  fresh re-resolve @+60s failed: {e}"),
        }
        let _ = CHROME_UA;
        println!("RESULT: matrix complete — see statuses above (200 in any row = header set that clears the 403)");
    }

    /// Worker-B task 1: Chromium MSE test. Resolves one live-event
    /// DASH stream (and, as a control, one clean channel DASH stream),
    /// serves each through the app's own loopback proxy, and plays it
    /// in headless Chromium (/opt/meta-chromium/chrome) with the
    /// vendored dash.js, logging every dash.js + video event in order.
    /// The test page + dash.js copy live under /tmp (never the
    /// workspace) and are deleted afterwards. No URL is printed: the
    /// proxy URL is passed to Chrome as a query param of a file://
    /// page and only the event log lines are printed.
    #[tokio::test]
    #[ignore]
    async fn probe_chromium_dash() {
        use crate::feeds::{load_channels_feed_mirror, load_live_feed_mirror};
        let mut ctx = probe_setup().await;
        // Chromium engine: the VM's /opt/meta-chromium/chrome refuses
        // to start outside the managed browser ("Hatch WebGL domain
        // policy is required for browser startup"), so this probe uses
        // Electron (same Chromium engine) extracted from the cached
        // electron zip. Extract on demand if not already present.
        let electron = "/tmp/electron-test/electron";
        if !std::path::Path::new(electron).exists() {
            println!("electron binary missing — extracting from ~/.cache/electron ...");
            let _ = std::process::Command::new("bash")
                .args(["-c", "mkdir -p /tmp/electron-test && cd /tmp/electron-test && unzip -q -o $(ls ~/.cache/electron/*/electron-v*-linux-x64.zip | sort -V | tail -1)"])
                .output();
        }
        if !std::path::Path::new(electron).exists() {
            println!("RESULT: no usable Chromium engine on this VM (meta-chromium refuses to start outside the managed browser; no electron binary could be extracted) — Chromium MSE test cannot run");
            return;
        }
        let ver = std::process::Command::new(electron)
            .args(["--no-sandbox", "--version"])
            .output()
            .map(|o| String::from_utf8_lossy(&o.stdout).trim().to_string())
            .unwrap_or_default();
        println!("chromium engine: electron {ver} (Chromium-based, same MSE/dash.js stack as WebView2's Chromium)");

        // Resolve one live-event DASH stream (max 8 attempts).
        let feed = load_live_feed_mirror(&ctx.client)
            .await
            .expect("mirror live feed loads");
        let events = live_events_with_tokens(&feed);
        println!("live events with tokens: {}", events.len());
        let mut event_dash: Option<(String, String, String)> = None;
        let mut tried = 0;
        'outer: for (label, sport, streams) in &events {
            for (server, stype, token) in streams {
                if tried >= 8 {
                    break 'outer;
                }
                tried += 1;
                match resolve_for_probe(&mut ctx, token, stype).await {
                    Ok((proxy, StreamKind::Dash, _u, _h)) => {
                        println!("event DASH found: {label} ({sport}) / {server}");
                        event_dash = Some((label.clone(), server.clone(), proxy));
                        break 'outer;
                    }
                    Ok((_p, kind, _u, _h)) => {
                        println!("  skip {label} / {server}: kind={}", kind.as_str());
                    }
                    Err(e) => println!("  skip {label} / {server}: resolve failed: {e}"),
                }
            }
        }
        // Control: a channel DASH stream (DAZN 1 decoded clean in the
        // ffmpeg probe, so it is the known-good DASH control).
        let cfeed = load_channels_feed_mirror(&ctx.client)
            .await
            .expect("mirror channels feed loads");
        let channels = channels_with_tokens(&cfeed);
        let mut control_dash: Option<(String, String, String)> = None;
        for (name, streams) in &channels {
            let lname = name.to_ascii_lowercase();
            if !lname.contains("dazn") {
                continue;
            }
            for (server, stype, token) in streams {
                match resolve_for_probe(&mut ctx, token, stype).await {
                    Ok((proxy, StreamKind::Dash, _u, _h)) => {
                        println!("control DASH found: channel {name} / {server}");
                        control_dash = Some((name.clone(), server.clone(), proxy));
                        break;
                    }
                    Ok(_) => continue,
                    Err(_) => continue,
                }
            }
            if control_dash.is_some() {
                break;
            }
        }

        let dir = std::path::Path::new("/tmp/vertex-chrome-test");
        let _ = std::fs::create_dir_all(dir);
        // Vendored dash.js, copied (same file the app ships).
        let dash_src = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("..")
            .join("src")
            .join("vendor")
            .join("dash.all.min.js");
        let dash_dst = dir.join("dash.all.min.js");
        std::fs::copy(&dash_src, &dash_dst).expect("copy vendored dash.js");
        let page = dir.join("test.html");
        let html = r#"<!doctype html><meta charset="utf-8"><title>RUNNING</title>
<video id="v" muted autoplay playsinline style="width:640px;height:360px;background:#000"></video>
<pre id="log"></pre>
<script src="dash.all.min.js"></script>
<script>
const logEl = document.getElementById('log');
const lines = [];
function log(msg){ const t = (performance.now()/1000).toFixed(2); lines.push(t+'s '+msg); logEl.textContent = lines.join('\n'); }
const q = new URLSearchParams(location.search);
const src = q.get('src');
const v = document.getElementById('v');
log('dashjs present=' + !!window.dashjs + ' supportsMediaSource=' + (window.dashjs && dashjs.supportsMediaSource ? dashjs.supportsMediaSource() : 'n/a'));
try { log('dashjs version=' + (window.dashjs && (dashjs.Version || (dashjs.MediaPlayer && dashjs.MediaPlayer().create().getVersion ? dashjs.MediaPlayer().create().getVersion() : 'n/a')))); } catch(e){ log('version probe failed: '+e.message); }
log('MSE supported codecs: avc1.64001F=' + (window.MediaSource && MediaSource.isTypeSupported('video/mp4; codecs="avc1.64001F"')));
['error','stalled','waiting','playing','pause','loadedmetadata','canplay','suspend','abort','emptied'].forEach(ev => v.addEventListener(ev, () => {
  let extra = '';
  if (ev === 'error' && v.error) extra = ' code=' + v.error.code + ' msg=' + (v.error.message || '');
  log('video.' + ev + ' readyState=' + v.readyState + ' currentTime=' + v.currentTime.toFixed(2) + extra);
}));
let lastTime = -1;
v.addEventListener('timeupdate', () => { if (Math.abs(v.currentTime - lastTime) >= 2) { lastTime = v.currentTime; log('video.timeupdate currentTime=' + v.currentTime.toFixed(2) + ' videoWidth=' + v.videoWidth); } });
const player = dashjs.MediaPlayer().create();
const EV = dashjs.MediaPlayer.events;
Object.keys(EV).forEach(k => { try { player.on(EV[k], (e) => {
  let d = '';
  if (e && e.error) { const er = e.error; d = ' error=' + (er.code || er.message || JSON.stringify(er).slice(0,300)) + ' full=' + JSON.stringify(er).slice(0,500); }
  if (e && e.data) d += ' data=' + String(e.data).slice(0,120);
  log('dash.' + k + d);
}); } catch(err){} });
player.initialize(v, src, false);
v.play().catch(e => log('play() rejected: ' + e.message));
// Diagnostic: fetch the same proxy manifest directly (loopback URL
// only — no upstream URL involved) with timing, to separate
// "manifest never arrives / arrives slowly" from "dash.js cannot
// parse it". Runs in parallel with dash.js's own manifest load.
(function(){ const t0 = performance.now(); fetch(src).then(async r => { const t = await r.text(); log('fetch-manifest status=' + r.status + ' ctype=' + r.headers.get('content-type') + ' len=' + t.length + ' ms=' + Math.round(performance.now()-t0) + ' head=' + t.slice(0,220).replace(/\s+/g,' ')); }).catch(e => log('fetch-manifest failed: ' + e.message)); })();
setTimeout(() => { log('END readyState=' + v.readyState + ' currentTime=' + v.currentTime.toFixed(2) + ' videoWidth=' + v.videoWidth + ' paused=' + v.paused); document.title = 'DONE'; }, 45000);
</script>"#;
        std::fs::write(&page, html).expect("write test page");

        for (role, target) in [
            ("EVENT-DASH", event_dash.clone()),
            ("CONTROL-DASH", control_dash.clone()),
        ] {
            let Some((label, server, proxy_url)) = target else {
                println!("--- {role}: none found, skipped ---");
                continue;
            };
            println!("--- {role}: {label} / {server} ---");
            // Electron runner: a minimal app (written by this test)
            // that loads the page, waits 50 s, then dumps #log.
            let app_dir = dir.join("electron-app");
            let _ = std::fs::create_dir_all(&app_dir);
            std::fs::write(
                app_dir.join("package.json"),
                "{\"name\":\"vertex-chrome-probe\",\"main\":\"main.js\"}",
            )
            .expect("write electron package.json");
            std::fs::write(
                app_dir.join("main.js"),
                r#"const { app, BrowserWindow } = require('electron');
app.commandLine.appendSwitch('no-sandbox');
app.commandLine.appendSwitch('autoplay-policy', 'no-user-gesture-required');
app.commandLine.appendSwitch('mute-audio');
app.whenReady().then(async () => {
  const page = process.argv[process.argv.length - 1];
  const win = new BrowserWindow({ show: false, width: 800, height: 600, webPreferences: { autoplayPolicy: 'no-user-gesture-required' } });
  win.webContents.on('console-message', (e, level, msg) => { console.log('[page-console]', msg); });
  win.webContents.on('did-fail-load', (e, code, desc) => console.log('[load-failed]', code, desc));
  await win.loadURL(page);
  console.log('[loaded]');
  await new Promise(r => setTimeout(r, 50000));
  try {
    const log = await win.webContents.executeJavaScript("document.getElementById('log') ? document.getElementById('log').textContent : '(no log element)'");
    console.log('=== PAGE LOG ===\n' + log + '\n=== END LOG ===');
    console.log('[title]', await win.webContents.executeJavaScript('document.title'));
  } catch (e) { console.log('[read-log failed]', e.message); }
  app.quit();
});
"#,
            )
            .expect("write electron main.js");
            let page_url = format!(
                "file://{}?src={}",
                page.display(),
                url::form_urlencoded::byte_serialize(proxy_url.as_bytes()).collect::<String>()
            );
            let out = std::process::Command::new("timeout")
                .args(["120", "/tmp/electron-test/electron"])
                .args(["--headless", "--no-sandbox"])
                .arg(app_dir.to_string_lossy().to_string())
                .arg(&page_url)
                .output();
            match out {
                Ok(o) => {
                    let stdout = String::from_utf8_lossy(&o.stdout).into_owned();
                    if stdout.trim().is_empty() {
                        println!(
                            "  (electron produced no stdout; stderr tail: {})",
                            String::from_utf8_lossy(&o.stderr)
                                .lines()
                                .last()
                                .unwrap_or("")
                        );
                    } else {
                        for line in stdout.lines() {
                            println!("  {line}");
                        }
                    }
                }
                Err(e) => println!("  electron launch failed: {e}"),
            }
        }
        let _ = std::fs::remove_file(&page);
        let _ = std::fs::remove_file(&dash_dst);
        println!(
            "RESULT: Chromium MSE runs above — compare EVENT-DASH vs CONTROL-DASH event sequences"
        );
    }

    /// Worker C prototype: re-package one live DASH event stream.
    /// Fetches init + ~28 segments through the app's own loopback
    /// proxy, then with ffmpeg (a) remuxes to HLS (copy), (b)
    /// re-encodes to HLS (libx264, 2 s GOP), (c) re-encodes to HLS
    /// starting at the first source keyframe ("clean start"), (d)
    /// remuxes to a static DASH MPD (copy). Outputs land in
    /// scratch-probe/repack/ and are played back in headless Chromium
    /// (hls.js / dash.js test pages served from the same dir by an
    /// external loopback server on $REPACK_PORT). A live phase then
    /// runs ffmpeg continuously against the live MPD through the
    /// proxy and plays the resulting live HLS. Raw segments +
    /// combined inputs are deleted before returning; no stream URL is
    /// printed or stored anywhere.
    #[tokio::test]
    #[ignore]
    async fn probe_dash_repackage() {
        use crate::feeds::load_live_feed_mirror;
        use std::time::{Duration, Instant};

        /// Sample /proc/<pid>/stat CPU% (of one core) until stopped.
        fn start_sampler(
            pid: u32,
        ) -> (
            std::sync::Arc<std::sync::atomic::AtomicBool>,
            std::thread::JoinHandle<Vec<f64>>,
        ) {
            let stop = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
            let stop2 = std::sync::Arc::clone(&stop);
            let h = std::thread::spawn(move || {
                let mut samples: Vec<f64> = Vec::new();
                let mut prev: Option<(u64, Instant)> = None;
                while !stop2.load(std::sync::atomic::Ordering::Relaxed) {
                    if let Ok(stat) = std::fs::read_to_string(format!("/proc/{pid}/stat")) {
                        if let Some(close) = stat.rfind(')') {
                            let f: Vec<&str> = stat[close + 2..].split_whitespace().collect();
                            if f.len() > 12 {
                                let ticks: u64 =
                                    f[11].parse().unwrap_or(0) + f[12].parse().unwrap_or(0);
                                let now = Instant::now();
                                if let Some((pt, pnow)) = prev {
                                    let dt = now.duration_since(pnow).as_secs_f64();
                                    if dt > 0.0 {
                                        samples.push(
                                            (ticks.saturating_sub(pt)) as f64 / 100.0 / dt * 100.0,
                                        );
                                    }
                                }
                                prev = Some((ticks, now));
                            }
                        }
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
                samples
            });
            (stop, h)
        }

        fn finish_sampler(
            stop: std::sync::Arc<std::sync::atomic::AtomicBool>,
            h: std::thread::JoinHandle<Vec<f64>>,
        ) -> (f64, f64) {
            stop.store(true, std::sync::atomic::Ordering::Relaxed);
            let samples = h.join().unwrap_or_default();
            let avg = if samples.is_empty() {
                0.0
            } else {
                samples.iter().sum::<f64>() / samples.len() as f64
            };
            let max = samples.iter().cloned().fold(0.0f64, f64::max);
            (avg, max)
        }

        /// Run ffmpeg under `timeout 600`. Returns (ok, wall_s,
        /// avg_cpu_pct, max_cpu_pct, stderr tail).
        fn run_ffmpeg(
            args: &[String],
            dir: Option<&std::path::Path>,
        ) -> (bool, f64, f64, f64, String) {
            let wall = Instant::now();
            let mut cmd = std::process::Command::new("timeout");
            cmd.arg("600").arg("ffmpeg").args(args);
            if let Some(d) = dir {
                cmd.current_dir(d);
            }
            let child = cmd
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .expect("ffmpeg spawns");
            // The sampler must watch ffmpeg itself, not the `timeout`
            // wrapper (which burns ~0 CPU): resolve the wrapper's child.
            std::thread::sleep(Duration::from_millis(300));
            let pid = {
                let p = child.id();
                std::fs::read_to_string(format!("/proc/{p}/task/{p}/children"))
                    .ok()
                    .and_then(|c| {
                        c.split_whitespace()
                            .next()
                            .and_then(|s| s.parse::<u32>().ok())
                    })
                    .unwrap_or(p)
            };
            let (stop, h) = start_sampler(pid);
            let out = child.wait_with_output().expect("ffmpeg waits");
            let (avg, max) = finish_sampler(stop, h);
            let err = String::from_utf8_lossy(&out.stderr).into_owned();
            let tail: Vec<&str> = err.lines().rev().take(4).collect();
            (
                out.status.success(),
                wall.elapsed().as_secs_f64(),
                avg,
                max,
                tail.into_iter().rev().collect::<Vec<_>>().join("\n"),
            )
        }

        /// Keyframe (sync sample) timestamps via packet flags — no
        /// decoding, so it works even when the bitstream is
        /// undecodable from a cold start. Returns (first_kf_s, total).
        fn sync_sample_info(path: &std::path::Path) -> Option<(f64, u64)> {
            let out = std::process::Command::new("timeout")
                .args([
                    "180",
                    "ffprobe",
                    "-v",
                    "error",
                    "-select_streams",
                    "v:0",
                    "-show_entries",
                    "packet=pts_time,flags",
                    "-of",
                    "csv=p=0",
                ])
                .arg(path)
                .output()
                .ok()?;
            if !out.status.success() {
                return None;
            }
            let text = String::from_utf8_lossy(&out.stdout);
            let mut first: Option<f64> = None;
            let mut keys = 0u64;
            for line in text.lines() {
                let mut it = line.split(',');
                let (Some(t), Some(f)) = (it.next(), it.next()) else {
                    continue;
                };
                if f.trim().contains('K') {
                    keys += 1;
                    if first.is_none() {
                        first = t.trim().parse().ok();
                    }
                }
            }
            Some((first.unwrap_or(-1.0), keys))
        }

        /// First keyframe timestamp (s) + total keyframes in a file.
        fn keyframe_info(path: &std::path::Path) -> Option<(f64, u64)> {
            let out = std::process::Command::new("timeout")
                .args([
                    "180",
                    "ffprobe",
                    "-v",
                    "error",
                    "-select_streams",
                    "v:0",
                    "-show_entries",
                    "frame=key_frame,best_effort_timestamp_time",
                    "-of",
                    "csv=p=0",
                ])
                .arg(path)
                .output()
                .ok()?;
            if !out.status.success() {
                return None;
            }
            let text = String::from_utf8_lossy(&out.stdout);
            let mut first: Option<f64> = None;
            let mut keys = 0u64;
            for line in text.lines() {
                let mut it = line.split(',');
                let (Some(t), Some(k)) = (it.next(), it.next()) else {
                    continue;
                };
                if k.trim() == "1" {
                    keys += 1;
                    if first.is_none() {
                        first = t.trim().parse().ok();
                    }
                }
            }
            Some((first.unwrap_or(-1.0), keys))
        }

        /// Container start_time (s), for re-basing output timestamps.
        fn start_time(path: &std::path::Path) -> f64 {
            let out = std::process::Command::new("timeout")
                .args([
                    "60",
                    "ffprobe",
                    "-v",
                    "error",
                    "-show_entries",
                    "format=start_time",
                    "-of",
                    "csv=p=0",
                ])
                .arg(path)
                .output();
            match out {
                Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout)
                    .trim()
                    .parse()
                    .unwrap_or(0.0),
                _ => 0.0,
            }
        }

        /// First audio AdaptationSet's SegmentTemplate rep (if any).
        fn parse_mpd_audio_rep(mpd: &str) -> Option<DashRep> {
            let mut rest = mpd;
            while let Some(start) = rest.find("<AdaptationSet") {
                let seg = &rest[start..];
                let Some(tag_end) = seg.find('>') else { break };
                let open_tag = &seg[..tag_end];
                let mime = attr_values(open_tag, "mimeType=\"")
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                let ctype = attr_values(open_tag, "contentType=\"")
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                let is_audio = mime.contains("audio") || ctype == "audio";
                let Some(close_rel) = seg.find("</AdaptationSet>") else {
                    break;
                };
                let block = &seg[..close_rel];
                rest = &seg[close_rel + "</AdaptationSet>".len()..];
                if !is_audio {
                    continue;
                }
                let tpl = block.find("<SegmentTemplate").map(|i| {
                    let t = &block[i..];
                    let end = t.find('>').unwrap_or(t.len());
                    t[..end].to_string()
                })?;
                let media = attr_values(&tpl, "media=\"").into_iter().next()?;
                let init = attr_values(&tpl, "initialization=\"")
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                let start_number: u64 = attr_values(&tpl, "startNumber=\"")
                    .into_iter()
                    .next()
                    .and_then(|s| s.parse().ok())
                    .unwrap_or(1);
                let mut timeline = Vec::new();
                if let Some(tl_start) = block.find("<SegmentTimeline") {
                    let tl_seg = &block[tl_start..];
                    let tl_end = tl_seg.find("</SegmentTimeline>").unwrap_or(tl_seg.len());
                    let tl_body = &tl_seg[..tl_end];
                    let mut r = tl_body;
                    while let Some(si) = r.find("<S ") {
                        let sseg = &r[si..];
                        let send = sseg.find('>').unwrap_or(sseg.len());
                        let stag = &sseg[..send];
                        let t: u64 = attr_values(stag, "t=\"")
                            .into_iter()
                            .next()
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(0);
                        let d: u64 = attr_values(stag, "d=\"")
                            .into_iter()
                            .next()
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(0);
                        let rr: i64 = attr_values(stag, "r=\"")
                            .into_iter()
                            .next()
                            .and_then(|s| s.parse().ok())
                            .unwrap_or(0);
                        timeline.push((t, d, rr));
                        r = &sseg[send..];
                    }
                }
                return Some(DashRep {
                    id: String::new(),
                    bandwidth: String::new(),
                    media,
                    init,
                    start_number,
                    timeline,
                });
            }
            None
        }

        /// Electron binary + probe app (both under scratch-probe, so
        /// they survive a VM restart unlike /tmp). Returns
        /// (electron_bin, app_dir).
        fn find_electron() -> Option<(String, String)> {
            let base = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("scratch-probe");
            let bin = base.join("electron").join("electron");
            let app_dir = base.join("electron-app");
            if bin.exists() && app_dir.join("main.js").exists() {
                Some((
                    bin.to_string_lossy().into_owned(),
                    app_dir.to_string_lossy().into_owned(),
                ))
            } else {
                None
            }
        }

        /// One Electron run: loads `url`, captures two screenshots
        /// (at ~20s/~35s, if paths given) and returns the page log
        /// (between the === PAGE LOG === markers) at ~50s. NOTE:
        /// capturePage on a hidden headless window returns a 0x0
        /// image, so screenshots here are best-effort only — the
        /// canvas hash logged by the page is the frame-change proof.
        fn electron_run(
            electron: &str,
            app_dir: &str,
            url: &str,
            profile: &str,
            shot_a: Option<&std::path::Path>,
            shot_b: Option<&std::path::Path>,
        ) -> Option<String> {
            let mut cmd = std::process::Command::new("timeout");
            cmd.args([
                "150",
                electron,
                "--headless",
                "--no-sandbox",
                "--disable-gpu",
                "--disable-dev-shm-usage",
                &format!("--user-data-dir={profile}"),
                app_dir,
                url,
            ]);
            if let Some(p) = shot_a {
                cmd.arg(p.to_string_lossy().into_owned());
            }
            if let Some(p) = shot_b {
                cmd.arg(p.to_string_lossy().into_owned());
            }
            let out = cmd.output().ok()?;
            let text = String::from_utf8_lossy(&out.stdout).into_owned();
            let start = text.find("=== PAGE LOG ===")?;
            let rest = &text[start + "=== PAGE LOG ===".len()..];
            let end = rest.find("=== END LOG ===")?;
            Some(rest[..end].trim().to_string())
        }

        const HLS_PAGE: &str = r##"<!doctype html><meta charset="utf-8"><title>RUNNING</title>
<video id="v" muted autoplay playsinline style="width:640px;height:360px;background:#000"></video>
<pre id="log"></pre>
<script src="hls.min.js"></script>
<script>
const logEl=document.getElementById('log');const lines=[];
function log(m){const t=(performance.now()/1000).toFixed(2);lines.push(t+'s '+m);logEl.textContent=lines.join('\n');}
const q=new URLSearchParams(location.search);const src=q.get('src');
const v=document.getElementById('v');
log('hlsjs present='+!!window.Hls+' isSupported='+(window.Hls?Hls.isSupported():'n/a'));
log('MSE avc1.64001F='+(window.MediaSource&&MediaSource.isTypeSupported('video/mp4; codecs="avc1.64001F"')));
['error','stalled','waiting','playing','pause','loadedmetadata','canplay','suspend','abort','emptied'].forEach(ev=>v.addEventListener(ev,()=>{let e='';if(ev==='error'&&v.error)e=' code='+v.error.code;log('video.'+ev+' readyState='+v.readyState+' currentTime='+v.currentTime.toFixed(2)+' vw='+v.videoWidth+e);}));
let lastTime=-1;let frags=0;
function canvasHash(){try{const c=document.createElement('canvas');c.width=64;c.height=36;const x=c.getContext('2d');x.drawImage(v,0,0,64,36);const d=x.getImageData(0,0,64,36).data;let m=0,s=0;for(let i=0;i<d.length;i+=4){const l=(d[i]+d[i+1]+d[i+2])/3;m+=l;s+=l*l;}const n=d.length/4;const mean=m/n;return 'mean='+mean.toFixed(1)+' sd='+Math.sqrt(Math.max(0,s/n-mean*mean)).toFixed(1);}catch(e){return 'canvas-err:'+e.message;}}
setTimeout(()=>log('canvas@15s '+canvasHash()),15000);
setTimeout(()=>log('canvas@30s '+canvasHash()),30000);
v.addEventListener('timeupdate',()=>{if(Math.abs(v.currentTime-lastTime)>=2){lastTime=v.currentTime;log('video.timeupdate currentTime='+v.currentTime.toFixed(2)+' vw='+v.videoWidth);}});
if(window.Hls&&Hls.isSupported()){
  const h=new Hls({maxBufferLength:30});
  h.on(Hls.Events.MANIFEST_PARSED,()=>log('hls.MANIFEST_PARSED levels='+h.levels.length));
  h.on(Hls.Events.LEVEL_LOADED,(e,d)=>log('hls.LEVEL_LOADED totalduration='+(d.details?d.details.totalduration:'?')));
  h.on(Hls.Events.FRAG_LOADED,()=>{frags++;if(frags%5===1)log('hls.FRAG_LOADED n='+frags);});
  h.on(Hls.Events.ERROR,(e,d)=>log('hls.ERROR type='+d.type+' details='+d.details+' fatal='+d.fatal));
  h.loadSource(src);h.attachMedia(v);
  v.play().catch(e=>log('play() rejected: '+e.message));
}else{log('HLS NOT SUPPORTED, trying native');v.src=src;v.play().catch(e=>log('play() rejected: '+e.message));}
setTimeout(()=>{log('END readyState='+v.readyState+' currentTime='+v.currentTime.toFixed(2)+' vw='+v.videoWidth+' paused='+v.paused+' frags='+frags+' canvas@45s '+canvasHash());document.title='DONE';},45000);
</script>"##;

        const DASH_PAGE: &str = r##"<!doctype html><meta charset="utf-8"><title>RUNNING</title>
<video id="v" muted autoplay playsinline style="width:640px;height:360px;background:#000"></video>
<pre id="log"></pre>
<script src="dash.all.min.js"></script>
<script>
const logEl=document.getElementById('log');const lines=[];
function log(m){const t=(performance.now()/1000).toFixed(2);lines.push(t+'s '+m);logEl.textContent=lines.join('\n');}
const q=new URLSearchParams(location.search);const src=q.get('src');
const v=document.getElementById('v');
log('dashjs present='+!!window.dashjs);
log('MSE avc1.64001F='+(window.MediaSource&&MediaSource.isTypeSupported('video/mp4; codecs="avc1.64001F"')));
['error','stalled','waiting','playing','pause','loadedmetadata','canplay','suspend','abort','emptied'].forEach(ev=>v.addEventListener(ev,()=>{let e='';if(ev==='error'&&v.error)e=' code='+v.error.code;log('video.'+ev+' readyState='+v.readyState+' currentTime='+v.currentTime.toFixed(2)+' vw='+v.videoWidth+e);}));
let lastTime=-1;
function canvasHash(){try{const c=document.createElement('canvas');c.width=64;c.height=36;const x=c.getContext('2d');x.drawImage(v,0,0,64,36);const d=x.getImageData(0,0,64,36).data;let m=0,s=0;for(let i=0;i<d.length;i+=4){const l=(d[i]+d[i+1]+d[i+2])/3;m+=l;s+=l*l;}const n=d.length/4;const mean=m/n;return 'mean='+mean.toFixed(1)+' sd='+Math.sqrt(Math.max(0,s/n-mean*mean)).toFixed(1);}catch(e){return 'canvas-err:'+e.message;}}
setTimeout(()=>log('canvas@15s '+canvasHash()),15000);
setTimeout(()=>log('canvas@30s '+canvasHash()),30000);
v.addEventListener('timeupdate',()=>{if(Math.abs(v.currentTime-lastTime)>=2){lastTime=v.currentTime;log('video.timeupdate currentTime='+v.currentTime.toFixed(2)+' vw='+v.videoWidth);}});
const player=dashjs.MediaPlayer().create();
const EV=dashjs.MediaPlayer.events;
Object.keys(EV).forEach(k=>{try{player.on(EV[k],(e)=>{let d='';if(e&&e.error){const er=e.error;d=' error='+(er.code||er.message||JSON.stringify(er).slice(0,200));}log('dash.'+k+d);});}catch(err){}});
player.initialize(v,src,false);
v.play().catch(e=>log('play() rejected: '+e.message));
setTimeout(()=>{log('END readyState='+v.readyState+' currentTime='+v.currentTime.toFixed(2)+' vw='+v.videoWidth+' paused='+v.paused+' canvas@45s '+canvasHash());document.title='DONE';},45000);
</script>"##;

        let mut ctx = probe_setup().await;
        let feed = load_live_feed_mirror(&ctx.client)
            .await
            .expect("mirror live feed loads");
        let events = live_events_with_tokens(&feed);
        println!("live events with tokens: {}", events.len());
        let mut chosen: Option<(String, String, String)> = None;
        'outer: for (label, _sport, streams) in &events {
            for (server, stype, token) in streams {
                match resolve_for_probe(&mut ctx, token, stype).await {
                    Ok((proxy_url, StreamKind::Dash, _u, _h)) => {
                        chosen = Some((label.clone(), server.clone(), proxy_url));
                        break 'outer;
                    }
                    Ok((_p, kind, _u, _h)) => {
                        println!(
                            "{label} / {server}: kind={} (not DASH, skip)",
                            kind.as_str()
                        )
                    }
                    Err(e) => println!("{label} / {server}: resolve failed: {e}"),
                }
            }
        }
        let (label, server, proxy_url) = chosen.expect("no live DASH event stream resolved");
        println!("REPACK source: {label} / {server}");

        let (status, body) = proxy_get(&ctx.pclient, &proxy_url, None)
            .await
            .expect("MPD fetch");
        assert_eq!(status, 200, "MPD HTTP {status}");
        let mpd = String::from_utf8_lossy(&body).into_owned();
        let reps = parse_mpd_video_reps(&mpd);
        assert!(!reps.is_empty(), "no video reps parsed");
        // Highest-bandwidth rep at or under 3 Mbps, else the lowest.
        let mut order: Vec<usize> = (0..reps.len()).collect();
        order.sort_by_key(|&i| reps[i].bandwidth.parse::<u64>().unwrap_or(0));
        let rep_idx = order
            .iter()
            .rev()
            .find(|&&i| reps[i].bandwidth.parse::<u64>().unwrap_or(u64::MAX) <= 3_000_000)
            .copied()
            .or(order.first().copied())
            .unwrap();
        let rep = &reps[rep_idx];
        let audio_rep = parse_mpd_audio_rep(&mpd);
        println!(
            "video reps={} picked id={} bw={} timeline_entries={} audio={}",
            reps.len(),
            rep.id,
            rep.bandwidth,
            rep.timeline.len(),
            audio_rep.is_some()
        );
        let subst = |u: &str, n: u64, t: u64, r: &DashRep| {
            u.replace("$Number$", &n.to_string())
                .replace("$Time$", &t.to_string())
                .replace("$RepresentationID$", &r.id)
                .replace("$Bandwidth$", &r.bandwidth)
        };
        // Candidate (number, time) pairs: last 30 timeline segments,
        // dropping the final 2 (live edge may still be written).
        let mut pairs: Vec<(u64, u64)> = Vec::new();
        if !rep.timeline.is_empty() {
            let mut n = rep.start_number;
            let mut cur_t: Option<u64> = None;
            for (t, d, r) in &rep.timeline {
                let mut tt = *t;
                if tt == 0 {
                    if let Some(prev_t) = cur_t {
                        tt = prev_t;
                    }
                }
                for _ in 0..=*r {
                    pairs.push((n, tt));
                    n += 1;
                    tt += *d;
                }
                cur_t = Some(tt);
            }
        }
        if pairs.is_empty() {
            for k in 0..90u64 {
                pairs.push((rep.start_number + k, 0));
            }
        }
        let take = pairs.len().min(90);
        let mut candidates = pairs[pairs.len() - take..].to_vec();
        if candidates.len() > 2 {
            candidates.truncate(candidates.len() - 2);
        }
        println!(
            "fetching {} video segments (numbers {}..{})",
            candidates.len(),
            candidates.first().map(|(n, _)| *n).unwrap_or(0),
            candidates.last().map(|(n, _)| *n).unwrap_or(0)
        );

        let outdir = ctx.scratch.join("repack");
        let _ = std::fs::create_dir_all(&outdir);
        let mut seg_paths: Vec<std::path::PathBuf> = Vec::new();
        let mut init_path: Option<std::path::PathBuf> = None;
        if !rep.init.is_empty() {
            let u = subst(&rep.init, candidates[0].0, candidates[0].1, rep);
            if let Ok((200, bytes)) = proxy_get(&ctx.pclient, &u, None).await {
                if !bytes.is_empty() {
                    let p = outdir.join("v-init.bin");
                    if std::fs::write(&p, &bytes).is_ok() {
                        init_path = Some(p);
                    }
                }
            }
        }
        for (i, (n, t)) in candidates.iter().enumerate() {
            let u = subst(&rep.media, *n, *t, rep);
            if let Ok((200, bytes)) = proxy_get(&ctx.pclient, &u, None).await {
                if !bytes.is_empty() {
                    let p = outdir.join(format!("v-seg{i:02}.m4s"));
                    if std::fs::write(&p, &bytes).is_ok() {
                        seg_paths.push(p);
                    }
                }
            }
        }
        println!(
            "video segments fetched: {}/{}",
            seg_paths.len(),
            candidates.len()
        );
        assert!(seg_paths.len() >= 10, "too few video segments fetched");

        // Audio, same segment numbers, best effort.
        let mut aseg_paths: Vec<std::path::PathBuf> = Vec::new();
        let mut ainit_path: Option<std::path::PathBuf> = None;
        if let Some(arep) = &audio_rep {
            if !arep.init.is_empty() {
                let u = subst(&arep.init, candidates[0].0, candidates[0].1, arep);
                if let Ok((200, bytes)) = proxy_get(&ctx.pclient, &u, None).await {
                    if !bytes.is_empty() {
                        let p = outdir.join("a-init.bin");
                        if std::fs::write(&p, &bytes).is_ok() {
                            ainit_path = Some(p);
                        }
                    }
                }
            }
            for (i, (n, t)) in candidates.iter().enumerate() {
                let u = subst(&arep.media, *n, *t, arep);
                if let Ok((200, bytes)) = proxy_get(&ctx.pclient, &u, None).await {
                    if !bytes.is_empty() {
                        let p = outdir.join(format!("a-seg{i:02}.m4s"));
                        if std::fs::write(&p, &bytes).is_ok() {
                            aseg_paths.push(p);
                        }
                    }
                }
            }
            println!(
                "audio segments fetched: {}/{}",
                aseg_paths.len(),
                candidates.len()
            );
        }
        let has_audio = ainit_path.is_some() && !aseg_paths.is_empty();

        // Combined inputs (init + segments appended, as in the decode probe).
        let combined_v = outdir.join("combined_v.mp4");
        {
            let mut buf: Vec<u8> = Vec::new();
            if let Some(p) = &init_path {
                buf.extend_from_slice(&std::fs::read(p).unwrap_or_default());
            }
            for p in &seg_paths {
                buf.extend_from_slice(&std::fs::read(p).unwrap_or_default());
            }
            std::fs::write(&combined_v, &buf).expect("write combined video");
            println!("combined video bytes={}", buf.len());
        }
        let combined_a = outdir.join("combined_a.mp4");
        if has_audio {
            let mut buf: Vec<u8> = Vec::new();
            if let Some(p) = &ainit_path {
                buf.extend_from_slice(&std::fs::read(p).unwrap_or_default());
            }
            for p in &aseg_paths {
                buf.extend_from_slice(&std::fs::read(p).unwrap_or_default());
            }
            std::fs::write(&combined_a, &buf).expect("write combined audio");
        }
        if let Some(v) = ffprobe_streams(&combined_v) {
            println!("source video: {}", codec_desc_plain(&v));
        }
        // Sync samples (packet flags) are ground truth for keyframes —
        // decode-based counting sees nothing when the window starts
        // mid-GOP. The re-encode-clean job seeks to this timestamp.
        let (first_kf, total_kf) = sync_sample_info(&combined_v).unwrap_or((-1.0, 0));
        let (dec_first_kf, dec_total_kf) = keyframe_info(&combined_v).unwrap_or((-1.0, 0));
        let src_frames = ffprobe_count(&combined_v)
            .and_then(|v| frames_and_codec(&v).0)
            .unwrap_or(0);
        println!(
            "source decode: frames={src_frames} (expected ~{}) sync_samples={total_kf} first_sync_at={first_kf:.2}s decoded_keyframes={dec_total_kf} first_dec_kf_at={dec_first_kf:.2}s",
            seg_paths.len() * 50
        );
        let t0 = start_time(&combined_v);
        let offset = if t0 > 1.0 {
            format!("{:.3}", -t0)
        } else {
            "0".to_string()
        };
        println!("source start_time={t0:.3}s output_ts_offset={offset}");

        let s = |x: &str| x.to_string();
        let inputs_v: Vec<String> = vec![s("-i"), combined_v.to_string_lossy().into_owned()];
        let inputs_a: Vec<String> = if has_audio {
            vec![s("-i"), combined_a.to_string_lossy().into_owned()]
        } else {
            vec![]
        };
        let maps: Vec<String> = if has_audio {
            vec![s("-map"), s("0:v:0"), s("-map"), s("1:a:0")]
        } else {
            vec![s("-map"), s("0:v:0")]
        };
        let args_for = |job: &str| -> Vec<String> {
            let mut a: Vec<String> = vec![s("-y"), s("-v"), s("error")];
            a.extend(inputs_v.clone());
            a.extend(inputs_a.clone());
            match job {
                "remux-hls" => {
                    a.extend(maps.clone());
                    a.extend([s("-c"), s("copy"), s("-output_ts_offset"), offset.clone()]);
                    a.extend([
                        s("-f"),
                        s("hls"),
                        s("-hls_time"),
                        s("2"),
                        s("-hls_list_size"),
                        s("0"),
                        s("-hls_segment_filename"),
                        outdir
                            .join("remux_seg_%03d.ts")
                            .to_string_lossy()
                            .into_owned(),
                        outdir.join("remux.m3u8").to_string_lossy().into_owned(),
                    ]);
                }
                "reenc-hls" => {
                    // Lenient decode: the source window starts mid-GOP
                    // with broken references; without error concealment
                    // the decoder aborts (error rate > max) and the
                    // encode produces nothing.
                    a.insert(3, s("-err_detect"));
                    a.insert(4, s("ignore_err"));
                    a.insert(5, s("-ec"));
                    a.insert(6, s("guess_mvs+deblock"));
                    a.extend(maps.clone());
                    a.extend([
                        s("-c:v"),
                        s("libx264"),
                        s("-preset"),
                        s("veryfast"),
                        s("-crf"),
                        s("23"),
                        s("-g"),
                        s("50"),
                        s("-keyint_min"),
                        s("50"),
                        s("-sc_threshold"),
                        s("0"),
                        s("-pix_fmt"),
                        s("yuv420p"),
                    ]);
                    if has_audio {
                        a.extend([s("-c:a"), s("aac"), s("-b:a"), s("128k")]);
                    }
                    a.extend([s("-output_ts_offset"), offset.clone()]);
                    a.extend([
                        s("-f"),
                        s("hls"),
                        s("-hls_time"),
                        s("2"),
                        s("-hls_list_size"),
                        s("0"),
                        s("-hls_segment_filename"),
                        outdir
                            .join("reenc_seg_%03d.ts")
                            .to_string_lossy()
                            .into_owned(),
                        outdir.join("reenc.m3u8").to_string_lossy().into_owned(),
                    ]);
                }
                "reenc-clean-hls" => {
                    // Start the encode at the first source keyframe so
                    // the output is clean from its first frame. The
                    // keyframe timestamp comes from packet flags
                    // (sync samples), not decode. Lenient flags stay
                    // on: open-GOP frames after the IDR can still
                    // reference the previous GOP.
                    a.insert(3, s("-ss"));
                    a.insert(4, format!("{first_kf:.3}"));
                    a.insert(5, s("-err_detect"));
                    a.insert(6, s("ignore_err"));
                    a.insert(7, s("-ec"));
                    a.insert(8, s("guess_mvs+deblock"));
                    a.extend(maps.clone());
                    a.extend([
                        s("-c:v"),
                        s("libx264"),
                        s("-preset"),
                        s("veryfast"),
                        s("-crf"),
                        s("23"),
                        s("-g"),
                        s("50"),
                        s("-keyint_min"),
                        s("50"),
                        s("-sc_threshold"),
                        s("0"),
                        s("-pix_fmt"),
                        s("yuv420p"),
                    ]);
                    if has_audio {
                        a.extend([s("-c:a"), s("aac"), s("-b:a"), s("128k")]);
                    }
                    a.extend([
                        s("-f"),
                        s("hls"),
                        s("-hls_time"),
                        s("2"),
                        s("-hls_list_size"),
                        s("0"),
                        s("-hls_segment_filename"),
                        outdir
                            .join("reenc2_seg_%03d.ts")
                            .to_string_lossy()
                            .into_owned(),
                        outdir.join("reenc2.m3u8").to_string_lossy().into_owned(),
                    ]);
                }
                "remux-dash" => {
                    a.extend(maps.clone());
                    a.extend([s("-c"), s("copy"), s("-output_ts_offset"), offset.clone()]);
                    a.extend([
                        s("-f"),
                        s("dash"),
                        s("-seg_duration"),
                        s("2"),
                        s("-use_template"),
                        s("1"),
                        s("-use_timeline"),
                        s("1"),
                        s("-init_seg_name"),
                        s("remuxdash_init.mp4"),
                        s("-media_seg_name"),
                        s("remuxdash_$Number$.m4s"),
                        outdir.join("remuxdash.mpd").to_string_lossy().into_owned(),
                    ]);
                }
                _ => unreachable!(),
            }
            a
        };

        for job in ["remux-hls", "reenc-hls", "reenc-clean-hls", "remux-dash"] {
            if job == "reenc-clean-hls" && first_kf < 0.0 {
                println!("{job}: SKIPPED (no keyframe found in source window)");
                continue;
            }
            let args = args_for(job);
            // remux-dash uses relative segment names: run it with the
            // output dir as cwd so its segments land next to the MPD.
            let dir = if job == "remux-dash" {
                Some(outdir.as_path())
            } else {
                None
            };
            let (ok, wall, avg, max, tail) = run_ffmpeg(&args, dir);
            println!("{job}: ok={ok} wall={wall:.1}s avg_cpu={avg:.0}% max_cpu={max:.0}%");
            if !ok {
                println!("{job} stderr tail:\n{tail}");
            }
        }

        // Output inventory + decode checks.
        let count_matching = |prefix: &str, suffix: &str| -> usize {
            std::fs::read_dir(&outdir)
                .map(|rd| {
                    rd.filter_map(|e| e.ok())
                        .filter(|e| {
                            let n = e.file_name().to_string_lossy().into_owned();
                            n.starts_with(prefix) && n.ends_with(suffix)
                        })
                        .count()
                })
                .unwrap_or(0)
        };
        println!(
            "outputs: remux segs={} reenc segs={} reenc2 segs={} dash segs={}",
            count_matching("remux_seg_", ".ts"),
            count_matching("reenc_seg_", ".ts"),
            count_matching("reenc2_seg_", ".ts"),
            count_matching("remuxdash_", ".m4s")
        );
        for (name, m3u8) in [
            ("remux", outdir.join("remux.m3u8")),
            ("reenc", outdir.join("reenc.m3u8")),
            ("reenc2", outdir.join("reenc2.m3u8")),
        ] {
            if m3u8.exists() {
                let frames = ffprobe_count(&m3u8).and_then(|v| frames_and_codec(&v).0);
                println!("{name}.m3u8 decode frames={frames:?}");
            } else {
                println!("{name}.m3u8 MISSING");
            }
        }
        let first_ts = |prefix: &str| -> Option<std::path::PathBuf> {
            std::fs::read_dir(&outdir)
                .ok()?
                .filter_map(|e| e.ok())
                .find_map(|e| {
                    let n = e.file_name().to_string_lossy().into_owned();
                    if n.starts_with(prefix) && n.ends_with(".ts") {
                        Some(e.path())
                    } else {
                        None
                    }
                })
        };
        for (name, prefix) in [
            ("remux", "remux_seg_"),
            ("reenc", "reenc_seg_"),
            ("reenc2", "reenc2_seg_"),
        ] {
            if let Some(p) = first_ts(prefix) {
                let (fk, tk) = keyframe_info(&p).unwrap_or((-1.0, 0));
                let (tot, _) = ffprobe_frame_kinds(&p).unwrap_or((0, 0));
                println!("{name} first seg: frames={tot} keyframes={tk} first_kf_at={fk:.2}s");
            }
        }

        // --- Playback in headless Electron (needs $REPACK_PORT server) ---
        let electron = find_electron();
        let port = std::env::var("REPACK_PORT").ok();
        if electron.is_none() || port.is_none() {
            println!(
                "PLAYBACK SKIPPED: electron_found={} REPACK_PORT={port:?} (extract Electron to scratch-probe/electron/ + app to scratch-probe/electron-app/, start a loopback server on scratch-probe/repack/ and set REPACK_PORT to enable)",
                electron.is_some()
            );
        } else {
            let (electron, electron_app) = electron.unwrap();
            let port = port.unwrap();
            println!("electron: {electron} app: {electron_app}");
            let vendor = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("..")
                .join("src")
                .join("vendor");
            let _ = std::fs::copy(vendor.join("hls.min.js"), outdir.join("hls.min.js"));
            let _ = std::fs::copy(
                vendor.join("dash.all.min.js"),
                outdir.join("dash.all.min.js"),
            );
            std::fs::write(outdir.join("hls-test.html"), HLS_PAGE).expect("write hls page");
            std::fs::write(outdir.join("dash-test.html"), DASH_PAGE).expect("write dash page");
            let base = format!("http://127.0.0.1:{port}");
            let mut jobs: Vec<(&str, &str, &str, Option<&str>)> = vec![
                ("remux-hls", "hls-test.html", "remux.m3u8", Some("remux")),
                ("reenc-hls", "hls-test.html", "reenc.m3u8", Some("reenc")),
            ];
            if outdir.join("reenc2.m3u8").exists() {
                jobs.push(("reenc2-hls", "hls-test.html", "reenc2.m3u8", Some("reenc2")));
            }
            jobs.push((
                "remux-dash",
                "dash-test.html",
                "remuxdash.mpd",
                Some("remuxdash"),
            ));
            for (idx, (name, page, src, shot_prefix)) in jobs.iter().enumerate() {
                let url = format!("{base}/{page}?src={src}");
                println!("--- PLAY {name} ---");
                let (shot_a, shot_b) = match shot_prefix {
                    Some(prefix) => (
                        Some(outdir.join(format!("{prefix}_shot_a.png"))),
                        Some(outdir.join(format!("{prefix}_shot_b.png"))),
                    ),
                    None => (None, None),
                };
                match electron_run(
                    &electron,
                    &electron_app,
                    &url,
                    &format!("/tmp/vertex-repack-electron/play-{idx}"),
                    shot_a.as_deref(),
                    shot_b.as_deref(),
                ) {
                    Some(log) => {
                        for line in log.lines() {
                            println!("  {name} {line}");
                        }
                    }
                    None => println!("  {name}: electron run failed (no page log)"),
                }
                if let (Some(a), Some(b)) = (&shot_a, &shot_b) {
                    let sz =
                        |p: &std::path::Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                    println!("  {name} screenshots: a_bytes={} b_bytes={}", sz(a), sz(b));
                }
            }

            // --- LIVE phase: continuous transcode of the live MPD ---
            // Round-1 finding: the proxy's rewritten MPD is not valid
            // XML — template URLs carry raw `&` (`?token=…&n=$Number$…`)
            // and ffmpeg's XML parser rejects the manifest outright
            // ("missing root node"). Workaround inside this probe only:
            // fetch the MPD, escape bare `&` to `&amp;`, serve the
            // fixed snapshot from the loopback server and point ffmpeg
            // at that. Segment URLs still go through the proxy, so the
            // upstream URL never leaves Rust memory.
            let live_dir = outdir.join("live");
            let _ = std::fs::create_dir_all(&live_dir);
            let live_m3u8 = live_dir.join("live.m3u8");
            let fixed_mpd = live_dir.join("fixed.mpd");
            let mut live_input: Option<String> = None;
            if let Ok((200, mpd_bytes)) = proxy_get(&ctx.pclient, &proxy_url, None).await {
                let raw = String::from_utf8_lossy(&mpd_bytes).into_owned();
                // Escape bare & (not already part of an entity).
                let mut fixed = String::with_capacity(raw.len() + 64);
                let mut rest = raw.as_str();
                while let Some(idx) = rest.find('&') {
                    fixed.push_str(&rest[..idx]);
                    let after = &rest[idx + 1..];
                    let is_entity = after.starts_with("amp;")
                        || after.starts_with("lt;")
                        || after.starts_with("gt;")
                        || after.starts_with("quot;")
                        || after.starts_with("apos;")
                        || (after.starts_with('#')
                            && after[1..]
                                .chars()
                                .take_while(|c| c.is_ascii_digit())
                                .count()
                                > 0
                            && after[1..].chars().find(|c| !c.is_ascii_digit()) == Some(';'));
                    fixed.push_str(if is_entity { "&" } else { "&amp;" });
                    rest = after;
                }
                fixed.push_str(rest);
                if std::fs::write(&fixed_mpd, &fixed).is_ok() {
                    println!("LIVE: fixed MPD snapshot written (raw & escaped)");
                    live_input = Some(format!("{base}/live/fixed.mpd"));
                }
            }
            let Some(live_input) = live_input else {
                println!("LIVE SKIPPED: could not fetch/fix the MPD snapshot");
                // Fall through to cleanup below.
                for p in seg_paths.iter().chain(aseg_paths.iter()) {
                    let _ = std::fs::remove_file(p);
                }
                if let Some(p) = &init_path {
                    let _ = std::fs::remove_file(p);
                }
                if let Some(p) = &ainit_path {
                    let _ = std::fs::remove_file(p);
                }
                let _ = std::fs::remove_file(&combined_v);
                let _ = std::fs::remove_file(&combined_a);
                println!("REPACK done: outputs in {}", outdir.display());
                return;
            };
            let live_log_file =
                std::fs::File::create(live_dir.join("ffmpeg.log")).expect("live log file");
            let t_live = Instant::now();
            let mut live_child = std::process::Command::new("ffmpeg")
                .args([
                    "-y",
                    "-v",
                    "info",
                    "-err_detect",
                    "ignore_err",
                    "-ec",
                    "guess_mvs+deblock",
                    "-i",
                    &live_input,
                    "-map",
                    "0:v:0",
                    "-c:v",
                    "libx264",
                    "-preset",
                    "veryfast",
                    "-crf",
                    "23",
                    "-g",
                    "50",
                    "-keyint_min",
                    "50",
                    "-sc_threshold",
                    "0",
                    "-pix_fmt",
                    "yuv420p",
                    "-f",
                    "hls",
                    "-hls_time",
                    "2",
                    "-hls_list_size",
                    "6",
                    "-hls_flags",
                    "delete_segments+append_list",
                    "-hls_segment_filename",
                    &live_dir.join("live_seg_%03d.ts").to_string_lossy(),
                    &live_m3u8.to_string_lossy(),
                ])
                .stdout(std::process::Stdio::null())
                .stderr(std::process::Stdio::from(live_log_file))
                .spawn()
                .expect("live ffmpeg spawns");
            let (stop, sampler_h) = start_sampler(live_child.id());
            let mut first_segs: Option<f64> = None;
            for _ in 0..75 {
                if let Ok(pl) = std::fs::read_to_string(&live_m3u8) {
                    if pl.matches("#EXTINF").count() >= 3 {
                        first_segs = Some(t_live.elapsed().as_secs_f64());
                        break;
                    }
                }
                if let Ok(Some(_)) = live_child.try_wait() {
                    break;
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
            println!(
                "LIVE transcode: first 3 segments after {} (ffmpeg exited early: {})",
                first_segs
                    .map(|s| format!("{s:.1}s"))
                    .unwrap_or_else(|| "NEVER".to_string()),
                matches!(live_child.try_wait(), Ok(Some(_)))
            );
            if first_segs.is_some() {
                let live_url = format!("{base}/hls-test.html?src=live/live.m3u8");
                println!("--- PLAY live-hls ---");
                let a = outdir.join("live_shot_a.png");
                let b = outdir.join("live_shot_b.png");
                match electron_run(
                    &electron,
                    &electron_app,
                    &live_url,
                    "/tmp/vertex-repack-electron/live",
                    Some(&a),
                    Some(&b),
                ) {
                    Some(log) => {
                        for line in log.lines() {
                            println!("  live {line}");
                        }
                    }
                    None => println!("  live: electron run failed (no page log)"),
                }
                let sz = |p: &std::path::Path| std::fs::metadata(p).map(|m| m.len()).unwrap_or(0);
                println!("  live screenshots: a_bytes={} b_bytes={}", sz(&a), sz(&b));
            }
            let _ = live_child.kill();
            let _ = live_child.wait();
            let (avg, max) = finish_sampler(stop, sampler_h);
            println!(
                "LIVE transcode: wall={:.1}s avg_cpu={avg:.0}% max_cpu={max:.0}%",
                t_live.elapsed().as_secs_f64()
            );
            if let Ok(log) = std::fs::read_to_string(live_dir.join("ffmpeg.log")) {
                let tail: Vec<&str> = log.lines().rev().take(6).collect();
                println!(
                    "LIVE ffmpeg stderr tail:\n{}",
                    tail.into_iter().rev().collect::<Vec<_>>().join("\n")
                );
            }
        }

        // Clean up raw media: segments + combined inputs. The
        // re-packaged HLS/DASH outputs stay for the playback harness.
        for p in seg_paths.iter().chain(aseg_paths.iter()) {
            let _ = std::fs::remove_file(p);
        }
        if let Some(p) = &init_path {
            let _ = std::fs::remove_file(p);
        }
        if let Some(p) = &ainit_path {
            let _ = std::fs::remove_file(p);
        }
        let _ = std::fs::remove_file(&combined_v);
        let _ = std::fs::remove_file(&combined_a);
        println!("REPACK done: outputs in {}", outdir.display());
    }
    #[test]
    fn sniff_evidence_helpers() {
        assert_eq!(
            kind_from_content_type("application/dash+xml; charset=utf-8"),
            Some(StreamKind::Dash)
        );
        assert_eq!(
            kind_from_content_type("application/vnd.apple.mpegurl"),
            Some(StreamKind::Hls)
        );
        assert_eq!(kind_from_content_type("video/mp4"), Some(StreamKind::Mp4));
        assert_eq!(kind_from_content_type("video/mp2t"), Some(StreamKind::Ts));
        assert_eq!(kind_from_content_type("application/octet-stream"), None);
        assert_eq!(kind_from_hint("dash"), StreamKind::Dash);
        assert_eq!(kind_from_hint("hls"), StreamKind::Hls);
        assert_eq!(kind_from_hint(""), StreamKind::Unknown);
    }

    /// Tiny sniff fixture: answers based on whether the request
    /// carried a Range header, so the retry-without-Range path is
    /// observable. `ranged` / `plain` are (status, content-type,
    /// body) for each request shape.
    async fn sniff_fixture(
        ranged: (u16, &'static str, &'static str),
        plain: (u16, &'static str, &'static str),
    ) -> String {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            loop {
                let Ok((mut sock, _)) = listener.accept().await else {
                    break;
                };
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let n = sock.read(&mut buf).await.unwrap_or(0);
                    let head = String::from_utf8_lossy(&buf[..n]).to_ascii_lowercase();
                    let (status, ctype, body) = if head.contains("range:") {
                        ranged
                    } else {
                        plain
                    };
                    let reason = if status == 200 { "OK" } else { "Error" };
                    let resp = format!(
                        "HTTP/1.1 {status} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                        body.len()
                    );
                    let _ = sock.write_all(resp.as_bytes()).await;
                });
            }
        });
        format!("http://127.0.0.1:{port}/stream")
    }

    fn sniff_test_client() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .build()
            .expect("test client builds")
    }

    #[tokio::test]
    async fn sniff_retries_without_range_and_uses_body() {
        // Host 403s Range requests; the plain retry serves an MPD.
        // The "hls" channel hint must not win over the real body.
        let url = sniff_fixture(
            (403, "text/plain", "no ranges"),
            (
                200,
                "application/octet-stream",
                "<?xml version=\"1.0\"?>\n<MPD></MPD>",
            ),
        )
        .await;
        let kind = sniff_kind(&sniff_test_client(), &url, &HashMap::new(), "hls").await;
        assert_eq!(kind, StreamKind::Dash);
    }

    #[tokio::test]
    async fn sniff_fetch_failure_is_unknown_not_the_hint() {
        // Both fetches fail: Unknown, never the default "hls" hint.
        let url = sniff_fixture((404, "text/plain", "gone"), (404, "text/plain", "gone")).await;
        let kind = sniff_kind(&sniff_test_client(), &url, &HashMap::new(), "hls").await;
        assert_eq!(kind, StreamKind::Unknown);
    }

    #[tokio::test]
    async fn sniff_uses_content_type_when_body_inconclusive() {
        let url = sniff_fixture(
            (200, "application/dash+xml", "not a manifest body"),
            (200, "application/dash+xml", "not a manifest body"),
        )
        .await;
        let kind = sniff_kind(&sniff_test_client(), &url, &HashMap::new(), "hls").await;
        assert_eq!(kind, StreamKind::Dash);
        // Successful but fully inconclusive: the hint is the last
        // resort, as before.
        let url = sniff_fixture(
            (200, "application/octet-stream", "???"),
            (200, "application/octet-stream", "???"),
        )
        .await;
        let kind = sniff_kind(&sniff_test_client(), &url, &HashMap::new(), "mp4").await;
        assert_eq!(kind, StreamKind::Mp4);
    }
}
