//! Durbar Sportz source (`source: "durbar"`): an alternate live-events
//! + channels backend behind the existing Tauri commands.
//!
//! The API is two plain-JSON endpoints on
//! `admin.durbarsportz.workers.dev` (`/api/matches`, `/api/channels`).
//! Unlike the Vertex feeds, its payloads carry ready-to-play stream
//! URLs and ClearKey kid/key pairs, so the rules here are stricter:
//!
//! * Payloads are cached in memory for at most 60 seconds.
//!   `force` / `refresh_feeds` bypass the cache and refetch. The
//!   loaded payload is also persisted **encrypted at rest**
//!   (`last_good.rs`, `.bak` mirror included) and every refresh
//!   UNIONS over it (never-delete, ported from Android): fresh
//!   matches/channels/servers lead, anything removed or shrunk
//!   upstream stays loaded behind them, ended matches included.
//!   A failed or emptied refetch serves the full last-good copy
//!   (marked `stale`) instead of an error or a blank list.
//!   Plaintext payloads are never written.
//! * Stream URLs and kid/key material never leave Rust memory except
//!   through the existing resolve path (loopback proxy session +
//!   `DrmInfo` in the resolve result, exactly like Vertex streams).
//!   The frontend shapes built here carry metadata only: event /
//!   channel / stream ids (prefixed `durbar:`), titles, stream type,
//!   and `has_token` / `token_source: "durbar"` availability flags.
//! * Nothing here logs or returns a stream URL or key: error strings
//!   name the API host and the failed step, never a URL path, query,
//!   or response body. The raw structs deliberately do not derive
//!   `Debug`, so they cannot be printed by accident.
//! * No ad-related fields from the payload are read or forwarded.

use crate::feeds::{
    Event, EventStreamRef, LiveEventsResult, MatchTypeRef, SportRef, TeamRef, TournamentRef,
};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, Weak};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

/// API host (the only part of any Durbar URL an error may name).
const API_HOST: &str = "admin.durbarsportz.workers.dev";
const MATCHES_URL: &str = "https://admin.durbarsportz.workers.dev/api/matches";
const CHANNELS_URL: &str = "https://admin.durbarsportz.workers.dev/api/channels";
/// Memory-cache lifetime: payloads carry stream URLs/keys, so they
/// are kept only long enough for a list -> resolve round trip and
/// are then refetched fresh.
const CACHE_TTL: Duration = Duration::from_secs(60);
/// Per-request timeout for the two API endpoints.
const FETCH_TIMEOUT: Duration = Duration::from_secs(15);
/// Response body cap (the real payloads are well under this; the cap
/// only guards against a misbehaving endpoint streaming forever).
const MAX_BODY_BYTES: usize = 8 * 1024 * 1024;
/// Id prefix for every Durbar event/channel id handed to the frontend.
pub(crate) const ID_PREFIX: &str = "durbar:";

/// Whether a command's optional `source` argument selects Durbar.
/// `None`, `""` and `"vertex"` are the default Vertex source;
/// `"durbar"` selects this module; anything else is a clear error
/// rather than a silent fallback to the wrong source.
pub(crate) fn source_is_durbar(source: Option<&str>) -> Result<bool, String> {
    match source.map(|s| s.trim().to_ascii_lowercase()).as_deref() {
        None | Some("") | Some("vertex") => Ok(false),
        Some("durbar") => Ok(true),
        Some(other) => Err(format!(
            "unknown source \"{other}\" (expected \"vertex\" or \"durbar\")"
        )),
    }
}

// ---------------------------------------------------------------------------
// Raw payload model (no Debug — holds URLs and keys; the raw
// payload persists only encrypted, see module docs)
// ---------------------------------------------------------------------------

/// One playable server entry from a match or channel. `url`, `kid`
/// and `key` are secrets in the same sense as resolved Vertex URLs:
/// never logged, never serialized to the frontend (the raw
/// payload persists only encrypted as last-good).
#[derive(Clone)]
pub(crate) struct DurbarServer {
    pub id: String,
    pub name: String,
    pub url: String,
    /// Raw API `type`: `hls` | `mpd` | `direct` (kept verbatim;
    /// mapped for the frontend by [`DurbarServer::stream_type`]).
    pub kind_raw: String,
    /// Raw API `drmType`: `none` | `clearkey`.
    pub drm_type: String,
    pub kid: String,
    pub key: String,
    pub user_agent: String,
    pub referer: String,
}

impl DurbarServer {
    /// Frontend stream type: `mpd` becomes `dash`; `hls` / `direct`
    /// pass through; an unknown/missing type is inferred from the
    /// URL extension, defaulting to `direct`.
    pub(crate) fn stream_type(&self) -> String {
        match self.kind_raw.trim().to_ascii_lowercase().as_str() {
            "hls" | "m3u8" => "hls".to_string(),
            "mpd" | "dash" => "dash".to_string(),
            "direct" => "direct".to_string(),
            _ => match url_extension(&self.url).as_deref() {
                Some("m3u8") => "hls".to_string(),
                Some("mpd") => "dash".to_string(),
                _ => "direct".to_string(),
            },
        }
    }

    /// Hint handed to `resolve::sniff_kind`. For `direct` servers the
    /// URL extension refines the hint (`mp4` / `ts` / manifest
    /// extensions), so an inconclusive sniff still lands on the
    /// right engine; the sniffed body always wins over the hint.
    pub(crate) fn resolve_hint(&self) -> String {
        let stream_type = self.stream_type();
        if stream_type != "direct" {
            return stream_type;
        }
        match url_extension(&self.url).as_deref() {
            Some("mp4") | Some("m4v") | Some("mov") => "mp4".to_string(),
            Some("ts") => "ts".to_string(),
            Some("m3u8") => "hls".to_string(),
            Some("mpd") => "dash".to_string(),
            _ => "direct".to_string(),
        }
    }

    /// Request headers for playback/probing: `Referer` and
    /// `User-Agent` when the API provides them, plus `Origin`
    /// derived from the referer (header-gated hosts commonly check
    /// it). Values that are not valid header values are dropped
    /// rather than sent — the API payload is untrusted input.
    pub(crate) fn headers(&self) -> HashMap<String, String> {
        let mut headers = HashMap::new();
        let referer = self.referer.trim();
        if !referer.is_empty() && is_valid_header_value(referer) {
            headers.insert("Referer".to_string(), referer.to_string());
            if let Some(origin) = origin_of(referer) {
                headers.insert("Origin".to_string(), origin);
            }
        }
        let user_agent = self.user_agent.trim();
        if !user_agent.is_empty() && is_valid_header_value(user_agent) {
            headers.insert("User-Agent".to_string(), user_agent.to_string());
        }
        headers
    }

    /// ClearKey `(kid, key)` when `drmType` is `clearkey` (or
    /// missing with the pair present) and both halves are exactly
    /// 32 hex chars (normalized to lowercase).
    /// Anything else yields `None` — a malformed pair behaves like
    /// no DRM instead of feeding garbage to the player.
    pub(crate) fn clearkey_pair(&self) -> Option<(String, String)> {
        // `drmType: "clearkey"`, or a missing drmType with a valid
        // kid/key pair present (some MPD entries omit the field).
        // An explicit other scheme (`none`, `widevine`, ...) is
        // respected and yields no pair.
        let drm_type = self.drm_type.trim();
        if !drm_type.is_empty() && !drm_type.eq_ignore_ascii_case("clearkey") {
            return None;
        }
        let kid = self.kid.trim().to_ascii_lowercase();
        let key = self.key.trim().to_ascii_lowercase();
        if is_hex32(&kid) && is_hex32(&key) {
            Some((kid, key))
        } else {
            None
        }
    }

    /// True when the server carries a playable http(s) URL. Some
    /// servers (notably `direct`-type match servers) carry a
    /// non-URL placeholder in `url`; those are unplayable and must
    /// report `has_token: false` for every type, not just direct.
    pub(crate) fn has_url(&self) -> bool {
        let url = self.url.trim();
        url.len() > 7
            && (url[..7].eq_ignore_ascii_case("http://")
                || (url.len() > 8 && url[..8].eq_ignore_ascii_case("https://")))
    }
}

/// One match from `/api/matches`.
#[derive(Clone)]
pub(crate) struct DurbarMatch {
    pub id: String,
    pub title: String,
    pub sport: String,
    pub league: String,
    pub team1_name: String,
    pub team1_logo: String,
    pub team2_name: String,
    pub team2_logo: String,
    pub is_live: bool,
    pub is_finished: bool,
    /// Raw `startTime` (`DD/MM/YYYY h:mm:ss AM/PM`, Asia/Dhaka).
    pub start_time_raw: String,
    pub servers: Vec<DurbarServer>,
}

/// One channel from `/api/channels` (or the `channels` array inside
/// the matches payload).
#[derive(Clone)]
pub(crate) struct DurbarChannel {
    pub id: String,
    pub name: String,
    pub category: String,
    pub logo: String,
    #[allow(dead_code)]
    pub is_live: bool,
    pub servers: Vec<DurbarServer>,
}

// ---------------------------------------------------------------------------
// Payload parsing (pure, unit-tested against fixtures)
// ---------------------------------------------------------------------------

fn value_id(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(Value::Number(n)) => n.to_string(),
        _ => String::new(),
    }
}

fn value_str(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        _ => String::new(),
    }
}

/// A field that may be a plain string or an object with a `name`
/// (league/sport/category/team shapes vary across the API).
fn value_name(v: Option<&Value>) -> String {
    match v {
        Some(Value::String(s)) => s.trim().to_string(),
        Some(obj) => value_str(obj.get("name")),
        None => String::new(),
    }
}

fn value_bool(v: Option<&Value>) -> bool {
    match v {
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_i64().map(|i| i != 0).unwrap_or(false),
        Some(Value::String(s)) => {
            matches!(s.trim().to_ascii_lowercase().as_str(), "true" | "1" | "yes")
        }
        _ => false,
    }
}

/// First present field among `keys` on an object value.
fn field<'a>(obj: &'a Value, keys: &[&str]) -> Option<&'a Value> {
    keys.iter().find_map(|k| obj.get(k))
}

fn parse_server(v: &Value) -> DurbarServer {
    DurbarServer {
        id: value_id(v.get("id")),
        name: value_str(v.get("name")),
        url: value_str(v.get("url")),
        kind_raw: value_str(field(v, &["type", "stream_type", "streamType"])),
        drm_type: value_str(field(v, &["drmType", "drm_type", "drm"])),
        kid: value_str(field(v, &["kid", "keyId", "key_id"])),
        key: value_str(v.get("key")),
        user_agent: value_str(field(v, &["userAgent", "user_agent", "ua"])),
        referer: value_str(field(v, &["referer", "referrer", "Referer"])),
    }
}

fn parse_servers(obj: &Value) -> Vec<DurbarServer> {
    field(obj, &["servers", "streams"])
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().map(parse_server).collect())
        .unwrap_or_default()
}

fn parse_match(v: &Value, index: usize) -> DurbarMatch {
    let team = |key: &str| -> (String, String) {
        match v.get(key) {
            Some(Value::String(s)) => (s.trim().to_string(), String::new()),
            Some(obj) => (
                value_str(obj.get("name")),
                value_str(field(obj, &["logo", "image", "icon"])),
            ),
            None => (String::new(), String::new()),
        }
    };
    let (team1_name, team1_logo) = team("team1");
    let (team2_name, team2_logo) = team("team2");
    let mut id = value_id(v.get("id"));
    if id.is_empty() {
        id = value_str(v.get("slug"));
    }
    if id.is_empty() {
        // Keep ids unique/stable within the payload even when the API
        // omits both id and slug.
        id = index.to_string();
    }
    DurbarMatch {
        id,
        title: value_str(v.get("title")),
        sport: value_name(v.get("sport")),
        league: value_name(field(v, &["league", "tournament"])),
        team1_name,
        team1_logo,
        team2_name,
        team2_logo,
        is_live: value_bool(field(v, &["isLive", "is_live", "live"])),
        is_finished: value_bool(field(v, &["isFinished", "is_finished", "finished"])),
        start_time_raw: value_str(field(v, &["startTime", "start_time", "start"])),
        servers: parse_servers(v),
    }
}

fn parse_channel(v: &Value, index: usize) -> DurbarChannel {
    let mut id = value_id(v.get("id"));
    if id.is_empty() {
        id = value_str(v.get("slug"));
    }
    if id.is_empty() {
        id = index.to_string();
    }
    DurbarChannel {
        id,
        name: value_str(v.get("name")),
        category: value_name(v.get("category")),
        logo: value_str(field(v, &["logo", "image", "icon"])),
        is_live: value_bool(field(v, &["isLive", "is_live", "live"])),
        servers: parse_servers(v),
    }
}

/// `success: false` is an API-level failure; a missing `success`
/// with the expected array present is accepted.
fn check_success(payload: &Value, what: &str) -> Result<(), String> {
    if payload.get("success").and_then(|v| v.as_bool()) == Some(false) {
        return Err(format!(
            "Durbar Sportz {what} request failed ({API_HOST}): API reported failure"
        ));
    }
    Ok(())
}

/// Parse the `/api/matches` payload into matches plus the channels
/// array the same payload carries (used as a resolve fallback).
fn parse_matches_payload(
    payload: &Value,
) -> Result<(Vec<DurbarMatch>, Vec<DurbarChannel>), String> {
    check_success(payload, "matches")?;
    let matches = payload
        .get("matches")
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            format!("Durbar Sportz matches response ({API_HOST}) had no matches list")
        })?;
    let channels = payload
        .get("channels")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .enumerate()
                .map(|(i, c)| parse_channel(c, i))
                .collect()
        })
        .unwrap_or_default();
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    let matches: Vec<DurbarMatch> = matches
        .iter()
        .enumerate()
        .map(|(i, m)| parse_match(m, i))
        .filter(|m| seen.insert(m.id.clone()))
        .collect();
    Ok((matches, dedupe_channels(channels)))
}

/// Parse the `/api/channels` payload.
fn parse_channels_payload(payload: &Value) -> Result<Vec<DurbarChannel>, String> {
    check_success(payload, "channels")?;
    let channels = payload
        .get("channels")
        .and_then(|v| v.as_array())
        .ok_or_else(|| {
            format!("Durbar Sportz channels response ({API_HOST}) had no channels list")
        })?;
    Ok(dedupe_channels(
        channels
            .iter()
            .enumerate()
            .map(|(i, c)| parse_channel(c, i))
            .collect(),
    ))
}

/// Drop duplicate channel ids (first occurrence wins, API order
/// preserved) so list ids, grouping and latency slots stay unique.
fn dedupe_channels(channels: Vec<DurbarChannel>) -> Vec<DurbarChannel> {
    let mut seen: std::collections::HashSet<String> = std::collections::HashSet::new();
    channels
        .into_iter()
        .filter(|c| seen.insert(c.id.clone()))
        .collect()
}

// ---------------------------------------------------------------------------
// Time handling: `DD/MM/YYYY h:mm:ss AM/PM` in Asia/Dhaka (UTC+6)
// ---------------------------------------------------------------------------

/// Days since the Unix epoch for a civil date (Howard Hinnant's
/// `days_from_civil`). Caller validates the date first.
fn days_from_civil(year: i64, month: u32, day: u32) -> i64 {
    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400; // [0, 399]
    let mp = if month > 2 { month - 3 } else { month + 9 } as i64; // [0, 11]
    let doy = (153 * mp + 2) / 5 + day as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146097 + doe - 719468
}

/// Civil date for a day count since the Unix epoch
/// (`civil_from_days`, the inverse of [`days_from_civil`]).
fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097; // [0, 146096]
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365; // [0, 399]
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153; // [0, 11]
    let day = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let month = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if month <= 2 { y + 1 } else { y }, month, day)
}

fn is_leap_year(year: i64) -> bool {
    (year % 4 == 0 && year % 100 != 0) || year % 400 == 0
}

fn days_in_month(year: i64, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if is_leap_year(year) {
                29
            } else {
                28
            }
        }
        _ => 0,
    }
}

/// Parse `DD/MM/YYYY h:mm:ss AM/PM` as Asia/Dhaka wall time (UTC+6,
/// no DST) into a Unix timestamp. `None` on any shape/range problem
/// — an unparseable start time must not sink the whole event list.
fn parse_dhaka_start_time(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    let (date_part, rest) = raw.split_once(' ')?;
    let mut date = date_part.split('/');
    let day: u32 = date.next()?.parse().ok()?;
    let month: u32 = date.next()?.parse().ok()?;
    let year: i64 = date.next()?.parse().ok()?;
    if date.next().is_some() || !(1..=12).contains(&month) {
        return None;
    }
    if day == 0 || day > days_in_month(year, month) {
        return None;
    }
    let mut time_parts = rest.split_whitespace();
    let time_part = time_parts.next()?;
    let meridiem = time_parts.next()?.to_ascii_uppercase();
    if time_parts.next().is_some() {
        return None;
    }
    let mut time = time_part.split(':');
    let hour12: u32 = time.next()?.parse().ok()?;
    let minute: u32 = time.next()?.parse().ok()?;
    let second: u32 = time.next()?.parse().ok()?;
    if time.next().is_some() || !(1..=12).contains(&hour12) || minute > 59 || second > 59 {
        return None;
    }
    let hour24 = match meridiem.as_str() {
        "AM" => hour12 % 12,
        "PM" => hour12 % 12 + 12,
        _ => return None,
    };
    let days = days_from_civil(year, month, day);
    // Dhaka wall time is UTC+6 year-round.
    Some(days * 86_400 + hour24 as i64 * 3_600 + minute as i64 * 60 + second as i64 - 6 * 3_600)
}

/// Format a Unix timestamp as ISO-8601 UTC (`2026-12-09T17:45:00Z`),
/// the `start_time_utc` / `server_time_utc` shape.
fn format_iso_utc(timestamp: i64) -> String {
    let days = timestamp.div_euclid(86_400);
    let secs = timestamp.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        secs / 3_600,
        (secs % 3_600) / 60,
        secs % 60
    )
}

fn now_timestamp() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Frontend shapes (metadata only — no URLs, no keys)
// ---------------------------------------------------------------------------

/// Effective stream id for a server: its API id, or its index when
/// the API omits one (the id `resolve_stream` is called back with).
fn server_stream_id(server: &DurbarServer, index: usize) -> String {
    if server.id.is_empty() {
        index.to_string()
    } else {
        server.id.clone()
    }
}

fn server_title(server: &DurbarServer, index: usize) -> String {
    if server.name.is_empty() {
        format!("Server {}", index + 1)
    } else {
        server.name.clone()
    }
}

/// Match status bucket: finished wins over live (a match the API
/// flags both ways is over), then live, else upcoming.
fn match_status(m: &DurbarMatch) -> &'static str {
    if m.is_finished {
        "ended"
    } else if m.is_live {
        "live"
    } else {
        "upcoming"
    }
}

fn match_to_event(m: &DurbarMatch) -> Event {
    let start_timestamp = parse_dhaka_start_time(&m.start_time_raw).unwrap_or(0);
    // When the API gives no team names, the match title is the only
    // label the card can show; keep it rather than two blank teams.
    let (team1_name, team2_name) = if m.team1_name.is_empty() && m.team2_name.is_empty() {
        (m.title.clone(), String::new())
    } else {
        (m.team1_name.clone(), m.team2_name.clone())
    };
    Event {
        id: format!("{ID_PREFIX}{}", m.id),
        status: match_status(m).to_string(),
        start_time_utc: if start_timestamp != 0 {
            format_iso_utc(start_timestamp)
        } else {
            String::new()
        },
        start_timestamp,
        tournament: TournamentRef {
            id: String::new(),
            name: m.league.clone(),
            logo: String::new(),
        },
        sport: SportRef {
            id: String::new(),
            name: m.sport.clone(),
        },
        team1: TeamRef {
            id: String::new(),
            name: team1_name,
            logo: m.team1_logo.clone(),
        },
        team2: TeamRef {
            id: String::new(),
            name: team2_name,
            logo: m.team2_logo.clone(),
        },
        match_type: MatchTypeRef {
            id: String::new(),
            name: String::new(),
        },
        streams: m
            .servers
            .iter()
            .enumerate()
            .map(|(i, s)| EventStreamRef {
                id: server_stream_id(s, i),
                title: server_title(s, i),
                stream_type: s.stream_type(),
                position: i as i64,
                has_token: s.has_url(),
                token_source: "durbar".to_string(),
            })
            .collect(),
    }
}

/// `get_live_events` result for Durbar, same shape as Vertex:
/// matches bucketed live/upcoming/ended in API order.
fn live_events_result(matches: &[DurbarMatch], stale: bool, saved_at: u64) -> LiveEventsResult {
    let mut result = LiveEventsResult {
        status: true,
        // Fresh: now. Stale last-good: when the copy was saved, so
        // the existing server-time display shows its real age.
        server_time_utc: if stale && saved_at > 0 {
            format_iso_utc(saved_at as i64)
        } else {
            format_iso_utc(now_timestamp())
        },
        mirror_server_time_utc: String::new(),
        stale,
        live: Vec::new(),
        upcoming: Vec::new(),
        ended: Vec::new(),
    };
    for m in matches {
        let event = match_to_event(m);
        match match_status(m) {
            "live" => result.live.push(event),
            "ended" => result.ended.push(event),
            _ => result.upcoming.push(event),
        }
    }
    result
}

/// `get_channels` result for Durbar, same envelope as Vertex:
/// `{status, server_time_utc, data: {categories, playlists}}`,
/// channels grouped by category in first-appearance order, API
/// order preserved inside each category. Stream entries carry
/// metadata only; `resolve_channel` indexes into `streams` in the
/// same order as the server list here.
fn channels_result(channels: &[DurbarChannel], stale: bool, saved_at: u64) -> Value {
    let mut category_order: Vec<String> = Vec::new();
    let mut grouped: HashMap<String, Vec<Value>> = HashMap::new();
    for ch in channels {
        let category = if ch.category.is_empty() {
            "Other".to_string()
        } else {
            ch.category.clone()
        };
        if !grouped.contains_key(&category) {
            category_order.push(category.clone());
            grouped.insert(category.clone(), Vec::new());
        }
        let streams: Vec<Value> = ch
            .servers
            .iter()
            .enumerate()
            .map(|(i, s)| {
                serde_json::json!({
                    "title": server_title(s, i),
                    "stream_type": s.stream_type(),
                    "has_token": s.has_url(),
                    "token_source": "durbar",
                })
            })
            .collect();
        grouped.get_mut(&category).unwrap().push(serde_json::json!({
            "id": format!("{ID_PREFIX}{}", ch.id),
            "name": ch.name,
            "logo": ch.logo,
            "category": category,
            "streams": streams,
        }));
    }
    let categories: Vec<Value> = category_order
        .into_iter()
        .map(|name| {
            let channels = grouped.remove(&name).unwrap_or_default();
            serde_json::json!({"name": name, "channels": channels})
        })
        .collect();
    serde_json::json!({
        "status": true,
        "server_time_utc": if stale && saved_at > 0 {
            format_iso_utc(saved_at as i64)
        } else {
            String::new()
        },
        "stale": stale,
        "data": {"categories": categories, "playlists": []},
    })
}

// ---------------------------------------------------------------------------
// Fetch + memory cache (max 60 s) + encrypted last-good fallback
// ---------------------------------------------------------------------------

/// One cached payload list: when it entered memory, the list,
/// when the underlying payload was fetched/saved (unix), and
/// whether it is the stale last-good copy (refetch failed/emptied).
struct CacheEntry<T> {
    at: Instant,
    value: Arc<T>,
    saved_at: u64,
    stale: bool,
}

#[derive(Default)]
struct Cache {
    matches: Option<CacheEntry<Vec<DurbarMatch>>>,
    /// Channels from `/api/channels` (the authoritative list).
    channels: Option<CacheEntry<Vec<DurbarChannel>>>,
    /// Channels carried inside the `/api/matches` payload, kept
    /// separately as a resolve fallback.
    matches_channels: Option<CacheEntry<Vec<DurbarChannel>>>,
    /// Built frontend list for the cached matches payload, keyed
    /// by payload identity (a `Weak`, so the payload itself still
    /// drops with its 60 s cache entry) + stale/saved-at. Rebuilding
    /// the event list on every poll of the same payload was pure
    /// repeat work.
    live_frontend: Option<(Weak<Vec<DurbarMatch>>, bool, u64, Arc<LiveEventsResult>)>,
    /// Same for the channels frontend shape.
    channels_frontend: Option<(Weak<Vec<DurbarChannel>>, bool, u64, Arc<Value>)>,
}

/// Encrypted last-good slots (see `last_good.rs`).
const MATCHES_LAST_GOOD: &str = crate::last_good::DURBAR_MATCHES_SLOT;
const CHANNELS_LAST_GOOD: &str = crate::last_good::DURBAR_CHANNELS_SLOT;

/// Drop the in-memory payload caches (backup import landed new
/// last-good data behind them).
pub(crate) fn clear_cache() {
    *cache().lock().unwrap() = Cache::default();
}
/// How long a stale last-good entry is served from memory before
/// the network is retried (a dead API must not add its full
/// timeout to every list open, but recovery should be quick).
const STALE_RETRY: Duration = Duration::from_secs(15);

fn cache() -> &'static Mutex<Cache> {
    static CACHE: OnceLock<Mutex<Cache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(Cache::default()))
}

/// Serializes fetches per endpoint so a list load and a resolve
/// racing on a cold cache share one request instead of stampeding
/// the API, while matches and channels still load in parallel.
fn matches_fetch_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn channels_fetch_lock() -> &'static tokio::sync::Mutex<()> {
    static LOCK: OnceLock<tokio::sync::Mutex<()>> = OnceLock::new();
    LOCK.get_or_init(|| tokio::sync::Mutex::new(()))
}

fn fresh<T>(entry: &Option<CacheEntry<T>>) -> Option<(Arc<T>, bool, u64)> {
    match entry {
        Some(e) if e.at.elapsed() < if e.stale { STALE_RETRY } else { CACHE_TTL } => {
            Some((Arc::clone(&e.value), e.stale, e.saved_at))
        }
        _ => None,
    }
}

/// GET one API endpoint and parse its JSON body. Errors name the
/// host and the failed step only — reqwest's own error text embeds
/// the request URL, so it is classified, never forwarded.
async fn fetch_json(client: &reqwest::Client, url: &str, what: &str) -> Result<Value, String> {
    let mut resp = client
        .get(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .timeout(FETCH_TIMEOUT)
        .send()
        .await
        .map_err(|e| {
            let step = if e.is_timeout() {
                "timed out"
            } else if e.is_connect() {
                "could not connect"
            } else {
                "request failed"
            };
            format!("Durbar Sportz {what} request {step} ({API_HOST})")
        })?;
    if !resp.status().is_success() {
        return Err(format!(
            "Durbar Sportz {what} request failed ({API_HOST}): HTTP {}",
            resp.status().as_u16()
        ));
    }
    // Reserve from Content-Length (capped) so a multi-MB payload
    // does not grow the buffer through repeated reallocations.
    let reserve = resp
        .content_length()
        .map(|len| (len as usize).min(MAX_BODY_BYTES + 1))
        .unwrap_or(0);
    let mut body: Vec<u8> = Vec::with_capacity(reserve);
    loop {
        match resp.chunk().await {
            Ok(Some(chunk)) => {
                if body.len() + chunk.len() > MAX_BODY_BYTES {
                    return Err(format!(
                        "Durbar Sportz {what} response ({API_HOST}) was too large"
                    ));
                }
                body.extend_from_slice(&chunk);
            }
            Ok(None) => break,
            Err(e) => {
                let step = if e.is_timeout() {
                    "timed out"
                } else {
                    "failed"
                };
                return Err(format!(
                    "Durbar Sportz {what} response read {step} ({API_HOST})"
                ));
            }
        }
    }
    serde_json::from_slice(&body)
        .map_err(|_| format!("Durbar Sportz {what} response ({API_HOST}) was not valid JSON"))
}

/// Matches, from the 60 s memory cache unless `force`. A matches
/// fetch also refreshes the fallback channel list the payload
/// carries. Returns (matches, stale, saved_at): a failed or
/// emptied refetch serves the encrypted last-good payload marked
/// stale instead of erroring, when one exists.
async fn load_matches(
    client: &reqwest::Client,
    cache_dir: &Path,
    force: bool,
) -> Result<(Arc<Vec<DurbarMatch>>, bool, u64), String> {
    if !force {
        if let Some(hit) = fresh(&cache().lock().unwrap().matches) {
            return Ok(hit);
        }
    }
    let _guard = matches_fetch_lock().lock().await;
    if !force {
        if let Some(hit) = fresh(&cache().lock().unwrap().matches) {
            return Ok(hit);
        }
    }
    let fetched = fetch_json(client, MATCHES_URL, "matches")
        .await
        .and_then(|payload| parse_matches_payload(&payload).map(|parsed| (payload, parsed)));
    match fetched {
        Ok((payload, (matches, channels))) if !matches.is_empty() || !channels.is_empty() => {
            // Never-delete union over the last-good store, then
            // parse the merged payload the list/resolve will read.
            let merged =
                crate::last_good::apply_durbar_payload(cache_dir, MATCHES_LAST_GOOD, &payload);
            let (matches, channels) = parse_matches_payload(&merged).unwrap_or((matches, channels));
            let saved_at = crate::last_good::now_secs();
            let matches = Arc::new(matches);
            let mut cache = cache().lock().unwrap();
            cache.matches = Some(CacheEntry {
                at: Instant::now(),
                value: Arc::clone(&matches),
                saved_at,
                stale: false,
            });
            cache.matches_channels = Some(CacheEntry {
                at: Instant::now(),
                value: Arc::new(channels),
                saved_at,
                stale: false,
            });
            Ok((matches, false, saved_at))
        }
        Ok((_, (matches, channels))) => {
            // Decoded but emptied upstream: last-good wins when it
            // has content; otherwise the empty truth is served
            // (and not persisted over anything).
            if let Some(stale) = stale_matches(cache_dir) {
                eprintln!("[vertex] Durbar matches came back empty, serving last-good");
                return Ok(stale);
            }
            let saved_at = crate::last_good::now_secs();
            let matches = Arc::new(matches);
            let mut cache = cache().lock().unwrap();
            cache.matches = Some(CacheEntry {
                at: Instant::now(),
                value: Arc::clone(&matches),
                saved_at,
                stale: false,
            });
            cache.matches_channels = Some(CacheEntry {
                at: Instant::now(),
                value: Arc::new(channels),
                saved_at,
                stale: false,
            });
            Ok((matches, false, saved_at))
        }
        Err(e) => match stale_matches(cache_dir) {
            Some(stale) => {
                eprintln!("[vertex] Durbar matches fetch failed, serving last-good: {e}");
                Ok(stale)
            }
            None => Err(e),
        },
    }
}

/// The last-good matches payload from disk, parsed and installed
/// in the memory cache as a stale entry. `None` when nothing
/// usable is saved.
fn stale_matches(cache_dir: &Path) -> Option<(Arc<Vec<DurbarMatch>>, bool, u64)> {
    let payload = crate::last_good::load_durbar_payload(cache_dir, MATCHES_LAST_GOOD)?;
    let saved_at = crate::last_good::get_json(cache_dir, MATCHES_LAST_GOOD)
        .map(|(_, at)| at)
        .unwrap_or(0);
    let (matches, channels) = parse_matches_payload(&payload).ok()?;
    if matches.is_empty() && channels.is_empty() {
        return None;
    }
    let matches = Arc::new(matches);
    let mut cache = cache().lock().unwrap();
    cache.matches = Some(CacheEntry {
        at: Instant::now(),
        value: Arc::clone(&matches),
        saved_at,
        stale: true,
    });
    cache.matches_channels = Some(CacheEntry {
        at: Instant::now(),
        value: Arc::new(channels),
        saved_at,
        stale: true,
    });
    Some((matches, true, saved_at))
}

/// Channels from `/api/channels`, from the 60 s memory cache unless
/// `force`. Same last-good contract as [`load_matches`].
async fn load_channels(
    client: &reqwest::Client,
    cache_dir: &Path,
    force: bool,
) -> Result<(Arc<Vec<DurbarChannel>>, bool, u64), String> {
    if !force {
        if let Some(hit) = fresh(&cache().lock().unwrap().channels) {
            return Ok(hit);
        }
    }
    let _guard = channels_fetch_lock().lock().await;
    if !force {
        if let Some(hit) = fresh(&cache().lock().unwrap().channels) {
            return Ok(hit);
        }
    }
    let fetched = fetch_json(client, CHANNELS_URL, "channels")
        .await
        .and_then(|payload| parse_channels_payload(&payload).map(|parsed| (payload, parsed)));
    match fetched {
        Ok((payload, channels)) if !channels.is_empty() => {
            // Never-delete union over the last-good store.
            let merged =
                crate::last_good::apply_durbar_payload(cache_dir, CHANNELS_LAST_GOOD, &payload);
            let channels = parse_channels_payload(&merged).unwrap_or(channels);
            let saved_at = crate::last_good::now_secs();
            let channels = Arc::new(channels);
            cache().lock().unwrap().channels = Some(CacheEntry {
                at: Instant::now(),
                value: Arc::clone(&channels),
                saved_at,
                stale: false,
            });
            Ok((channels, false, saved_at))
        }
        Ok((_, channels)) => {
            if let Some(stale) = stale_channels(cache_dir) {
                eprintln!("[vertex] Durbar channels came back empty, serving last-good");
                return Ok(stale);
            }
            let saved_at = crate::last_good::now_secs();
            let channels = Arc::new(channels);
            cache().lock().unwrap().channels = Some(CacheEntry {
                at: Instant::now(),
                value: Arc::clone(&channels),
                saved_at,
                stale: false,
            });
            Ok((channels, false, saved_at))
        }
        Err(e) => match stale_channels(cache_dir) {
            Some(stale) => {
                eprintln!("[vertex] Durbar channels fetch failed, serving last-good: {e}");
                Ok(stale)
            }
            None => Err(e),
        },
    }
}

/// The last-good channels payload from disk, as a stale entry.
fn stale_channels(cache_dir: &Path) -> Option<(Arc<Vec<DurbarChannel>>, bool, u64)> {
    let payload = crate::last_good::load_durbar_payload(cache_dir, CHANNELS_LAST_GOOD)?;
    let saved_at = crate::last_good::get_json(cache_dir, CHANNELS_LAST_GOOD)
        .map(|(_, at)| at)
        .unwrap_or(0);
    let channels = parse_channels_payload(&payload).ok()?;
    if channels.is_empty() {
        return None;
    }
    let channels = Arc::new(channels);
    cache().lock().unwrap().channels = Some(CacheEntry {
        at: Instant::now(),
        value: Arc::clone(&channels),
        saved_at,
        stale: true,
    });
    Some((channels, true, saved_at))
}

/// The matches payload's channel list, if one is cached and fresh
/// (no fetch — a fallback, never a reason to hit the network).
fn cached_matches_channels() -> Option<Arc<Vec<DurbarChannel>>> {
    fresh(&cache().lock().unwrap().matches_channels).map(|(value, _, _)| value)
}

// ---------------------------------------------------------------------------
// Command-facing operations (called from feeds.rs / resolve.rs / net.rs)
// ---------------------------------------------------------------------------

/// `get_live_events(source: "durbar")`.
pub(crate) async fn live_events(
    client: &reqwest::Client,
    cache_dir: &Path,
    force: bool,
) -> Result<LiveEventsResult, String> {
    let (matches, stale, saved_at) = load_matches(client, cache_dir, force).await?;
    // Reuse the built frontend list while the payload is the same
    // Arc; only the fresh server-time stamp is refreshed on the
    // returned copy, exactly as a rebuild would stamp it.
    let cached = {
        let cache = cache().lock().unwrap();
        match &cache.live_frontend {
            Some((weak, c_stale, c_saved_at, result))
                if *c_stale == stale
                    && *c_saved_at == saved_at
                    && Weak::ptr_eq(weak, &Arc::downgrade(&matches)) =>
            {
                Some(Arc::clone(result))
            }
            _ => None,
        }
    };
    let result = match cached {
        Some(result) => result,
        None => {
            let result = Arc::new(live_events_result(&matches, stale, saved_at));
            cache().lock().unwrap().live_frontend = Some((
                Arc::downgrade(&matches),
                stale,
                saved_at,
                Arc::clone(&result),
            ));
            result
        }
    };
    let mut result = (*result).clone();
    if !stale {
        result.server_time_utc = format_iso_utc(now_timestamp());
    }
    Ok(result)
}

/// `get_channels(source: "durbar")`; `force` bypasses the 60 s
/// cache when the frontend asks for a fresh list.
pub(crate) async fn channels(
    client: &reqwest::Client,
    cache_dir: &Path,
    force: bool,
) -> Result<Value, String> {
    let (channels, stale, saved_at) = load_channels(client, cache_dir, force).await?;
    // Same built-list reuse as `live_events` (the channels shape's
    // server time is empty when fresh and the saved-at stamp when
    // stale, so the cached copy needs no patching).
    let cached = {
        let cache = cache().lock().unwrap();
        match &cache.channels_frontend {
            Some((weak, c_stale, c_saved_at, result))
                if *c_stale == stale
                    && *c_saved_at == saved_at
                    && Weak::ptr_eq(weak, &Arc::downgrade(&channels)) =>
            {
                Some(Arc::clone(result))
            }
            _ => None,
        }
    };
    let result = match cached {
        Some(result) => result,
        None => {
            let result = Arc::new(channels_result(&channels, stale, saved_at));
            cache().lock().unwrap().channels_frontend = Some((
                Arc::downgrade(&channels),
                stale,
                saved_at,
                Arc::clone(&result),
            ));
            result
        }
    };
    Ok((*result).clone())
}

/// `refresh_feeds(source: "durbar")`: refetch both endpoints,
/// bypassing the cache. Mirrors the Vertex refresh contract — a
/// partial success still reports `ok` with the failures listed;
/// a refetch that fell back to the last-good copy is reported in
/// the additive `stale` list rather than as an error; only a
/// total failure with nothing saved is an error.
pub(crate) async fn refresh(client: &reqwest::Client, cache_dir: &Path) -> Result<Value, String> {
    clear_resolve_misses();
    let (matches, channels) = tokio::join!(
        load_matches(client, cache_dir, true),
        load_channels(client, cache_dir, true)
    );
    let mut errors: Vec<String> = Vec::new();
    let mut stale: Vec<&str> = Vec::new();
    let mut refreshed_any = false;
    match matches {
        Ok((_, true, _)) => stale.push("matches"),
        Ok(_) => refreshed_any = true,
        Err(e) => errors.push(format!("matches: {e}")),
    }
    match channels {
        Ok((_, true, _)) => stale.push("channels"),
        Ok(_) => refreshed_any = true,
        Err(e) => errors.push(format!("channels: {e}")),
    }
    if !refreshed_any && stale.is_empty() {
        return Err(format!("refresh_feeds failed: {}", errors.join("; ")));
    }
    Ok(serde_json::json!({
        "ok": true,
        "refreshed": if refreshed_any { vec!["durbar"] } else { Vec::new() },
        "stale": stale,
        "errors": errors,
    }))
}

/// A server found for resolve, with the title the resolve result
/// should carry (server name for events, channel name for channels).
pub(crate) struct FoundServer {
    pub server: DurbarServer,
    pub title: String,
}

fn strip_id_prefix(id: &str) -> &str {
    id.strip_prefix(ID_PREFIX).unwrap_or(id)
}

fn lookup_event_server(
    matches: &[DurbarMatch],
    event_id: &str,
    stream_id: &str,
) -> Option<FoundServer> {
    let wanted_event = strip_id_prefix(event_id);
    let wanted_stream = strip_id_prefix(stream_id);
    let m = matches.iter().find(|m| m.id == wanted_event)?;
    let (index, server) = m
        .servers
        .iter()
        .enumerate()
        .find(|(i, s)| server_stream_id(s, *i) == wanted_stream)?;
    Some(FoundServer {
        server: server.clone(),
        title: server_title(server, index),
    })
}

fn lookup_channel_server(
    channels: &[DurbarChannel],
    channel_id: &str,
    stream_index: u32,
) -> Option<FoundServer> {
    let wanted = strip_id_prefix(channel_id);
    let ch = channels.iter().find(|c| c.id == wanted)?;
    let server = ch.servers.get(stream_index as usize)?;
    let title = if ch.name.is_empty() {
        server_title(server, stream_index as usize)
    } else {
        ch.name.clone()
    };
    Some(FoundServer {
        server: server.clone(),
        title,
    })
}

/// How long a resolve miss (already checked against a
/// force-refetched payload) is remembered, so retry taps fail fast
/// instead of refetching the API every time. Short enough that a
/// newly added server appears on its own; `refresh` clears it.
const RESOLVE_MISS_TTL: Duration = Duration::from_secs(15);

fn resolve_misses() -> &'static Mutex<HashMap<String, Instant>> {
    static MISSES: OnceLock<Mutex<HashMap<String, Instant>>> = OnceLock::new();
    MISSES.get_or_init(|| Mutex::new(HashMap::new()))
}

fn resolve_miss_fresh(key: &str) -> bool {
    let mut misses = resolve_misses().lock().unwrap();
    match misses.get(key) {
        Some(at) if at.elapsed() < RESOLVE_MISS_TTL => true,
        Some(_) => {
            misses.remove(key);
            false
        }
        None => false,
    }
}

fn record_resolve_miss(key: String) {
    let mut misses = resolve_misses().lock().unwrap();
    if misses.len() > 256 {
        misses.retain(|_, at| at.elapsed() < RESOLVE_MISS_TTL);
    }
    misses.insert(key, Instant::now());
}

fn clear_resolve_misses() {
    resolve_misses().lock().unwrap().clear();
}

/// Resolve lookup for an event stream. A miss against a cached
/// payload refetches once — the list the user tapped may predate a
/// server change inside the 60 s cache window. A miss against the
/// fresh payload is negative-cached briefly (see
/// [`RESOLVE_MISS_TTL`]).
pub(crate) async fn find_event_server(
    client: &reqwest::Client,
    cache_dir: &Path,
    event_id: &str,
    stream_id: &str,
) -> Result<FoundServer, String> {
    let miss_key = format!("event:{event_id}:{stream_id}");
    if resolve_miss_fresh(&miss_key) {
        return Err(format!(
            "no Durbar Sportz server for event {event_id} stream {stream_id}"
        ));
    }
    let (matches, _, _) = load_matches(client, cache_dir, false).await?;
    if let Some(found) = lookup_event_server(&matches, event_id, stream_id) {
        return Ok(found);
    }
    let (matches, _, _) = load_matches(client, cache_dir, true).await?;
    match lookup_event_server(&matches, event_id, stream_id) {
        Some(found) => Ok(found),
        None => {
            record_resolve_miss(miss_key);
            Err(format!(
                "no Durbar Sportz server for event {event_id} stream {stream_id}"
            ))
        }
    }
}

/// Resolve lookup for a channel stream (by index, as listed).
/// Falls back to the matches payload's channel list when the
/// channels endpoint does not carry the channel.
pub(crate) async fn find_channel_server(
    client: &reqwest::Client,
    cache_dir: &Path,
    channel_id: &str,
    stream_index: u32,
) -> Result<FoundServer, String> {
    let miss_key = format!("channel:{channel_id}:{stream_index}");
    if resolve_miss_fresh(&miss_key) {
        return Err(format!(
            "no Durbar Sportz server for channel {channel_id} stream {stream_index}"
        ));
    }
    let (channels, _, _) = load_channels(client, cache_dir, false).await?;
    if let Some(found) = lookup_channel_server(&channels, channel_id, stream_index) {
        return Ok(found);
    }
    if let Some(fallback) = cached_matches_channels() {
        if let Some(found) = lookup_channel_server(&fallback, channel_id, stream_index) {
            return Ok(found);
        }
    }
    let (channels, _, _) = load_channels(client, cache_dir, true).await?;
    if let Some(found) = lookup_channel_server(&channels, channel_id, stream_index) {
        return Ok(found);
    }
    // Last resort: a fresh matches payload (its channel list may
    // carry a channel the channels endpoint dropped, or vice versa).
    if let Ok(matches) = load_matches(client, cache_dir, false).await {
        drop(matches);
        if let Some(fallback) = cached_matches_channels() {
            if let Some(found) = lookup_channel_server(&fallback, channel_id, stream_index) {
                return Ok(found);
            }
        }
    }
    record_resolve_miss(miss_key);
    Err(format!(
        "no Durbar Sportz server for channel {channel_id} stream {stream_index}"
    ))
}

/// Per-channel server lists for the latency prober: `Some(server)`
/// per playable stream, `None` for a server listed without a URL
/// (feed-known offline, no probe). Channels absent from both
/// payloads are absent from the map. Servers stay in Rust memory.
pub(crate) async fn channel_servers_for_latency(
    client: &reqwest::Client,
    cache_dir: &Path,
    channel_ids: &[String],
) -> Result<HashMap<String, Vec<Option<DurbarServer>>>, String> {
    let (channels, _, _) = load_channels(client, cache_dir, false).await?;
    let fallback = cached_matches_channels();
    let mut out: HashMap<String, Vec<Option<DurbarServer>>> = HashMap::new();
    for id in channel_ids {
        let wanted = strip_id_prefix(id);
        let found = channels.iter().find(|c| c.id == wanted).or_else(|| {
            fallback
                .as_ref()
                .and_then(|list| list.iter().find(|c| c.id == wanted))
        });
        if let Some(ch) = found {
            out.insert(
                id.clone(),
                ch.servers
                    .iter()
                    .map(|s| if s.has_url() { Some(s.clone()) } else { None })
                    .collect(),
            );
        }
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Small pure helpers
// ---------------------------------------------------------------------------

fn is_hex32(s: &str) -> bool {
    s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn is_valid_header_value(value: &str) -> bool {
    reqwest::header::HeaderValue::from_str(value).is_ok()
}

/// `scheme://host[:port]` for an http(s) referer, else `None`.
fn origin_of(referer: &str) -> Option<String> {
    let parsed = url::Url::parse(referer).ok()?;
    if !matches!(parsed.scheme(), "http" | "https") || parsed.host_str().is_none() {
        return None;
    }
    Some(parsed.origin().ascii_serialization())
}

/// Lowercase file extension of a URL's last path segment, ignoring
/// query/fragment and any `|drm...` player-directive suffix.
fn url_extension(url: &str) -> Option<String> {
    let head = url
        .split(['?', '#', '|'])
        .next()
        .unwrap_or("")
        .trim_end_matches('/');
    let segment = head.rsplit('/').next()?;
    let (_, ext) = segment.rsplit_once('.')?;
    if ext.is_empty() || ext.len() > 8 || !ext.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    Some(ext.to_ascii_lowercase())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixture with fake stream URLs / keys (`example.invalid`):
    /// nothing here is a real stream, and the tests assert none of
    /// it reaches the frontend shapes.
    const FAKE_URL: &str = "https://example.invalid/live/secret-token.m3u8";
    const FAKE_KID: &str = "0123456789abcdef0123456789abcdef";
    const FAKE_KEY: &str = "fedcba9876543210fedcba9876543210";

    fn matches_fixture() -> Value {
        serde_json::json!({
            "success": true,
            "matches": [
                {
                    "id": 101, "slug": "a-vs-b", "title": "A vs B",
                    "sport": "Football", "league": "Test League",
                    "team1": {"name": "Alpha", "logo": "https://example.invalid/a.png"},
                    "team2": {"name": "Beta", "logo": ""},
                    "isLive": true, "isFinished": false,
                    "startTime": "09/12/2026 11:45:00 PM",
                    "servers": [
                        {"id": "s1", "name": "Server One", "url": FAKE_URL,
                         "type": "hls", "drmType": "none", "kid": "", "key": "",
                         "userAgent": "TestAgent/1.0",
                         "referer": "https://example.invalid/watch"},
                        {"name": "Server Two",
                         "url": "https://example.invalid/dash/manifest.mpd",
                         "type": "mpd", "drmType": "clearkey",
                         "kid": FAKE_KID, "key": FAKE_KEY,
                         "userAgent": "", "referer": ""}
                    ]
                },
                {
                    "id": 102, "title": "C vs D", "sport": "Cricket",
                    "league": "Other League",
                    "team1": {"name": "Gamma", "logo": ""},
                    "team2": {"name": "Delta", "logo": ""},
                    "isLive": false, "isFinished": false,
                    "startTime": "10/12/2026 12:00:00 AM",
                    "servers": [
                        {"id": "s9", "name": "Direct One",
                         "url": "https://example.invalid/movie.mp4?tok=1",
                         "type": "direct", "drmType": "none"}
                    ]
                },
                {
                    "id": 103, "title": "E vs F", "sport": "Football",
                    "league": "Test League",
                    "team1": {"name": "Epsilon", "logo": ""},
                    "team2": {"name": "Zeta", "logo": ""},
                    "isLive": true, "isFinished": true,
                    "startTime": "08/12/2026 1:05:09 PM",
                    "servers": []
                }
            ],
            "channels": [
                {"id": 7, "name": "Chan Seven", "category": "Sports",
                 "logo": "", "isLive": true,
                 "servers": [{"id": "c1", "name": "Main", "url": FAKE_URL,
                              "type": "hls", "drmType": "none"}]}
            ]
        })
    }

    fn channels_fixture() -> Value {
        serde_json::json!({
            "success": true,
            "channels": [
                {"id": 7, "name": "Chan Seven", "category": "Sports",
                 "logo": "https://example.invalid/7.png", "isLive": true,
                 "servers": [
                     {"id": "c1", "name": "Main", "url": FAKE_URL,
                      "type": "hls", "drmType": "none"},
                     {"id": "c2", "name": "Backup", "url": "",
                      "type": "mpd", "drmType": "clearkey",
                      "kid": FAKE_KID, "key": FAKE_KEY}
                 ]},
                {"id": 8, "name": "Chan Eight", "category": "News",
                 "logo": "", "isLive": true,
                 "servers": [{"id": "c3", "name": "Main",
                              "url": "https://example.invalid/8.ts",
                              "type": "direct", "drmType": "none"}]},
                {"id": 9, "name": "Chan Nine", "category": "Sports",
                 "logo": "", "isLive": false, "servers": []}
            ]
        })
    }

    #[test]
    fn source_selection_defaults_and_rejects_unknown() {
        assert_eq!(source_is_durbar(None), Ok(false));
        assert_eq!(source_is_durbar(Some("")), Ok(false));
        assert_eq!(source_is_durbar(Some("vertex")), Ok(false));
        assert_eq!(source_is_durbar(Some(" Durbar ")), Ok(true));
        assert!(source_is_durbar(Some("other")).is_err());
    }

    #[test]
    fn dhaka_start_time_parses_to_utc() {
        // 09/12/2026 11:45 PM in Dhaka (UTC+6) is 17:45 UTC.
        let ts = parse_dhaka_start_time("09/12/2026 11:45:00 PM").unwrap();
        assert_eq!(ts, 1_796_838_300);
        assert_eq!(format_iso_utc(ts), "2026-12-09T17:45:00Z");
        // Midnight edge: 12:00 AM Dhaka is 18:00 UTC the day before.
        let ts = parse_dhaka_start_time("10/12/2026 12:00:00 AM").unwrap();
        assert_eq!(format_iso_utc(ts), "2026-12-09T18:00:00Z");
        // Noon edge: 12:00 PM Dhaka is 06:00 UTC.
        let ts = parse_dhaka_start_time("10/12/2026 12:00:00 PM").unwrap();
        assert_eq!(format_iso_utc(ts), "2026-12-10T06:00:00Z");
        // Leap day and invalid dates/times.
        assert!(parse_dhaka_start_time("29/02/2028 1:00:00 AM").is_some());
        assert!(parse_dhaka_start_time("29/02/2026 1:00:00 AM").is_none());
        assert!(parse_dhaka_start_time("31/04/2026 1:00:00 AM").is_none());
        assert!(parse_dhaka_start_time("09/12/2026 13:00:00 PM").is_none());
        assert!(parse_dhaka_start_time("2026-12-09 23:45:00").is_none());
        assert!(parse_dhaka_start_time("").is_none());
    }

    #[test]
    fn matches_parse_into_live_events_shape() {
        let (matches, channels) = parse_matches_payload(&matches_fixture()).unwrap();
        assert_eq!(matches.len(), 3);
        assert_eq!(channels.len(), 1);
        let result = live_events_result(&matches, false, 0);
        assert!(result.status);
        assert_eq!(result.live.len(), 1);
        assert_eq!(result.upcoming.len(), 1);
        // isFinished wins over isLive.
        assert_eq!(result.ended.len(), 1);

        let live = &result.live[0];
        assert_eq!(live.id, "durbar:101");
        assert_eq!(live.status, "live");
        assert_eq!(live.start_timestamp, 1_796_838_300);
        assert_eq!(live.start_time_utc, "2026-12-09T17:45:00Z");
        assert_eq!(live.tournament.name, "Test League");
        assert_eq!(live.sport.name, "Football");
        assert_eq!(live.team1.name, "Alpha");
        assert_eq!(live.team2.name, "Beta");
        assert_eq!(live.streams.len(), 2);
        assert_eq!(live.streams[0].id, "s1");
        assert_eq!(live.streams[0].title, "Server One");
        assert_eq!(live.streams[0].stream_type, "hls");
        assert!(live.streams[0].has_token);
        assert_eq!(live.streams[0].token_source, "durbar");
        // Missing server id falls back to the index; mpd -> dash.
        assert_eq!(live.streams[1].id, "1");
        assert_eq!(live.streams[1].stream_type, "dash");

        let upcoming = &result.upcoming[0];
        assert_eq!(upcoming.status, "upcoming");
        assert_eq!(upcoming.streams[0].stream_type, "direct");

        // No URL or key material anywhere in the frontend shape.
        let serialized = serde_json::to_string(&result).unwrap();
        assert!(!serialized.contains("example.invalid/live"));
        assert!(!serialized.contains("secret-token"));
        assert!(!serialized.contains(FAKE_KID));
        assert!(!serialized.contains(FAKE_KEY));
    }

    #[test]
    fn channels_group_by_category_in_api_order() {
        let channels = parse_channels_payload(&channels_fixture()).unwrap();
        let result = channels_result(&channels, false, 0);
        assert_eq!(result["status"], serde_json::json!(true));
        assert_eq!(result["server_time_utc"], serde_json::json!(""));
        assert_eq!(result["data"]["playlists"], serde_json::json!([]));
        let categories = result["data"]["categories"].as_array().unwrap();
        // First-appearance order: Sports, then News.
        assert_eq!(categories.len(), 2);
        assert_eq!(categories[0]["name"], "Sports");
        assert_eq!(categories[1]["name"], "News");
        let sports = categories[0]["channels"].as_array().unwrap();
        assert_eq!(sports.len(), 2);
        assert_eq!(sports[0]["id"], "durbar:7");
        assert_eq!(sports[0]["category"], "Sports");
        assert_eq!(sports[1]["id"], "durbar:9");
        let streams = sports[0]["streams"].as_array().unwrap();
        assert_eq!(streams[0]["title"], "Main");
        assert_eq!(streams[0]["stream_type"], "hls");
        assert_eq!(streams[0]["has_token"], serde_json::json!(true));
        assert_eq!(streams[0]["token_source"], "durbar");
        // A server listed without a URL reports no token; mpd -> dash.
        assert_eq!(streams[1]["stream_type"], "dash");
        assert_eq!(streams[1]["has_token"], serde_json::json!(false));

        let serialized = result.to_string();
        assert!(!serialized.contains("secret-token"));
        assert!(!serialized.contains(FAKE_KID));
        assert!(!serialized.contains(FAKE_KEY));
    }

    #[test]
    fn payload_failures_are_clear_errors() {
        let failed = serde_json::json!({"success": false, "matches": []});
        assert!(parse_matches_payload(&failed).is_err());
        let no_list = serde_json::json!({"success": true});
        assert!(parse_matches_payload(&no_list).is_err());
        assert!(parse_channels_payload(&no_list).is_err());
    }

    #[test]
    fn server_headers_drm_and_hints() {
        let (matches, _) = parse_matches_payload(&matches_fixture()).unwrap();
        let first = &matches[0].servers[0];
        let headers = first.headers();
        assert_eq!(
            headers.get("Referer").map(|s| s.as_str()),
            Some("https://example.invalid/watch")
        );
        assert_eq!(
            headers.get("Origin").map(|s| s.as_str()),
            Some("https://example.invalid")
        );
        assert_eq!(
            headers.get("User-Agent").map(|s| s.as_str()),
            Some("TestAgent/1.0")
        );
        assert!(first.clearkey_pair().is_none());

        let dash = &matches[0].servers[1];
        assert_eq!(
            dash.clearkey_pair(),
            Some((FAKE_KID.to_string(), FAKE_KEY.to_string()))
        );
        assert_eq!(dash.resolve_hint(), "dash");

        // Direct + .mp4 refines the sniff hint; the frontend type
        // stays "direct".
        let direct = &matches[1].servers[0];
        assert_eq!(direct.stream_type(), "direct");
        assert_eq!(direct.resolve_hint(), "mp4");

        // Invalid kid/key hex yields no pair.
        let mut bad = dash.clone();
        bad.kid = "not-hex".to_string();
        assert!(bad.clearkey_pair().is_none());
        // drmType none never yields a pair, even with hex present.
        let mut none = dash.clone();
        none.drm_type = "none".to_string();
        assert!(none.clearkey_pair().is_none());
        // A missing drmType with a valid pair present still yields
        // the pair (some MPD entries omit the field).
        let mut missing = dash.clone();
        missing.drm_type = String::new();
        assert_eq!(
            missing.clearkey_pair(),
            Some((FAKE_KID.to_string(), FAKE_KEY.to_string()))
        );
    }

    #[test]
    fn non_http_urls_report_no_token_and_duplicate_ids_dedupe() {
        // Direct-type servers can carry a non-URL placeholder:
        // unplayable, so has_token is false (every type), while a
        // real http(s) URL on the same match still reports true.
        let payload = serde_json::json!({
            "success": true,
            "matches": [
                {"id": 1, "title": "A vs B", "sport": "Football",
                 "league": "L", "isLive": true, "isFinished": false,
                 "startTime": "09/12/2026 11:45:00 PM",
                 "servers": [
                     {"id": "d1", "name": "Direct Placeholder",
                      "url": "not-a-url", "type": "direct", "drmType": "none"},
                     {"id": "h1", "name": "HLS",
                      "url": FAKE_URL, "type": "hls", "drmType": "none"}
                 ]},
                {"id": 1, "title": "Duplicate", "sport": "Football",
                 "league": "L", "isLive": true, "isFinished": false,
                 "startTime": "09/12/2026 11:45:00 PM", "servers": []}
            ],
            "channels": []
        });
        let (matches, _) = parse_matches_payload(&payload).unwrap();
        assert_eq!(matches.len(), 1);
        assert!(!matches[0].servers[0].has_url());
        assert!(matches[0].servers[1].has_url());
        let result = live_events_result(&matches, false, 0);
        assert!(!result.live[0].streams[0].has_token);
        assert!(result.live[0].streams[1].has_token);

        let channels_payload = serde_json::json!({
            "success": true,
            "channels": [
                {"id": 5, "name": "One", "category": "Sports",
                 "servers": [{"id": "a", "name": "S", "url": "placeholder",
                              "type": "direct", "drmType": "none"}]},
                {"id": 5, "name": "Duplicate", "category": "Sports",
                 "servers": []}
            ]
        });
        let channels = parse_channels_payload(&channels_payload).unwrap();
        assert_eq!(channels.len(), 1);
        let result = channels_result(&channels, false, 0);
        assert_eq!(
            result["data"]["categories"][0]["channels"][0]["streams"][0]["has_token"],
            serde_json::json!(false)
        );
    }

    #[test]
    fn last_good_payload_serves_stale_and_stays_encrypted() {
        let dir = std::env::temp_dir().join("vertex-durbar-test-last-good");
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        assert!(crate::last_good::put_json(
            &dir,
            MATCHES_LAST_GOOD,
            &matches_fixture()
        ));
        assert!(crate::last_good::put_json(
            &dir,
            CHANNELS_LAST_GOOD,
            &channels_fixture()
        ));
        // Nothing readable on disk: no URL, no key material.
        for name in [MATCHES_LAST_GOOD, CHANNELS_LAST_GOOD] {
            let raw = std::fs::read(dir.join(name)).unwrap();
            assert!(!raw.windows(7).any(|w| w == b"example"));
            assert!(!raw.windows(7).any(|w| w == b"secret-"));
        }
        let (matches, stale, saved_at) = stale_matches(&dir).unwrap();
        assert!(stale);
        assert!(saved_at > 0);
        assert_eq!(matches.len(), 3);
        // Resolve lookup works against the stale copy.
        assert!(lookup_event_server(&matches, "durbar:101", "s1").is_some());
        let result = live_events_result(&matches, stale, saved_at);
        assert!(result.stale);
        assert_eq!(result.server_time_utc, format_iso_utc(saved_at as i64));
        let (channels, stale, saved_at) = stale_channels(&dir).unwrap();
        assert!(stale);
        assert_eq!(channels.len(), 3);
        let result = channels_result(&channels, stale, saved_at);
        assert_eq!(result["stale"], serde_json::json!(true));
        assert_eq!(
            result["server_time_utc"],
            serde_json::json!(format_iso_utc(saved_at as i64))
        );
        // An emptied payload is not a usable last-good copy.
        assert!(crate::last_good::put_json(
            &dir,
            CHANNELS_LAST_GOOD,
            &serde_json::json!({"success": true, "channels": []})
        ));
        assert!(stale_channels(&dir).is_none());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lookups_match_prefixed_ids_and_index_fallback() {
        let (matches, _) = parse_matches_payload(&matches_fixture()).unwrap();
        let found = lookup_event_server(&matches, "durbar:101", "s1").unwrap();
        assert_eq!(found.title, "Server One");
        // Index-fallback stream id for the id-less second server.
        let found = lookup_event_server(&matches, "durbar:101", "1").unwrap();
        assert_eq!(found.title, "Server Two");
        assert!(lookup_event_server(&matches, "durbar:999", "s1").is_none());
        assert!(lookup_event_server(&matches, "durbar:101", "nope").is_none());

        let channels = parse_channels_payload(&channels_fixture()).unwrap();
        let found = lookup_channel_server(&channels, "durbar:7", 0).unwrap();
        assert_eq!(found.title, "Chan Seven");
        assert!(lookup_channel_server(&channels, "durbar:7", 5).is_none());
        assert!(lookup_channel_server(&channels, "durbar:404", 0).is_none());
    }
}
