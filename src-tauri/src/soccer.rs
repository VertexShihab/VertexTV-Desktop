//! Soccer Streams (streamking.cx category page -> native list +
//! dedicated in-app player window).
//!
//! The category page is server-rendered: one
//! `<article class="game-card">` per match carrying `data-start` /
//! `data-live-until` (UTC), an `h3.match-card__title`, a Live or
//! Upcoming badge, and a "Watch Stream" link to the embed page on
//! the embed host. This module fetches that page fresh (short
//! in-memory TTL cache only — embed links are never written to
//! disk), parses the cards, and hands the frontend match name,
//! kickoff / live-until epochs, status and the embed reference.
//!
//! Playback tries the app's own player first (`resolve_soccer_stream`
//! below: embed page -> validated manifest -> loopback proxy) and
//! falls back to the embed page loaded top-level in a dedicated
//! Tauri webview window (`open_soccer_player`). It cannot be
//! framed: the embed host answers `X-Frame-Options: SAMEORIGIN`
//! (verified 2026-12-06), so an iframe in the main window is
//! refused by the webview. Top-level navigation is not subject
//! to frame-blocking. Embed references are accepted only over
//! HTTPS from the expected embed host, so a changed or injected
//! page cannot point the player window at an arbitrary site —
//! it fails visibly instead.
//!
//! Errors never include a URL: a status code or a plain reason is
//! all the frontend (and any log) ever sees.

use serde::Serialize;
use std::collections::HashSet;
use tauri::{Emitter, Manager, State};

/// Category page fetched for the match list (structure verified
/// live 2026-12-06: ~128 cards, featured + more + a few ended).
const SOCCER_PAGE_URL: &str = "https://streamking.cx/categories/soccer/";
/// The only host whose embed pages the player window will open.
const EMBED_HOST: &str = "beststreameast.xyz";
/// In-memory cache lifetime. The frontend auto-refreshes every
/// 5 minutes while the page is open; a 4-minute TTL keeps that
/// refresh a real refetch while tab-hopping stays instant.
pub const SOCCER_CACHE_TTL_SECS: u64 = 240;
/// Per-request cap, well under the shared client's 30 s.
const FETCH_TIMEOUT_SECS: u64 = 20;
/// Sanity cap on the page body (the real page is ~0.9 MB).
const MAX_PAGE_BYTES: usize = 8 * 1024 * 1024;

#[derive(Debug, Clone, Serialize)]
pub struct SoccerMatch {
    /// Embed-page numeric id when present, else the slug; stable
    /// across refreshes so reminders / dedupe can key on it.
    pub id: String,
    pub name: String,
    /// Kickoff, unix seconds (page times are UTC).
    pub kickoff_utc: i64,
    /// When the source stops calling the match live, unix seconds;
    /// 0 when the card does not carry it.
    pub live_until_utc: i64,
    /// "live" | "upcoming" | "ended", computed at fetch time; the
    /// frontend recomputes from the epochs so a list left open
    /// still flips Upcoming -> Live on time.
    pub status: String,
    /// Embed page reference for the dedicated player window.
    pub embed_url: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct SoccerResult {
    pub matches: Vec<SoccerMatch>,
    /// Unix seconds when the page was fetched (cache hits keep the
    /// original fetch time, so the UI can say how fresh it is).
    pub fetched_at: u64,
}

/// Days since 1970-01-01 for a civil date (Howard Hinnant's
/// algorithm) — no chrono dependency for one timestamp format.
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Parse "YYYY-MM-DD HH:MM:SS" (UTC, the card attribute format;
/// a trailing " UTC" is tolerated) into unix seconds.
fn parse_utc(value: &str) -> Option<i64> {
    let v = value.trim().trim_end_matches("UTC").trim();
    let (date, time) = v.split_once([' ', 'T'])?;
    let mut dp = date.split('-');
    let (y, mo, d) = (
        dp.next()?.parse::<i64>().ok()?,
        dp.next()?.parse::<i64>().ok()?,
        dp.next()?.parse::<i64>().ok()?,
    );
    let mut tp = time.split(':');
    let (h, mi, s) = (
        tp.next()?.parse::<i64>().ok()?,
        tp.next()?.parse::<i64>().ok()?,
        tp.next().unwrap_or("0").parse::<i64>().ok()?,
    );
    if !(1..=12).contains(&mo) || !(1..=31).contains(&d) || h > 23 || mi > 59 || s > 60 {
        return None;
    }
    Some(days_from_civil(y, mo, d) * 86_400 + h * 3600 + mi * 60 + s)
}

/// Value of `name="..."` / `name='...'` inside one tag's text.
fn attr(tag: &str, name: &str) -> Option<String> {
    for quote in ['"', '\''] {
        let needle = format!("{name}={quote}");
        if let Some(at) = tag.find(&needle) {
            let rest = &tag[at + needle.len()..];
            if let Some(end) = rest.find(quote) {
                return Some(rest[..end].to_string());
            }
        }
    }
    None
}

/// Decode the small entity set match names can carry, strip any
/// inner tags, and collapse whitespace.
fn clean_text(raw: &str) -> String {
    let mut no_tags = String::with_capacity(raw.len());
    let mut in_tag = false;
    for c in raw.chars() {
        match c {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => no_tags.push(c),
            _ => {}
        }
    }
    let decoded = no_tags
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&apos;", "'")
        .replace("&nbsp;", " ");
    decoded.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Validate an embed reference: HTTPS on the expected embed host
/// (or a subdomain of it). Returns the match id (numeric path
/// segment when present, else the slug) on success.
fn embed_id(url: &str) -> Option<String> {
    let parsed = url::Url::parse(url).ok()?;
    if parsed.scheme() != "https" {
        return None;
    }
    let host = parsed.host_str()?;
    if host != EMBED_HOST && !host.ends_with(&format!(".{EMBED_HOST}")) {
        return None;
    }
    let segments: Vec<&str> = parsed
        .path_segments()
        .map(|s| s.filter(|p| !p.is_empty()).collect())
        .unwrap_or_default();
    // /match/<slug>/<id>/ — prefer the numeric id, fall back to
    // the slug, then to any last segment.
    if let Some(id) = segments
        .iter()
        .rev()
        .find(|s| s.chars().all(|c| c.is_ascii_digit()))
    {
        return Some((*id).to_string());
    }
    segments.last().map(|s| (*s).to_string())
}

/// Parse the category page into matches. Pure and fixture-tested:
/// cards missing a title, kickoff or valid embed reference are
/// skipped, duplicates (featured repeats) collapse by id, and the
/// result is Live first, then kickoff ascending.
pub fn parse_soccer_page(html: &str, now_utc: i64) -> Vec<SoccerMatch> {
    let mut out: Vec<SoccerMatch> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for chunk in html.split("<article").skip(1) {
        let Some(end) = chunk.find("</article>") else {
            continue;
        };
        let card = &chunk[..end];
        // Only match cards; the page carries other articles too.
        let Some(open_end) = card.find('>') else {
            continue;
        };
        let open_tag = &card[..open_end];
        let class = attr(open_tag, "class").unwrap_or_default();
        if !class.split_whitespace().any(|c| c == "game-card") {
            continue;
        }
        let Some(kickoff) = attr(open_tag, "data-start").and_then(|v| parse_utc(&v)) else {
            continue;
        };
        let live_until = attr(open_tag, "data-live-until")
            .and_then(|v| parse_utc(&v))
            .unwrap_or(0);
        let Some(title_at) = card.find("match-card__title") else {
            continue;
        };
        let Some(title_open) = card[title_at..].find('>') else {
            continue;
        };
        let title_rest = &card[title_at + title_open + 1..];
        let Some(title_close) = title_rest.find("</h3>") else {
            continue;
        };
        let name = clean_text(&title_rest[..title_close]);
        if name.is_empty() {
            continue;
        }
        // The Watch Stream anchor: class stream-button, href is
        // the embed reference. Scan anchors so attribute order on
        // the tag does not matter.
        let mut embed: Option<(String, String)> = None;
        let mut rest = card;
        while let Some(at) = rest.find("<a ") {
            let tag_rest = &rest[at..];
            let Some(tag_end) = tag_rest.find('>') else {
                break;
            };
            let tag = &tag_rest[..tag_end];
            let a_class = attr(tag, "class").unwrap_or_default();
            if a_class.split_whitespace().any(|c| c == "stream-button") {
                if let Some(href) = attr(tag, "href") {
                    if let Some(id) = embed_id(&href) {
                        embed = Some((id, href));
                        break;
                    }
                }
            }
            rest = &tag_rest[tag_end..];
        }
        let Some((id, embed_url)) = embed else {
            continue;
        };
        if !seen.insert(id.clone()) {
            continue;
        }
        let ended = class.split_whitespace().any(|c| c == "game-card--ended")
            || (live_until > 0 && now_utc >= live_until);
        let live = !ended
            && (card.contains("badge-live")
                || (now_utc >= kickoff && (live_until == 0 || now_utc < live_until)));
        let status = if ended {
            "ended"
        } else if live {
            "live"
        } else {
            "upcoming"
        };
        out.push(SoccerMatch {
            id,
            name,
            kickoff_utc: kickoff,
            live_until_utc: live_until,
            status: status.to_string(),
            embed_url,
        });
    }
    out.sort_by(|a, b| {
        let rank = |m: &SoccerMatch| match m.status.as_str() {
            "live" => 0,
            "upcoming" => 1,
            _ => 2,
        };
        rank(a)
            .cmp(&rank(b))
            .then(a.kickoff_utc.cmp(&b.kickoff_utc))
            .then(a.name.cmp(&b.name))
    });
    out
}

async fn fetch_soccer_page(client: &reqwest::Client) -> Result<String, String> {
    let resp = client
        .get(SOCCER_PAGE_URL)
        .header(reqwest::header::ACCEPT, "text/html,application/xhtml+xml")
        .timeout(std::time::Duration::from_secs(FETCH_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|e| {
            if e.is_timeout() {
                "the soccer streams source timed out".to_string()
            } else if e.is_connect() {
                "could not connect to the soccer streams source".to_string()
            } else {
                "could not reach the soccer streams source".to_string()
            }
        })?;
    if !resp.status().is_success() {
        return Err(format!(
            "the soccer streams source answered HTTP {}",
            resp.status().as_u16()
        ));
    }
    let body = resp
        .text()
        .await
        .map_err(|_| "could not read the soccer streams page".to_string())?;
    if body.len() > MAX_PAGE_BYTES {
        return Err("the soccer streams page was unexpectedly large".to_string());
    }
    Ok(body)
}

/// Soccer Streams list. Fresh fetch with a short in-memory TTL
/// cache (never disk); `force` bypasses the cache (manual refresh
/// and the 5-minute auto-refresh). A page that parses to zero
/// matches is an error, not an empty list — the source changed
/// shape and the UI should say so instead of showing nothing.
#[tauri::command]
pub async fn get_soccer_streams(
    state: State<'_, crate::AppState>,
    force: bool,
) -> Result<SoccerResult, String> {
    let now = crate::feeds::now_secs();
    if !force {
        let cache = state.soccer_cache.lock().unwrap();
        if let Some((fetched_at, result)) = cache.as_ref() {
            if now.saturating_sub(*fetched_at) < SOCCER_CACHE_TTL_SECS {
                return Ok(result.clone());
            }
        }
    }
    let html = fetch_soccer_page(&state.api.client()).await?;
    let matches = parse_soccer_page(&html, now as i64);
    if matches.is_empty() {
        return Err("no soccer matches could be read from the source page".to_string());
    }
    let result = SoccerResult {
        matches,
        fetched_at: now,
    };
    *state.soccer_cache.lock().unwrap() = Some((now, result.clone()));
    Ok(result)
}

/// Label of the single dedicated Soccer player window. Clicking
/// another match reuses it (navigate + retitle); closing it stops
/// playback and the main window list stays usable throughout.
pub const SOCCER_PLAYER_LABEL: &str = "soccer-player";
/// Same desktop Chrome UA as the main window (tauri.conf.json), so
/// the embed host sees the same client it would in a browser tab.
const SOCCER_PLAYER_UA: &str = "Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/131.0.0.0 Safari/537.36";

/// Window title from the match name: control characters and
/// newlines collapsed, length capped, never empty.
fn soccer_player_title(name: &str) -> String {
    let cleaned: String = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let collapsed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let capped: String = collapsed.chars().take(120).collect();
    if capped.is_empty() {
        "Soccer player".to_string()
    } else {
        capped
    }
}

/// Top-level navigation policy for the player window.
///
/// The initial page is pinned to the embed host (see
/// `open_soccer_player`), but the player chain behind it — nested
/// player frames, CDN redirects, a Cloudflare check — runs on
/// hosts we cannot enumerate: from this VM the embed host answers
/// 403 (datacenter IP), so its real redirect/player hosts are
/// unobservable here, and a strict host allowlist guessed blind
/// could break playback on the user's PC. The safer-for-playback
/// choice, made deliberately: allow any HTTPS top-level
/// navigation (plus `about:blank`), deny every other scheme
/// (http downgrade, data:, javascript:, file:, custom app
/// schemes). Popups/new windows are denied outright, so an ad
/// cannot spawn windows; the worst a hostile page can do is
/// navigate this one dedicated window, which the user closes —
/// the main window is never navigable from here (no Tauri IPC
/// capability is granted to this window either: capabilities
/// list only `main`).
fn soccer_navigation_allowed(url: &url::Url) -> bool {
    url.scheme() == "https" || url.as_str() == "about:blank"
}

/// Validate the embed reference the frontend hands back for the
/// player window: the same HTTPS + embed-host pinning as the
/// list parser, plus no embedded credentials and no non-standard
/// port. Returns the parsed URL; errors never echo it.
fn validated_embed_url(embed_url: &str) -> Result<url::Url, String> {
    if embed_id(embed_url).is_none() {
        return Err("this match has no playable embed right now".to_string());
    }
    let parsed = url::Url::parse(embed_url)
        .map_err(|_| "this match has no playable embed right now".to_string())?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || matches!(parsed.port(), Some(p) if p != 443)
    {
        return Err("this match has no playable embed right now".to_string());
    }
    Ok(parsed)
}

/// Open (or reuse) the dedicated Soccer player window on the
/// match's embed page, loaded top-level so the embed host's
/// `X-Frame-Options: SAMEORIGIN` does not apply. Native
/// decorations give close/minimize/maximize; the player's own
/// HTML5 fullscreen works inside the window. Closing the window
/// stops playback and emits `soccer-player:closed` so the list
/// can clear its now-playing state.
#[tauri::command]
pub fn open_soccer_player(
    app: tauri::AppHandle,
    embed_url: String,
    title: String,
) -> Result<(), String> {
    let url = validated_embed_url(&embed_url)?;
    let title = soccer_player_title(&title);
    if let Some(window) = app.get_webview_window(SOCCER_PLAYER_LABEL) {
        window
            .navigate(url)
            .map_err(|_| "could not load the match in the soccer player window".to_string())?;
        let _ = window.set_title(&title);
        if window.is_minimized().unwrap_or(false) {
            let _ = window.unminimize();
        }
        let _ = window.show();
        let _ = window.set_focus();
        return Ok(());
    }
    let window = tauri::WebviewWindowBuilder::new(
        &app,
        SOCCER_PLAYER_LABEL,
        tauri::WebviewUrl::External(url),
    )
    .title(title)
    .inner_size(1280.0, 720.0)
    .min_inner_size(640.0, 360.0)
    .resizable(true)
    .maximizable(true)
    .minimizable(true)
    .decorations(true)
    .center()
    .focused(true)
    .user_agent(SOCCER_PLAYER_UA)
    .background_color(tauri::window::Color(0, 0, 0, 255))
    // Ads in the embed cannot open popup/new windows at all.
    .on_new_window(|_url, _features| tauri::webview::NewWindowResponse::Deny)
    .on_navigation(soccer_navigation_allowed)
    .build()
    .map_err(|_| "could not open the soccer player window".to_string())?;
    let app_for_close = app.clone();
    window.on_window_event(move |event| {
        if matches!(event, tauri::WindowEvent::Destroyed) {
            let _ = app_for_close.emit("soccer-player:closed", ());
        }
    });
    Ok(())
}

/// Close the Soccer player window (stops playback). A no-op when
/// it is already closed.
#[tauri::command]
pub fn close_soccer_player(app: tauri::AppHandle) -> Result<(), String> {
    if let Some(window) = app.get_webview_window(SOCCER_PLAYER_LABEL) {
        window
            .close()
            .map_err(|_| "could not close the soccer player window".to_string())?;
    }
    Ok(())
}

/// Bring the Soccer player window to the front without reloading
/// it. Returns false when no player window is open.
#[tauri::command]
pub fn focus_soccer_player(app: tauri::AppHandle) -> bool {
    match app.get_webview_window(SOCCER_PLAYER_LABEL) {
        Some(window) => {
            if window.is_minimized().unwrap_or(false) {
                let _ = window.unminimize();
            }
            let _ = window.show();
            let _ = window.set_focus();
            true
        }
        None => false,
    }
}

// ---------------------------------------------------------------------------
// Direct playback in the app's own player (try-first path).
//
// PROVEN from the VM (2026-12-06): the embed host answers HTTP 403
// (25-byte plain body, X-Frame-Options: SAMEORIGIN) to this
// datacenter IP for every UA/referer variation tried, so the real
// embed page structure is UNOBSERVABLE here. The extractor below is
// therefore defensive, built on common embed patterns only:
//   * a plain https m3u8/mpd URL in the page (Clappr/JWPlayer
//     `source:`/`file:`/`src=` shapes, JSON-escaped or not),
//   * the same inside a base64 blob (atob("...") wrappers),
//   * one nested player iframe level, fetched with the embed page
//     as Referer, then the same extraction again.
// Every candidate is validated (HTTPS, public host, no embedded
// credentials) and the manifest itself is fetched and sniffed
// (#EXTM3U / <MPD) with the headers playback will use, so a dead
// or gated candidate fails here and the frontend falls back to
// the dedicated player window instead of opening a broken player.
// The stream URL never leaves Rust: it is registered as a loopback
// proxy session (hls.rs) with Referer/Origin/UA headers, exactly
// like Krira/IPTV resolves. Nothing is stored; every play (and
// every player re-resolve) fetches the embed page fresh.
// ---------------------------------------------------------------------------

/// Max stream candidates tried per page before giving up.
const MAX_STREAM_CANDIDATES: usize = 8;
/// Nested player iframe levels followed (embed -> player page).
const MAX_EMBED_DEPTH: usize = 2;

/// A host the resolver will fetch a stream/page from: present,
/// not localhost, not a private/loopback/link-local IP literal.
/// (DNS rebinding is out of scope: the embed host is pinned and
/// the page it serves is the trust root, same as the window path.)
fn public_host(url: &url::Url) -> bool {
    match url.host() {
        Some(url::Host::Domain(d)) => {
            let d = d.to_ascii_lowercase();
            d != "localhost" && !d.ends_with(".localhost") && !d.ends_with(".local")
        }
        Some(url::Host::Ipv4(ip)) => {
            !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_unspecified())
        }
        Some(url::Host::Ipv6(ip)) => !(ip.is_loopback() || ip.is_unspecified()),
        None => false,
    }
}

/// Validate a candidate stream URL: HTTPS, public host, no
/// embedded credentials, path ending .m3u8 or .mpd (query allowed,
/// tokenized manifests carry one). Returns the kind on success.
fn stream_kind_of(url: &str) -> Option<crate::hls::StreamKind> {
    let parsed = url::Url::parse(url).ok()?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || !public_host(&parsed)
    {
        return None;
    }
    let path = parsed.path().to_ascii_lowercase();
    if path.ends_with(".m3u8") {
        Some(crate::hls::StreamKind::Hls)
    } else if path.ends_with(".mpd") {
        Some(crate::hls::StreamKind::Dash)
    } else {
        None
    }
}

/// Undo the escaping embed pages apply to URLs in JS/JSON/HTML.
fn unescape_embed_text(html: &str) -> String {
    html.replace("\\/", "/")
        .replace("\\u0026", "&")
        .replace("\\u003d", "=")
        .replace("&amp;", "&")
        .replace("&#38;", "&")
}

/// Trim characters that terminate a URL in markup/JS but are not
/// part of it (quotes are handled by the scanner; these trail).
fn trim_url_tail(u: &str) -> &str {
    u.trim_end_matches([')', ']', '}', ';', ','])
}

/// Scan text for https URLs whose path ends .m3u8/.mpd, in page
/// order, deduped and validated. Pure; fixture-tested.
pub fn extract_stream_candidates(html: &str) -> Vec<String> {
    let text = unescape_embed_text(html);
    let mut out: Vec<String> = Vec::new();
    let mut rest = text.as_str();
    while let Some(at) = rest.find("https://") {
        let tail = &rest[at..];
        let end = tail
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '<' | '>' | '`' | '\\'))
            .unwrap_or(tail.len());
        let candidate = trim_url_tail(&tail[..end]);
        if stream_kind_of(candidate).is_some() && !out.iter().any(|u| u == candidate) {
            out.push(candidate.to_string());
            if out.len() >= MAX_STREAM_CANDIDATES {
                break;
            }
        }
        rest = &tail[8..];
    }
    // Base64-wrapped sources: atob("...") / plain long blobs that
    // decode to text carrying a stream URL.
    if out.len() < MAX_STREAM_CANDIDATES {
        for blob in base64_blobs(&text) {
            use base64::Engine as _;
            let Ok(bytes) = base64::engine::general_purpose::STANDARD.decode(blob.as_bytes())
            else {
                continue;
            };
            let Ok(decoded) = String::from_utf8(bytes) else {
                continue;
            };
            if !decoded.contains("https://") {
                continue;
            }
            for candidate in extract_stream_candidates(&decoded) {
                if !out.contains(&candidate) {
                    out.push(candidate);
                    if out.len() >= MAX_STREAM_CANDIDATES {
                        return out;
                    }
                }
            }
        }
    }
    out
}

/// Long base64-looking runs (potential wrapped sources). Short
/// runs are noise (ids, hashes in class names) and skipped.
fn base64_blobs(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for c in text.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=') {
            cur.push(c);
        } else {
            if cur.len() >= 40 {
                out.push(std::mem::take(&mut cur));
            } else {
                cur.clear();
            }
        }
    }
    if cur.len() >= 40 {
        out.push(cur);
    }
    out.into_iter().take(64).collect()
}

/// Nested player iframe sources (absolute, HTTPS, public host),
/// resolved against the page URL. Pure; fixture-tested.
pub fn extract_iframe_sources(html: &str, page_url: &str) -> Vec<String> {
    let base = match url::Url::parse(page_url) {
        Ok(b) => b,
        Err(_) => return Vec::new(),
    };
    let mut out: Vec<String> = Vec::new();
    let mut rest = html;
    while let Some(at) = rest.find("<iframe") {
        let tag_rest = &rest[at..];
        let Some(tag_end) = tag_rest.find('>') else {
            break;
        };
        let tag = &tag_rest[..tag_end];
        if let Some(src) = attr(tag, "src").or_else(|| attr(tag, "data-src")) {
            let src = unescape_embed_text(&src);
            if let Ok(joined) = base.join(&src) {
                if joined.scheme() == "https"
                    && public_host(&joined)
                    && joined.username().is_empty()
                    && joined.password().is_none()
                {
                    let s = joined.to_string();
                    if !out.contains(&s) {
                        out.push(s);
                    }
                }
            }
        }
        rest = &tag_rest[tag_end..];
        if out.len() >= 4 {
            break;
        }
    }
    out
}

/// Headers playback must send for a stream found on `page_url`:
/// the page as Referer, its origin, and the browser UA. The
/// loopback proxy applies these to the manifest and every
/// sub-resource (segments/keys inherit them, see hls.rs).
fn stream_headers(page_url: &str) -> std::collections::HashMap<String, String> {
    let mut headers = std::collections::HashMap::new();
    headers.insert("Referer".to_string(), page_url.to_string());
    if let Ok(u) = url::Url::parse(page_url) {
        headers.insert("Origin".to_string(), u.origin().ascii_serialization());
    }
    headers.insert(
        "User-Agent".to_string(),
        crate::feeds::CHROME_UA.to_string(),
    );
    headers
}

async fn fetch_embed_page(
    client: &reqwest::Client,
    page_url: &str,
    referer: &str,
) -> Result<String, String> {
    let resp = client
        .get(page_url)
        .header(reqwest::header::USER_AGENT, crate::feeds::CHROME_UA)
        .header(reqwest::header::REFERER, referer)
        .header(
            reqwest::header::ACCEPT,
            "text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8",
        )
        .timeout(std::time::Duration::from_secs(FETCH_TIMEOUT_SECS))
        .send()
        .await
        .map_err(|_| "the match embed could not be reached".to_string())?;
    if !resp.status().is_success() {
        return Err(format!(
            "the match embed answered HTTP {}",
            resp.status().as_u16()
        ));
    }
    let body = resp
        .text()
        .await
        .map_err(|_| "the match embed could not be read".to_string())?;
    if body.len() > MAX_PAGE_BYTES {
        return Err("the match embed was unexpectedly large".to_string());
    }
    Ok(body)
}

/// Fetch a candidate manifest with the playback headers and sniff
/// it. True only on HTTP success + the expected manifest shape.
async fn manifest_ok(
    client: &reqwest::Client,
    stream_url: &str,
    headers: &std::collections::HashMap<String, String>,
    kind: &crate::hls::StreamKind,
) -> bool {
    let mut req = client
        .get(stream_url)
        .timeout(std::time::Duration::from_secs(FETCH_TIMEOUT_SECS));
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let Ok(resp) = req.send().await else {
        return false;
    };
    if !resp.status().is_success() {
        return false;
    }
    let Ok(body) = resp.text().await else {
        return false;
    };
    let head = body.trim_start_matches('\u{feff}').trim_start();
    match kind {
        crate::hls::StreamKind::Hls => head.starts_with("#EXTM3U"),
        crate::hls::StreamKind::Dash => head.contains("<MPD"),
        _ => false,
    }
}

/// Resolve one embed page (recursing into nested player iframes)
/// to a validated (stream_url, headers, kind). Errors are plain
/// reasons with no URL in them.
async fn resolve_embed_page(
    client: &reqwest::Client,
    page_url: &str,
    referer: &str,
    depth: usize,
) -> Result<
    (
        String,
        std::collections::HashMap<String, String>,
        crate::hls::StreamKind,
    ),
    String,
> {
    let html = fetch_embed_page(client, page_url, referer).await?;
    let headers = stream_headers(page_url);
    for candidate in extract_stream_candidates(&html) {
        let Some(kind) = stream_kind_of(&candidate) else {
            continue;
        };
        if manifest_ok(client, &candidate, &headers, &kind).await {
            return Ok((candidate, headers, kind));
        }
    }
    if depth < MAX_EMBED_DEPTH {
        for frame in extract_iframe_sources(&html, page_url) {
            if let Ok(found) =
                Box::pin(resolve_embed_page(client, &frame, page_url, depth + 1)).await
            {
                return Ok(found);
            }
        }
    }
    Err("no direct stream could be read from the match embed".to_string())
}

/// Try direct playback: resolve the match embed to a stream and
/// register it with the loopback proxy for the app's own player.
/// Fresh on every call (the player re-resolves through here too);
/// on any failure the frontend falls back to the player window.
#[tauri::command]
pub async fn resolve_soccer_stream(
    state: State<'_, crate::AppState>,
    embed_url: String,
    title: String,
) -> Result<crate::resolve::ResolveResult, String> {
    let url = validated_embed_url(&embed_url)?;
    let client = state.proxy.client();
    let (stream_url, headers, kind) =
        resolve_embed_page(&client, url.as_str(), SOCCER_PAGE_URL, 0).await?;
    let (proxy_url, _token) =
        crate::hls::register_session(&state.proxy, stream_url, headers, kind.clone(), None);
    Ok(crate::resolve::ResolveResult {
        proxy_url,
        title: soccer_player_title(&title),
        stream_type: "soccer".to_string(),
        kind: kind.as_str().to_string(),
        drm: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    // Fixture shaped like the live page (verified 2026-12-06):
    // featured live card, upcoming card, ended card, a duplicate,
    // an entity in a name, and cards that must be skipped.
    const FIXTURE: &str = r#"
<section class="featured-section"><div class="match-list">
<article class="game-card game-card--featured"
         data-start="2026-12-06 11:30:00"
         data-live-until="2026-12-06 14:00:00">
    <img src="https://streamking.cx/img/soccer-logo.png" class="match-card__thumb">
    <div class="match-card__body">
        <h3 class="match-card__title">Torino vs Genoa</h3>
        <p class="match-card__date"><span class="match-time" data-utc="2026-12-06 11:30:00 UTC">2026-12-06 11:30:00 UTC</span></p>
        <div class="match-card__meta"><span class="match-card__cat">Soccer</span>
            <span class="badge-live"><span class="dot"></span>Live</span></div>
    </div>
    <a href="https://beststreameast.xyz/match/torino-vs-genoa/25084/"
       target="_blank" class="stream-button"><span>Watch Stream</span></a>
</article>
<article class="game-card" data-start="2026-12-06 20:00:00" data-live-until="2026-12-06 22:30:00">
    <div class="match-card__body">
        <h3 class="match-card__title">Brighton &amp; Hove vs West Ham</h3>
        <div class="match-card__meta"><span class="badge-time"><span class="countdown"
            data-match-date="2026-12-06 20:00:00" data-live-until="2026-12-06 22:30:00">Upcoming</span></span></div>
    </div>
    <a class="stream-button" href="https://beststreameast.xyz/match/brighton-vs-west-ham/25100/"><span>Watch Stream</span></a>
</article>
<article class="game-card game-card--ended" data-start="2026-12-06 05:00:00" data-live-until="2026-12-06 07:30:00">
    <div class="match-card__body"><h3 class="match-card__title">Early vs Birds</h3></div>
    <a href="https://beststreameast.xyz/match/early-vs-birds/25001/" class="stream-button"><span>Watch Stream</span></a>
</article>
<article class="game-card" data-start="2026-12-06 11:30:00" data-live-until="2026-12-06 14:00:00">
    <div class="match-card__body"><h3 class="match-card__title">Torino vs Genoa</h3></div>
    <a href="https://beststreameast.xyz/match/torino-vs-genoa/25084/" class="stream-button"><span>Watch Stream</span></a>
</article>
<article class="game-card" data-start="2026-12-06 21:00:00" data-live-until="2026-12-06 23:30:00">
    <div class="match-card__body"><h3 class="match-card__title">Wrong vs Host</h3></div>
    <a href="https://example.com/match/wrong-vs-host/1/" class="stream-button"><span>Watch Stream</span></a>
</article>
<article class="game-card" data-start="not-a-date">
    <div class="match-card__body"><h3 class="match-card__title">Broken vs Card</h3></div>
    <a href="https://beststreameast.xyz/match/broken-vs-card/25002/" class="stream-button"><span>Watch Stream</span></a>
</article>
<article class="blog-card"><h3 class="match-card__title">Not a match</h3></article>
</div></section>"#;

    // 2026-12-06 12:00:00 UTC.
    const NOW: i64 = 1_796_558_400;

    #[test]
    fn parse_utc_known_values() {
        assert_eq!(parse_utc("1970-01-01 00:00:00"), Some(0));
        assert_eq!(parse_utc("2026-12-06 12:00:00"), Some(NOW));
        assert_eq!(parse_utc("2026-12-06 11:30:00 UTC"), Some(NOW - 1800));
        assert_eq!(parse_utc("2024-02-29 23:59:59"), Some(1_709_251_199));
        assert_eq!(parse_utc("not-a-date"), None);
        assert_eq!(parse_utc("2026-13-06 12:00:00"), None);
    }

    #[test]
    fn parses_live_upcoming_ended_and_skips_bad_cards() {
        let matches = parse_soccer_page(FIXTURE, NOW);
        assert_eq!(matches.len(), 3, "duplicate + bad cards collapse/skip");
        // Live first, then upcoming, then ended.
        assert_eq!(matches[0].name, "Torino vs Genoa");
        assert_eq!(matches[0].status, "live");
        assert_eq!(matches[0].id, "25084");
        assert_eq!(matches[0].kickoff_utc, NOW - 1800);
        assert_eq!(matches[1].name, "Brighton & Hove vs West Ham");
        assert_eq!(matches[1].status, "upcoming");
        assert_eq!(matches[2].name, "Early vs Birds");
        assert_eq!(matches[2].status, "ended");
    }

    #[test]
    fn status_flips_with_the_clock() {
        // Before kickoff the Torino card is upcoming even though
        // the fixture badge says Live... the badge is the source's
        // word, so it stays live; after live-until it ends.
        let after = parse_soccer_page(FIXTURE, NOW + 3 * 3600);
        let torino = after.iter().find(|m| m.id == "25084").unwrap();
        assert_eq!(torino.status, "ended");
        let brighton = after.iter().find(|m| m.id == "25100").unwrap();
        assert_eq!(brighton.status, "upcoming");
        // Inside the window without relying on the badge.
        let during = parse_soccer_page(FIXTURE, NOW + 8 * 3600 + 1800);
        let brighton = during.iter().find(|m| m.id == "25100").unwrap();
        assert_eq!(brighton.status, "live");
    }

    #[test]
    fn embed_host_is_pinned() {
        assert_eq!(
            embed_id("https://beststreameast.xyz/match/a-vs-b/123/").as_deref(),
            Some("123")
        );
        assert_eq!(
            embed_id("https://www.beststreameast.xyz/match/a-vs-b/").as_deref(),
            Some("a-vs-b")
        );
        assert_eq!(
            embed_id("http://beststreameast.xyz/match/a-vs-b/123/"),
            None
        );
        assert_eq!(
            embed_id("https://beststreameast.xyz.evil.com/match/a/1/"),
            None
        );
        assert_eq!(embed_id("https://example.com/match/a/1/"), None);
        assert_eq!(embed_id("not a url"), None);
    }

    /// Live shape check against the real category page (ignored
    /// by default like the other live probes): the parser must
    /// still read a full list off the current markup. Counts
    /// only — no match names or embed references are printed.
    #[tokio::test]
    #[ignore]
    async fn live_page_parses_to_a_full_list() {
        let client = crate::feeds::ApiClient::new().client();
        let html = fetch_soccer_page(&client).await.expect("page fetches");
        let now = crate::feeds::now_secs() as i64;
        let matches = parse_soccer_page(&html, now);
        let live = matches.iter().filter(|m| m.status == "live").count();
        let upcoming = matches.iter().filter(|m| m.status == "upcoming").count();
        println!(
            "soccer live parse: {} total, {live} live, {upcoming} upcoming",
            matches.len()
        );
        assert!(matches.len() > 50, "expected a full match list");
        assert!(live + upcoming > 50, "expected live/upcoming matches");
        assert!(matches
            .iter()
            .all(|m| !m.name.is_empty() && m.kickoff_utc > 0));
    }

    #[test]
    fn empty_or_foreign_page_parses_to_nothing() {
        assert!(parse_soccer_page("<html><body>hi</body></html>", NOW).is_empty());
        assert!(parse_soccer_page("", NOW).is_empty());
    }

    #[test]
    fn player_title_is_sanitized() {
        assert_eq!(soccer_player_title("Torino vs Genoa"), "Torino vs Genoa");
        assert_eq!(soccer_player_title("  A\n vs\tB  "), "A vs B");
        assert_eq!(soccer_player_title(""), "Soccer player");
        assert_eq!(soccer_player_title("   "), "Soccer player");
        assert_eq!(soccer_player_title(&"x".repeat(200)).chars().count(), 120);
    }

    #[test]
    fn player_navigation_is_https_only() {
        let ok = |u: &str| soccer_navigation_allowed(&url::Url::parse(u).unwrap());
        assert!(ok("https://beststreameast.xyz/match/a-vs-b/123/"));
        // Player/CDN/Cloudflare redirect hosts are not enumerable
        // from the VM (embed 403s here), so any HTTPS host may be
        // navigated to top-level; popups stay denied.
        assert!(ok("https://player.example.net/embed/1"));
        assert!(ok("about:blank"));
        assert!(!ok("http://beststreameast.xyz/match/a-vs-b/123/"));
        assert!(!ok("data:text/html,hi"));
        assert!(!ok("javascript:alert(1)"));
        assert!(!ok("file:///etc/passwd"));
        assert!(!ok("tauri://localhost/index.html"));
    }

    #[test]
    fn player_embed_url_stays_pinned() {
        assert!(validated_embed_url("https://beststreameast.xyz/match/a-vs-b/123/").is_ok());
        assert!(validated_embed_url("https://www.beststreameast.xyz/match/a-vs-b/").is_ok());
        assert!(validated_embed_url("http://beststreameast.xyz/match/a-vs-b/123/").is_err());
        assert!(validated_embed_url("https://example.com/match/a/1/").is_err());
        assert!(validated_embed_url("https://beststreameast.xyz.evil.com/match/a/1/").is_err());
        assert!(
            validated_embed_url("https://user:pass@beststreameast.xyz/match/a-vs-b/123/").is_err()
        );
        assert!(validated_embed_url("https://beststreameast.xyz:8443/match/a-vs-b/123/").is_err());
        assert!(validated_embed_url("not a url").is_err());
    }

    #[test]
    fn extracts_plain_escaped_and_wrapped_stream_candidates() {
        // Clappr/JWPlayer shapes, JSON-escaped, entity-escaped.
        let html = r#"<script>var p=new Clappr.Player({source:"https://cdn.example.net/live/a.m3u8"});
        jwplayer().setup({file:"https:\/\/cdn2.example.net\/b.m3u8?tok=1&amp;x=2"});
        var decoy="https://cdn.example.net/poster.jpg";
        var http="http://cdn.example.net/c.m3u8";</script>"#;
        let got = extract_stream_candidates(html);
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got[0].ends_with("/a.m3u8"));
        assert!(got[1].contains("/b.m3u8?tok=1&x=2"));
        // Base64-wrapped source.
        let wrapped = r#"<script>eval(atob("dmFyIHM9Imh0dHBzOi8vY2RuLmV4YW1wbGUubmV0L2xpdmUvd3JhcHBlZC5tM3U4P3Rvaz1hYmMiOw=="))</script>"#.to_string();
        let got = extract_stream_candidates(&wrapped);
        assert_eq!(got.len(), 1);
        assert!(got[0].contains("wrapped.m3u8"));
        // DASH candidate + dedupe.
        let dash = "https://cdn.example.net/x.mpd https://cdn.example.net/x.mpd";
        assert_eq!(extract_stream_candidates(dash).len(), 1);
        assert!(extract_stream_candidates("<html>no stream</html>").is_empty());
    }

    #[test]
    fn stream_candidates_are_validated() {
        assert!(stream_kind_of("https://cdn.example.net/a.m3u8").is_some());
        assert!(stream_kind_of("https://cdn.example.net/a.mpd?tok=1").is_some());
        assert!(stream_kind_of("http://cdn.example.net/a.m3u8").is_none());
        assert!(stream_kind_of("https://127.0.0.1/a.m3u8").is_none());
        assert!(stream_kind_of("https://192.168.1.5/a.m3u8").is_none());
        assert!(stream_kind_of("https://localhost/a.m3u8").is_none());
        assert!(stream_kind_of("https://user:pass@cdn.example.net/a.m3u8").is_none());
        assert!(stream_kind_of("https://cdn.example.net/a.mp4").is_none());
    }

    #[test]
    fn iframe_sources_resolve_and_stay_public_https() {
        let html = r#"<iframe src="https://player.example.net/embed/1"></iframe>
        <iframe data-src="/embed/2"></iframe>
        <iframe src="http://player.example.net/embed/3"></iframe>
        <iframe src="https://127.0.0.1/embed/4"></iframe>"#;
        let got = extract_iframe_sources(html, "https://beststreameast.xyz/match/a-vs-b/1/");
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got[1].starts_with("https://beststreameast.xyz/embed/2"));
    }
}
