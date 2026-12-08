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
//! The Soccer Streams tab defaults to the native parsed match
//! list (the raw website stays behind a secondary Website toggle,
//! a top-level child webview via `soccer_site_show`). A match
//! click plays in the app's own player: first the direct resolver
//! (`resolve_soccer_stream`: embed page -> validated manifest ->
//! loopback proxy), then runtime capture (a hidden offscreen
//! helper webview loads the embed top-level and reports the
//! manifest the player itself requests — see the capture section
//! below). Only if both fail does it fall back to the embed page
//! top-level in a dedicated player window (`open_soccer_player`),
//! with a system-browser open (`open_soccer_in_browser`) last.
//! The player window reports host-only diagnostics
//! (`soccer-player:diag`) so a failed play shows exactly where it
//! stopped. It cannot be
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
/// Host of the category page the in-app site webview opens on.
const SITE_HOST: &str = "streamking.cx";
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

/// Browser arguments for the player window (Windows/WebView2;
/// ignored elsewhere). Autoplay without a user gesture: embed
/// players start muted-or-not on their own schedule and
/// WebView2's default policy can leave them paused on a black
/// frame even after the user clicked Watch in the main window
/// (that click is not a gesture inside this webview). The
/// `--disable-features` trio repeats wry's own defaults, which
/// setting custom arguments would otherwise drop. These args
/// differ from the main window's, so the player window also
/// gets its own data directory below — WebView2 refuses to
/// create a second webview with different browser arguments
/// on a shared profile, and a separate profile also keeps the
/// embed site's cookies/storage out of the app's own.
const SOCCER_PLAYER_BROWSER_ARGS: &str = "--autoplay-policy=no-user-gesture-required --disable-features=msWebOOUI,msPdfOOUI,msSmartScreenProtection";

/// One diagnostics event for the now-playing bar: what happened,
/// on which host, and a short plain detail. Hosts and page
/// titles only — never a full URL, path or query.
#[derive(Debug, Clone, Serialize)]
pub struct SoccerDiag {
    pub kind: String,
    pub host: String,
    pub detail: String,
}

fn emit_soccer_diag(app: &tauri::AppHandle, kind: &str, host: &str, detail: &str) {
    let _ = app.emit(
        "soccer-player:diag",
        SoccerDiag {
            kind: kind.to_string(),
            host: host.chars().take(120).collect(),
            detail: detail.chars().take(200).collect(),
        },
    );
}

/// Host label for diagnostics: the host for http(s), the scheme
/// for about:/blob: (their "host" would be noise or empty).
fn diag_host(url: &url::Url) -> String {
    match url.scheme() {
        "http" | "https" => url.host_str().unwrap_or("").to_string(),
        other => other.to_string(),
    }
}

/// Current player-window title (the match name), so the
/// diagnostics title channel below can restore it after the
/// injected script borrows `document.title` to report state.
/// The embed page gets no Tauri IPC capability, so the title is
/// the one channel back to Rust that grants it nothing.
fn soccer_window_title() -> &'static std::sync::Mutex<String> {
    static TITLE: std::sync::OnceLock<std::sync::Mutex<String>> = std::sync::OnceLock::new();
    TITLE.get_or_init(|| std::sync::Mutex::new("Soccer player".to_string()))
}

/// Injected into every frame of the player window. Reports
/// player state (video elements found / playing / paused /
/// errored, frame count) to the top frame, which forwards it
/// through `document.title` with a `VTXDIAG:` prefix for Rust
/// to pick up; also nudges a sourced-but-paused video to play
/// once per element (autoplay is allowed by the browser args
/// above, but some players wait for a click on an ad overlay
/// that a popup policy may have eaten). It reads no page data
/// beyond media-element state and sends nothing anywhere.
const SOCCER_DIAG_SCRIPT: &str = r#"
(() => {
  if (window.__vtxSoccerDiag) return;
  window.__vtxSoccerDiag = true;
  const top = window.top === window;
  let lastSent = '';
  const report = (detail) => {
    if (detail === lastSent) return;
    lastSent = detail;
    if (top) {
      try { document.title = 'VTXDIAG:' + detail; } catch (e) {}
    } else {
      try { window.top.postMessage({ __vtxSoccer: detail }, '*'); } catch (e) {}
    }
  };
  if (top) {
    window.addEventListener('message', (ev) => {
      const d = ev && ev.data && ev.data.__vtxSoccer;
      if (typeof d === 'string' && d) report('frame ' + d.slice(0, 120));
    });
  }
  const started = Date.now();
  const tick = () => {
    try {
      const vids = Array.from(document.querySelectorAll('video'));
      const frames = document.querySelectorAll('iframe').length;
      let state = 'no-video';
      for (const v of vids) {
        if (v.error) { state = 'video-error-' + (v.error.code || '?'); break; }
        if (!v.paused && v.readyState >= 2) { state = 'playing'; break; }
        if (v.readyState >= 2) state = 'paused-ready';
        else if (v.currentSrc || v.src) state = 'loading';
        else if (state === 'no-video') state = 'video-no-source';
      }
      report(state + ' videos=' + vids.length + ' frames=' + frames);
      // One play() nudge per sourced, paused element, early on.
      if (Date.now() - started < 60000) {
        for (const v of vids) {
          if (v.paused && (v.currentSrc || v.src) && !v.__vtxNudged) {
            v.__vtxNudged = true;
            const p = v.play();
            if (p && p.catch) p.catch(() => {});
          }
        }
      }
    } catch (e) {}
  };
  setInterval(tick, 2000);
  setTimeout(tick, 1500);
})();
"#;

/// Top-level navigation policy for the player window.
///
/// The initial page is pinned to the embed host (see
/// `open_soccer_player`), but the player chain behind it — nested
/// player frames, CDN redirects, a Cloudflare check — runs on
/// hosts we cannot enumerate: from this VM the embed host answers
/// 403 (datacenter IP), so its real redirect/player hosts are
/// unobservable here, and a strict host allowlist guessed blind
/// could break playback on the user's PC. Allow http/https
/// top-level navigation (an http redirect denied outright was a
/// blank dead end; this window holds no IPC capability and no
/// app state, so the downgrade risk is contained to it), plus
/// `about:blank` and page-created `blob:` pages. Every other
/// scheme (data:, javascript:, file:, custom app schemes) is
/// denied and reported to the diagnostics bar.
fn soccer_navigation_allowed(url: &url::Url) -> bool {
    matches!(url.scheme(), "https" | "http" | "blob") || url.as_str() == "about:blank"
}

/// What to do with a `window.open` / target=_blank request from
/// the embed page. Denying every popup (the v0.4.9 policy) can
/// break players that open `about:blank` first and write the
/// player into it, or that treat a blocked popup as an adblock
/// signal and refuse to play. So: `about:blank` opens for real
/// (browser behaviour; the user closes it if it turns into an
/// ad), an embed-host page loads in this same window (player
/// continuation, no extra window), and everything else — the
/// ad hosts — is denied and reported.
#[derive(Debug, PartialEq, Eq)]
enum SoccerPopup {
    AllowBlank,
    NavigateSameWindow,
    Deny,
}

fn soccer_popup_decision(url: &url::Url) -> SoccerPopup {
    if url.as_str() == "about:blank" {
        return SoccerPopup::AllowBlank;
    }
    if url.scheme() == "https" {
        if let Some(host) = url.host_str() {
            // Embed-host continuations and site-host pages (the
            // category list links matches with target=_blank in
            // places) stay in the same webview/window; every other
            // host is an ad popup.
            if host == EMBED_HOST
                || host.ends_with(&format!(".{EMBED_HOST}"))
                || host == SITE_HOST
                || host.ends_with(&format!(".{SITE_HOST}"))
            {
                return SoccerPopup::NavigateSameWindow;
            }
        }
    }
    SoccerPopup::Deny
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

/// Serializes player-window open / reuse / close / focus.
///
/// These run on blocking-pool threads (see `open_soccer_player`),
/// so two rapid Watch clicks could otherwise both see "no window
/// yet" and race to build the same label, or a Close could land
/// between the existence check and the build and leave an orphan
/// window playing with no now-playing bar. The lock is only ever
/// taken on those blocking threads — never on the main thread,
/// where waiting on it while a build waits for the event loop
/// would deadlock the app again (the main-window exit path uses
/// the lock-free `destroy_soccer_player` below instead).
fn soccer_player_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

/// True from the moment a close of the player window is requested
/// (its own X, the Close player button, or app exit) until the
/// window is destroyed or a fresh one is built. A window that is
/// closing still answers `get_webview_window` until the event
/// loop processes the destroy, so reopening in that gap must wait
/// for it to disappear and build fresh — navigating the dying
/// window would leave the list showing a match with no window.
static SOCCER_PLAYER_CLOSING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// Force-destroy the player window if it exists (stops playback
/// immediately, bypassing any close-request interception).
/// Lock-free and non-blocking — safe to call from the main
/// thread's window-event handler during app exit.
pub fn destroy_soccer_player(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window(SOCCER_PLAYER_LABEL) {
        SOCCER_PLAYER_CLOSING.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = window.destroy();
    }
}

/// Open (or reuse) the dedicated Soccer player window on the
/// match's embed page, loaded top-level so the embed host's
/// `X-Frame-Options: SAMEORIGIN` does not apply. Native
/// decorations give close/minimize/maximize; the player's own
/// HTML5 fullscreen works inside the window. Closing the window
/// stops playback and emits `soccer-player:closed` so the list
/// can clear its now-playing state.
///
/// Deliberately NO custom user-agent (v0.4.9 set a Chrome/131
/// string): WebView2 still sends client hints for its real
/// Chromium version, and that mismatch is a classic Cloudflare
/// bot-score trigger — the native WebView2 UA (which still
/// contains a Chrome token) is self-consistent, like the
/// user's own browser. Likewise its own data directory +
/// autoplay browser args (see SOCCER_PLAYER_BROWSER_ARGS).
///
/// ASYNC + blocking thread, never a synchronous command: Tauri
/// documents that `WebviewWindowBuilder::build()` deadlocks on
/// Windows when called from a synchronous command (which runs on
/// the main thread), because WebView2 environment/controller
/// creation completes through the main-thread message loop that
/// the blocked command is starving (wry#583). That was the
/// v0.4.10 "app close hoy na" bug: this command was sync, and
/// v0.4.10's separate data directory + browser args force a
/// fresh WebView2 environment, so the build hung forever — the
/// player window shell appeared black, the invoke never
/// returned (no now-playing bar), and neither window's X was
/// ever processed because the event loop was deadlocked, while
/// the main renderer (a separate process) kept painting and
/// scrolling as if the app were alive. Building from a blocking
/// thread leaves the event loop free to service creation.
#[tauri::command]
pub async fn open_soccer_player(
    app: tauri::AppHandle,
    embed_url: String,
    title: String,
) -> Result<(), String> {
    let url = validated_embed_url(&embed_url)?;
    let title = soccer_player_title(&title);
    tauri::async_runtime::spawn_blocking(move || open_soccer_player_blocking(app, url, title))
        .await
        .map_err(|_| "could not open the soccer player window".to_string())?
}

fn open_soccer_player_blocking(
    app: tauri::AppHandle,
    url: url::Url,
    title: String,
) -> Result<(), String> {
    let _guard = soccer_player_lock().lock().unwrap();
    *soccer_window_title().lock().unwrap() = title.clone();
    emit_soccer_diag(&app, "opening", &diag_host(&url), "loading player window");
    // A close requested a moment ago (the window's own X, which
    // does not take the lifecycle lock) may not have been
    // processed yet: wait for the dying window to disappear so
    // the fresh build below does not collide with its label.
    if SOCCER_PLAYER_CLOSING.load(std::sync::atomic::Ordering::SeqCst) {
        for _ in 0..60 {
            if app.get_webview_window(SOCCER_PLAYER_LABEL).is_none() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(50));
        }
        if app.get_webview_window(SOCCER_PLAYER_LABEL).is_some() {
            // Still there after 3 s: force it down and give the
            // event loop a moment before building over the label.
            destroy_soccer_player(&app);
            for _ in 0..20 {
                if app.get_webview_window(SOCCER_PLAYER_LABEL).is_none() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
        }
        SOCCER_PLAYER_CLOSING.store(false, std::sync::atomic::Ordering::SeqCst);
    }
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
    let data_dir = app
        .path()
        .app_data_dir()
        .map(|d| d.join("soccer-player-profile"))
        .ok();
    let app_nav = app.clone();
    let app_popup = app.clone();
    let app_load = app.clone();
    let app_title = app.clone();
    let mut builder = tauri::WebviewWindowBuilder::new(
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
    .background_color(tauri::window::Color(0, 0, 0, 255))
    .additional_browser_args(SOCCER_PLAYER_BROWSER_ARGS)
    .initialization_script_for_all_frames(SOCCER_DIAG_SCRIPT)
    .on_navigation(move |url| {
        let allowed = soccer_navigation_allowed(url);
        emit_soccer_diag(
            &app_nav,
            if allowed { "nav" } else { "nav-blocked" },
            &diag_host(url),
            if allowed {
                "navigating"
            } else {
                "navigation blocked by policy"
            },
        );
        allowed
    })
    .on_new_window(move |url, _features| match soccer_popup_decision(&url) {
        SoccerPopup::AllowBlank => {
            emit_soccer_diag(&app_popup, "popup", "about", "blank popup allowed");
            tauri::webview::NewWindowResponse::Allow
        }
        SoccerPopup::NavigateSameWindow => {
            emit_soccer_diag(
                &app_popup,
                "popup",
                &diag_host(&url),
                "popup redirected into player window",
            );
            if let Some(window) = app_popup.get_webview_window(SOCCER_PLAYER_LABEL) {
                let _ = window.navigate(url);
            }
            tauri::webview::NewWindowResponse::Deny
        }
        SoccerPopup::Deny => {
            emit_soccer_diag(
                &app_popup,
                "popup-blocked",
                &diag_host(&url),
                "popup blocked",
            );
            tauri::webview::NewWindowResponse::Deny
        }
    })
    .on_page_load(move |_webview, payload| {
        let (kind, detail) = match payload.event() {
            tauri::webview::PageLoadEvent::Started => ("loading", "page loading"),
            tauri::webview::PageLoadEvent::Finished => ("loaded", "page loaded"),
        };
        emit_soccer_diag(&app_load, kind, &diag_host(payload.url()), detail);
    })
    .on_document_title_changed(move |webview, title| {
        if let Some(detail) = title.strip_prefix("VTXDIAG:") {
            emit_soccer_diag(&app_title, "player", "", detail.trim());
            // Restore the match-name window title the script
            // borrowed; the page's own title is not shown.
            let restore = soccer_window_title().lock().unwrap().clone();
            let _ = webview.set_title(&restore);
        } else if !title.trim().is_empty() {
            // The page title itself is a strong signal (a
            // Cloudflare interstitial titles itself "Just a
            // moment..."), so surface it, sanitized + capped.
            let clean: String = title
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            emit_soccer_diag(&app_title, "title", "", clean.trim());
        }
    })
    .on_permission_request(|_webview, kind| {
        use tauri::webview::{PermissionKind, PermissionResponse};
        match kind {
            // Protected-media (EME/ClearKey) and pointer lock are
            // player features; granting them avoids a prompt the
            // embed cannot answer. Everything intrusive (camera,
            // mic, location, notifications, clipboard, capture)
            // is denied outright so no prompt can hang playback.
            PermissionKind::MediaKeySystemAccess | PermissionKind::PointerLock => {
                PermissionResponse::Allow
            }
            _ => PermissionResponse::Deny,
        }
    });
    if let Some(dir) = data_dir {
        builder = builder.data_directory(dir);
    }
    let window = builder
        .build()
        .map_err(|_| "could not open the soccer player window".to_string())?;
    SOCCER_PLAYER_CLOSING.store(false, std::sync::atomic::Ordering::SeqCst);
    let app_for_close = app.clone();
    window.on_window_event(move |event| match event {
        // The window's own X: never prevent the close — just mark
        // it closing so a reopen in the gap builds fresh (see
        // SOCCER_PLAYER_CLOSING). Playback stops with the window.
        tauri::WindowEvent::CloseRequested { .. } => {
            SOCCER_PLAYER_CLOSING.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        tauri::WindowEvent::Destroyed => {
            SOCCER_PLAYER_CLOSING.store(false, std::sync::atomic::Ordering::SeqCst);
            let _ = app_for_close.emit("soccer-player:closed", ());
        }
        _ => {}
    });
    Ok(())
}

/// Last-resort playback: open the match embed in the user's
/// system browser, where the same page the list links to plays
/// with the browser's own profile, codecs and popup handling.
/// Same embed-host pinning as the player window, so this can
/// never become an arbitrary-URL opener.
#[tauri::command]
pub fn open_soccer_in_browser(app: tauri::AppHandle, embed_url: String) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let url = validated_embed_url(&embed_url)?;
    app.opener()
        .open_url(url.to_string(), None::<&str>)
        .map_err(|_| "could not open the match in your browser".to_string())
}

/// Close the Soccer player window (stops playback). A no-op when
/// it is already closed. Async on a blocking thread under the
/// lifecycle lock, like the open path: a Close clicked while a
/// build is still in flight waits for the build, then destroys
/// the finished window instead of missing it. `destroy()` rather
/// than `close()`: force-close with no close-request round trip,
/// so nothing (page or handler) can keep it alive; the Destroyed
/// handler still emits `soccer-player:closed` for the list.
#[tauri::command]
pub async fn close_soccer_player(app: tauri::AppHandle) -> Result<(), String> {
    // Closing also cancels an in-flight stream capture (the
    // now-playing bar's Close works while still resolving).
    cancel_soccer_capture(&app);
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = soccer_player_lock().lock().unwrap();
        destroy_soccer_player(&app);
    })
    .await
    .map_err(|_| "could not close the soccer player window".to_string())
}

/// Bring the Soccer player window to the front without reloading
/// it. Returns false when no player window is open. Async +
/// lifecycle lock like the other window commands, so it cannot
/// run on the main thread or race a build/close in flight.
#[tauri::command]
pub async fn focus_soccer_player(app: tauri::AppHandle) -> bool {
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = soccer_player_lock().lock().unwrap();
        match app.get_webview_window(SOCCER_PLAYER_LABEL) {
            Some(window) if !SOCCER_PLAYER_CLOSING.load(std::sync::atomic::Ordering::SeqCst) => {
                if window.is_minimized().unwrap_or(false) {
                    let _ = window.unminimize();
                }
                let _ = window.show();
                let _ = window.set_focus();
                true
            }
            _ => false,
        }
    })
    .await
    .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// Direct website in-app: the category page as a top-level child
// webview over the Soccer tab's content area (Tauri multiwebview,
// `unstable` feature). NOT an iframe: the embed host's
// X-Frame-Options does not apply to a top-level webview, so match
// clicks navigate this same webview to the embed/player and play
// there. The native toolbar above it (Back / Refresh / Home /
// Open in browser / status) lives in the main webview; the
// frontend measures its placeholder div and passes logical-pixel
// bounds here on show, window resize and sidebar collapse.
//
// Lifecycle rules (the v0.4.10/0.4.11 lesson, preserved):
// `Window::add_child` posts creation to the main thread and BLOCKS
// the caller waiting for it, exactly like WebviewWindowBuilder::
// build — so every command below is async and does its work on a
// blocking-pool thread under a lifecycle lock, never on the main
// thread or in a synchronous command. Closing the main window
// exits the whole app (main.rs), child included.
//
// Leaving the tab hides the webview AND stops ghost audio: the
// current URL is remembered, top-frame media is paused, and the
// webview navigates to about:blank (pause-via-eval alone cannot
// reach a cross-origin embed iframe's video). Returning restores
// the remembered URL with location.replace, so Back does not land
// on the blank suspend page; a live match rejoins at the live
// edge. The child shares the player window's data directory +
// autoplay browser args (same WebView2 environment, cookies and
// any Cloudflare clearance carry between site and player window),
// runs with the native WebView2 UA (no custom UA — see
// open_soccer_player), and gets NO IPC capability: capabilities/
// default.json lists only the "main" window, and this webview's
// label is not in it, so the remote page cannot invoke commands.

/// Label of the in-app site child webview. Deliberately absent
/// from every capability file (no IPC for the remote page).
pub const SOCCER_SITE_LABEL: &str = "soccer-site";

#[derive(Default)]
struct SoccerSiteState {
    visible: bool,
    /// Last top-level http(s) URL seen (navigation / page-load).
    current_url: Option<url::Url>,
    /// URL to restore after a hide/suspend; None while showing.
    suspended_url: Option<url::Url>,
}

fn soccer_site_state() -> &'static std::sync::Mutex<SoccerSiteState> {
    static STATE: std::sync::OnceLock<std::sync::Mutex<SoccerSiteState>> =
        std::sync::OnceLock::new();
    STATE.get_or_init(|| std::sync::Mutex::new(SoccerSiteState::default()))
}

/// Serializes site-webview create / show / hide / bounds / close
/// on blocking-pool threads, like `soccer_player_lock` (separate
/// lock so a slow site creation never blocks the player window).
fn soccer_site_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

/// Validate frontend-measured bounds (logical px, relative to the
/// main window's client area). Anything non-finite or absurd is
/// refused rather than handed to the native webview.
fn soccer_site_bounds(
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(f64, f64, f64, f64), String> {
    let ok = [x, y, width, height].iter().all(|v| v.is_finite())
        && (0.0..=10000.0).contains(&x)
        && (0.0..=10000.0).contains(&y)
        && (50.0..=10000.0).contains(&width)
        && (50.0..=10000.0).contains(&height);
    if ok {
        Ok((x, y, width, height))
    } else {
        Err("invalid soccer site bounds".to_string())
    }
}

fn soccer_site_home() -> url::Url {
    url::Url::parse(SOCCER_PAGE_URL).expect("static soccer page URL")
}

fn note_soccer_site_url(url: &url::Url) {
    if matches!(url.scheme(), "http" | "https") {
        soccer_site_state().lock().unwrap().current_url = Some(url.clone());
    }
}

/// Show the site webview at the given bounds, creating it on
/// first use (on the category page, or the suspended URL if a
/// previous session was hidden before creation finished) and
/// restoring the suspended page on later shows.
#[tauri::command]
pub async fn soccer_site_show(
    app: tauri::AppHandle,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(), String> {
    let bounds = soccer_site_bounds(x, y, width, height)?;
    tauri::async_runtime::spawn_blocking(move || soccer_site_show_blocking(app, bounds))
        .await
        .map_err(|_| "could not open the soccer site in the app".to_string())?
}

fn soccer_site_show_blocking(
    app: tauri::AppHandle,
    (x, y, width, height): (f64, f64, f64, f64),
) -> Result<(), String> {
    let _guard = soccer_site_lock().lock().unwrap();
    if let Some(webview) = app.get_webview(SOCCER_SITE_LABEL) {
        let _ = webview.set_position(tauri::LogicalPosition::new(x, y));
        let _ = webview.set_size(tauri::LogicalSize::new(width, height));
        let restore = soccer_site_state().lock().unwrap().suspended_url.take();
        webview
            .show()
            .map_err(|_| "could not show the soccer site".to_string())?;
        if let Some(url) = restore {
            // location.replace keeps about:blank out of history,
            // so the toolbar Back goes to the page before the
            // suspended one instead of a blank page.
            let script = format!(
                "try{{location.replace({})}}catch(e){{}}",
                serde_json::to_string(url.as_str()).unwrap_or_else(|_| "\"\"".to_string())
            );
            if webview.eval(script).is_err() {
                let _ = webview.navigate(url.clone());
            }
            note_soccer_site_url(&url);
            emit_soccer_diag(&app, "opening", &diag_host(&url), "restoring page");
        }
        let _ = webview.set_focus();
        soccer_site_state().lock().unwrap().visible = true;
        return Ok(());
    }
    let window = app
        .get_window("main")
        .ok_or_else(|| "main window not found".to_string())?;
    let initial = soccer_site_state()
        .lock()
        .unwrap()
        .suspended_url
        .take()
        .unwrap_or_else(soccer_site_home);
    emit_soccer_diag(&app, "opening", &diag_host(&initial), "loading soccer site");
    let data_dir = app
        .path()
        .app_data_dir()
        .map(|d| d.join("soccer-player-profile"))
        .ok();
    let app_nav = app.clone();
    let app_popup = app.clone();
    let app_load = app.clone();
    let app_title = app.clone();
    let mut builder = tauri::webview::WebviewBuilder::new(
        SOCCER_SITE_LABEL,
        tauri::WebviewUrl::External(initial.clone()),
    )
    .background_color(tauri::window::Color(0, 0, 0, 255))
    .focused(true)
    .additional_browser_args(SOCCER_PLAYER_BROWSER_ARGS)
    .initialization_script_for_all_frames(SOCCER_DIAG_SCRIPT)
    .on_navigation(move |url| {
        let allowed = soccer_navigation_allowed(url);
        if allowed {
            note_soccer_site_url(url);
        }
        // The suspend-to-about:blank on hide is our own doing;
        // keep it out of the status trail.
        if url.as_str() != "about:blank" {
            emit_soccer_diag(
                &app_nav,
                if allowed { "nav" } else { "nav-blocked" },
                &diag_host(url),
                if allowed {
                    "navigating"
                } else {
                    "navigation blocked by policy"
                },
            );
        }
        allowed
    })
    .on_new_window(move |url, _features| match soccer_popup_decision(&url) {
        SoccerPopup::AllowBlank => {
            emit_soccer_diag(&app_popup, "popup", "about", "blank popup allowed");
            tauri::webview::NewWindowResponse::Allow
        }
        SoccerPopup::NavigateSameWindow => {
            emit_soccer_diag(
                &app_popup,
                "popup",
                &diag_host(&url),
                "popup redirected into soccer site",
            );
            if let Some(webview) = app_popup.get_webview(SOCCER_SITE_LABEL) {
                let _ = webview.navigate(url);
            }
            tauri::webview::NewWindowResponse::Deny
        }
        SoccerPopup::Deny => {
            emit_soccer_diag(
                &app_popup,
                "popup-blocked",
                &diag_host(&url),
                "popup blocked",
            );
            tauri::webview::NewWindowResponse::Deny
        }
    })
    .on_page_load(move |_webview, payload| {
        note_soccer_site_url(payload.url());
        if payload.url().as_str() == "about:blank" {
            return;
        }
        let (kind, detail) = match payload.event() {
            tauri::webview::PageLoadEvent::Started => ("loading", "page loading"),
            tauri::webview::PageLoadEvent::Finished => ("loaded", "page loaded"),
        };
        emit_soccer_diag(&app_load, kind, &diag_host(payload.url()), detail);
    })
    .on_document_title_changed(move |_webview, title| {
        if let Some(detail) = title.strip_prefix("VTXDIAG:") {
            emit_soccer_diag(&app_title, "player", "", detail.trim());
        } else if !title.trim().is_empty() {
            let clean: String = title
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .collect();
            emit_soccer_diag(&app_title, "title", "", clean.trim());
        }
    })
    .on_permission_request(|_webview, kind| {
        use tauri::webview::{PermissionKind, PermissionResponse};
        match kind {
            PermissionKind::MediaKeySystemAccess | PermissionKind::PointerLock => {
                PermissionResponse::Allow
            }
            _ => PermissionResponse::Deny,
        }
    });
    if let Some(dir) = data_dir {
        builder = builder.data_directory(dir);
    }
    // Blocks this blocking-pool thread until the main thread has
    // created the child webview — the event loop stays free.
    window
        .add_child(
            builder,
            tauri::LogicalPosition::new(x, y),
            tauri::LogicalSize::new(width, height),
        )
        .map_err(|_| "could not open the soccer site in the app".to_string())?;
    {
        let mut state = soccer_site_state().lock().unwrap();
        state.visible = true;
        state.current_url = Some(initial);
    }
    Ok(())
}

/// Hide the site webview and stop ghost audio (see section doc):
/// remember the current page, pause top-frame media, navigate to
/// about:blank, then hide. A no-op when never created.
#[tauri::command]
pub async fn soccer_site_hide(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = soccer_site_lock().lock().unwrap();
        soccer_site_state().lock().unwrap().visible = false;
        if let Some(webview) = app.get_webview(SOCCER_SITE_LABEL) {
            let current = webview
                .url()
                .ok()
                .filter(|u| matches!(u.scheme(), "http" | "https"))
                .or_else(|| soccer_site_state().lock().unwrap().current_url.clone());
            if let Some(url) = current {
                soccer_site_state().lock().unwrap().suspended_url = Some(url);
            }
            let _ = webview.eval(
                "try{document.querySelectorAll('video,audio').forEach(function(m){try{m.pause()}catch(e){}})}catch(e){};try{location.replace('about:blank')}catch(e){}",
            );
            // Give the replace a moment; if the page is still
            // there (error page, eval refused), force the blank
            // navigation — silence wins over history neatness.
            std::thread::sleep(std::time::Duration::from_millis(250));
            let blank = webview
                .url()
                .map(|u| u.as_str() == "about:blank")
                .unwrap_or(false);
            if !blank {
                if let Ok(blank_url) = url::Url::parse("about:blank") {
                    let _ = webview.navigate(blank_url);
                }
            }
            let _ = webview.hide();
        }
    })
    .await
    .map_err(|_| "could not hide the soccer site".to_string())
}

/// Reposition/resize the site webview (window resize, sidebar
/// collapse/expand). A no-op before creation.
#[tauri::command]
pub async fn soccer_site_set_bounds(
    app: tauri::AppHandle,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(), String> {
    let (x, y, width, height) = soccer_site_bounds(x, y, width, height)?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = soccer_site_lock().lock().unwrap();
        if let Some(webview) = app.get_webview(SOCCER_SITE_LABEL) {
            let _ = webview.set_position(tauri::LogicalPosition::new(x, y));
            let _ = webview.set_size(tauri::LogicalSize::new(width, height));
        }
    })
    .await
    .map_err(|_| "could not resize the soccer site".to_string())
}

/// Toolbar actions for the site webview: "back" (history),
/// "refresh" (reload), "home" (category page). Whitelisted —
/// the frontend cannot navigate the child anywhere else directly.
#[tauri::command]
pub async fn soccer_site_action(app: tauri::AppHandle, action: String) -> Result<(), String> {
    if !matches!(action.as_str(), "back" | "refresh" | "home") {
        return Err("unknown soccer site action".to_string());
    }
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = soccer_site_lock().lock().unwrap();
        if let Some(webview) = app.get_webview(SOCCER_SITE_LABEL) {
            match action.as_str() {
                "back" => {
                    let _ = webview.eval("try{history.back()}catch(e){}");
                }
                "refresh" => {
                    let _ = webview.reload();
                }
                _ => {
                    soccer_site_state().lock().unwrap().suspended_url = None;
                    let _ = webview.navigate(soccer_site_home());
                }
            }
        }
    })
    .await
    .map_err(|_| "could not control the soccer site".to_string())
}

/// Open the page currently in the site webview (or the suspended
/// page, or the category page before first show) in the system
/// browser — the skill-required fallback, always one click away.
#[tauri::command]
pub fn soccer_site_open_in_browser(app: tauri::AppHandle) -> Result<(), String> {
    use tauri_plugin_opener::OpenerExt;
    let url = {
        let state = soccer_site_state().lock().unwrap();
        state
            .suspended_url
            .clone()
            .or_else(|| state.current_url.clone())
    }
    .filter(|u| matches!(u.scheme(), "http" | "https"))
    .unwrap_or_else(soccer_site_home);
    app.opener()
        .open_url(url.to_string(), None::<&str>)
        .map_err(|_| "could not open the soccer site in your browser".to_string())
}

/// Close and forget the site webview (next show recreates it on
/// the category page). Used by the frontend error fallback.
#[tauri::command]
pub async fn soccer_site_close(app: tauri::AppHandle) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = soccer_site_lock().lock().unwrap();
        if let Some(webview) = app.get_webview(SOCCER_SITE_LABEL) {
            let _ = webview.close();
        }
        *soccer_site_state().lock().unwrap() = SoccerSiteState::default();
    })
    .await
    .map_err(|_| "could not close the soccer site".to_string())
}

/// Lock-free teardown for app exit (main.rs close handler, main
/// thread): close the child if it exists. The process exits right
/// after regardless, so this is belt-and-braces, never blocking.
pub fn destroy_soccer_site(app: &tauri::AppHandle) {
    if let Some(webview) = app.get_webview(SOCCER_SITE_LABEL) {
        let _ = webview.close();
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

/// Weaker candidate shape: the manifest marker is in the path or
/// query but not as the extension (tokenized playlist endpoints
/// like `/live/<id>/m3u8?tok=...`). Only tried after strict
/// `.m3u8`/`.mpd` candidates, and the manifest sniff still has
/// the final word, so a false positive costs one fetch.
fn weak_stream_kind_of(url: &str) -> Option<crate::hls::StreamKind> {
    if stream_kind_of(url).is_some() {
        return None; // already a strict candidate
    }
    let parsed = url::Url::parse(url).ok()?;
    if parsed.scheme() != "https"
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || !public_host(&parsed)
    {
        return None;
    }
    let hay = format!(
        "{}?{}",
        parsed.path().to_ascii_lowercase(),
        parsed.query().unwrap_or("").to_ascii_lowercase()
    );
    // .m3u8/.mpd anywhere in path or query (tokenized endpoints
    // like /live/<id>.m3u8/playlist, /hls.m3u8.js, ?file=x.mpd),
    // plus the marker-only shapes. The manifest sniff still has
    // the final word, so a false positive costs one fetch.
    if hay.contains("m3u8") {
        Some(crate::hls::StreamKind::Hls)
    } else if hay.contains("mpd") {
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
        .replace("\\u002f", "/")
        .replace("\\u002F", "/")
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
    let mut weak: Vec<String> = Vec::new();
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
        } else if weak_stream_kind_of(candidate).is_some()
            && !weak.iter().any(|u| u == candidate)
            && weak.len() < MAX_STREAM_CANDIDATES
        {
            weak.push(candidate.to_string());
        }
        rest = &tail[8..];
    }
    // Base64-wrapped sources: atob("...") / plain long blobs that
    // decode to text carrying a stream URL.
    if out.len() < MAX_STREAM_CANDIDATES {
        for blob in base64_blobs(&text) {
            use base64::Engine as _;
            // Plain base64, and the reversed-string variant some
            // players wrap sources in (`split('').reverse()`).
            let reversed: String = blob.chars().rev().collect();
            let decoded_text = [blob.as_str(), reversed.as_str()].iter().find_map(|b| {
                base64::engine::general_purpose::STANDARD
                    .decode(b.as_bytes())
                    .ok()
                    .and_then(|bytes| String::from_utf8(bytes).ok())
                    .filter(|t| t.contains("https://"))
            });
            let Some(decoded) = decoded_text else {
                continue;
            };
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
    for candidate in weak {
        if out.len() >= MAX_STREAM_CANDIDATES {
            break;
        }
        if !out.contains(&candidate) {
            out.push(candidate);
        }
    }
    out
}

/// Relative / protocol-relative stream references (`/live/x.m3u8`,
/// `//cdn.example.net/x.m3u8`) resolved against the page URL.
/// Players served from the embed host itself often reference the
/// manifest this way, which the absolute-URL scan cannot see.
pub fn extract_relative_stream_candidates(html: &str, page_url: &str) -> Vec<String> {
    let Ok(base) = url::Url::parse(page_url) else {
        return Vec::new();
    };
    let text = unescape_embed_text(html);
    let mut out: Vec<String> = Vec::new();
    for marker in [".m3u8", ".mpd"] {
        let mut rest = text.as_str();
        while let Some(at) = rest.find(marker) {
            let upto = &rest[..at + marker.len()];
            // Walk back to the opening quote / bracket.
            let start = upto
                .rfind(['"', '\'', '(', '=', ' ', '<', '`'])
                .map(|i| i + 1)
                .unwrap_or(0);
            let raw = &upto[start..];
            // Query string after the marker, if present.
            let after = &rest[at + marker.len()..];
            let query: String = after
                .chars()
                .take_while(|c| !matches!(c, '"' | '\'' | '<' | '>' | ' ' | '`' | '\\'))
                .collect();
            let reference = format!("{raw}{query}");
            if !reference.starts_with("https://") {
                if let Ok(joined) = base.join(&reference) {
                    let candidate = trim_url_tail(joined.as_str()).to_string();
                    if stream_kind_of(&candidate).is_some() && !out.contains(&candidate) {
                        out.push(candidate);
                        if out.len() >= MAX_STREAM_CANDIDATES {
                            return out;
                        }
                    }
                }
            }
            rest = &rest[at + marker.len()..];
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
    while let Some(at) = rest.find("<iframe").or_else(|| rest.find("<embed")) {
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
    if !page_url.is_empty() {
        headers.insert("Referer".to_string(), page_url.to_string());
        if let Ok(u) = url::Url::parse(page_url) {
            headers.insert("Origin".to_string(), u.origin().ascii_serialization());
        }
    }
    headers.insert(
        "User-Agent".to_string(),
        crate::feeds::CHROME_UA.to_string(),
    );
    // The rest of the header set a real player fetch sends.
    // v0.4.13 sniffed with Referer/Origin/UA only, which some
    // CDNs answer 403 to even though the browser (same URL,
    // full headers) plays fine. The loopback proxy applies
    // these to the manifest and every sub-resource (segments/
    // keys inherit them, see hls.rs).
    headers.insert("Accept".to_string(), "*/*".to_string());
    headers.insert("Accept-Language".to_string(), "en-US,en;q=0.9".to_string());
    headers.insert("Sec-Fetch-Dest".to_string(), "empty".to_string());
    headers.insert("Sec-Fetch-Mode".to_string(), "cors".to_string());
    headers.insert("Sec-Fetch-Site".to_string(), "cross-site".to_string());
    headers.insert(
        "sec-ch-ua".to_string(),
        "\"Chromium\";v=\"136\", \"Google Chrome\";v=\"136\", \"Not.A/Brand\";v=\"99\"".to_string(),
    );
    headers.insert("sec-ch-ua-mobile".to_string(), "?0".to_string());
    headers.insert("sec-ch-ua-platform".to_string(), "\"Windows\"".to_string());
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
            "text/html,application/xhtml+xml,application/xml;q=0.9,image/avif,image/webp,*/*;q=0.8",
        )
        .header(reqwest::header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
        .header("Upgrade-Insecure-Requests", "1")
        .header("Sec-Fetch-Dest", "document")
        .header("Sec-Fetch-Mode", "navigate")
        .header("Sec-Fetch-Site", "cross-site")
        .header("Sec-Fetch-User", "?1")
        // Client hints matching CHROME_UA (Chrome/136), so the
        // header set is self-consistent like a real navigation.
        .header(
            "sec-ch-ua",
            "\"Chromium\";v=\"136\", \"Google Chrome\";v=\"136\", \"Not.A/Brand\";v=\"99\"",
        )
        .header("sec-ch-ua-mobile", "?0")
        .header("sec-ch-ua-platform", "\"Windows\"")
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

/// Classify a manifest fetch outcome into a reason class for
/// diagnostics (no URL, no body): Ok on HTTP success + the
/// expected manifest shape. Pure; fixture-tested.
fn classify_manifest_response(
    status: u16,
    body: &str,
    kind: &crate::hls::StreamKind,
) -> Result<(), String> {
    if !(200..300).contains(&status) {
        return Err(format!("manifest_http_{status}"));
    }
    let head = body.trim_start_matches('\u{feff}').trim_start();
    let ok = match kind {
        crate::hls::StreamKind::Hls => head.starts_with("#EXTM3U"),
        crate::hls::StreamKind::Dash => head.contains("<MPD"),
        _ => false,
    };
    if ok {
        Ok(())
    } else {
        Err("manifest_not_manifest".to_string())
    }
}

/// Fetch a candidate manifest with the playback headers and
/// sniff it, returning the rejection reason class on failure
/// (manifest_http_<code> / manifest_not_manifest /
/// manifest_timeout / manifest_network / manifest_read_error)
/// so the status bar can say why a candidate was refused.
async fn manifest_check(
    client: &reqwest::Client,
    stream_url: &str,
    headers: &std::collections::HashMap<String, String>,
    kind: &crate::hls::StreamKind,
    timeout_secs: u64,
) -> Result<(), String> {
    let mut req = client
        .get(stream_url)
        .timeout(std::time::Duration::from_secs(timeout_secs));
    for (k, v) in headers {
        req = req.header(k.as_str(), v.as_str());
    }
    let resp = req.send().await.map_err(|e| {
        if e.is_timeout() {
            "manifest_timeout".to_string()
        } else {
            "manifest_network".to_string()
        }
    })?;
    let status = resp.status().as_u16();
    if !resp.status().is_success() {
        return Err(format!("manifest_http_{status}"));
    }
    let body = resp
        .text()
        .await
        .map_err(|_| "manifest_read_error".to_string())?;
    classify_manifest_response(status, &body, kind)
}

/// Boolean wrapper for the direct resolver.
async fn manifest_ok(
    client: &reqwest::Client,
    stream_url: &str,
    headers: &std::collections::HashMap<String, String>,
    kind: &crate::hls::StreamKind,
    timeout_secs: u64,
) -> bool {
    manifest_check(client, stream_url, headers, kind, timeout_secs)
        .await
        .is_ok()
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
    let mut candidates = extract_stream_candidates(&html);
    for candidate in extract_relative_stream_candidates(&html, page_url) {
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    for candidate in candidates {
        let Some(kind) = stream_kind_of(&candidate).or_else(|| weak_stream_kind_of(&candidate))
        else {
            continue;
        };
        if manifest_ok(client, &candidate, &headers, &kind, 8).await {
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

// ---------------------------------------------------------------------------
// Runtime capture (second own-player path, v0.4.13; visible
// panel + ACK/resend + retries in v0.4.14).
//
// The direct resolver above reads the embed page over plain HTTP,
// which the embed host refuses from some networks (403 on this VM;
// the user's PC loads the same page fine in a browser). So when
// direct resolution fails, a helper webview loads the embed
// top-level on the user's own machine — same profile, browser
// args, popup/navigation/permission policy as the player window,
// and likewise NO Tauri IPC capability — with
// src/soccer-capture.js injected into every frame.
//
// v0.4.13 ran that helper offscreen at (-10000,-10000), unfocused,
// and on the user's PC capture evidently never fired (popup
// fallback opened instead). Code-review causes, all addressed
// here: an occluded/unfocused webview is what many players refuse
// to start in (visibility/intersection checks, throttled rAF, no
// user activation) and the user could not click play either; the
// nudge clicked each play control once, unmuted, after 3 s (ad
// overlays eat first clicks; audible autoplay is blocked far
// more often than muted); candidates were reported through
// document.title exactly once (title changes coalesce/overwrite,
// so one lost title lost the stream); each candidate was sniffed
// exactly once, immediately, with Referer/Origin/UA only and no
// session cookies; nested cross-origin player frames and worker
// loaders were invisible; and 25 s was shorter than common ad
// countdowns. Now: the helper is VISIBLE as a small panel inside
// the Soccer tab (frontend-measured bounds, like the site
// webview; a small window when no bounds are available), muted
// and clickable, for up to 45 s with stage diagnostics; reports
// are ACKed and resent until ACKed; candidates are retried with
// full browser headers, referer variants and host-matched
// session cookies; nested frame/worker pages are reported and
// resolved directly; rejection reason classes reach the status
// bar. The helper is destroyed (about:blank first, so no ghost
// audio) on capture, timeout, supersede (another match clicked /
// Close) or app exit; failure falls back to the player window,
// then Open in browser. Candidate URLs and cookies live only in
// this session state and the proxy registry — never frontend,
// disk, logs or errors; diagnostics carry hosts, counts, stage
// names and reason classes only.
// ---------------------------------------------------------------------------

pub const SOCCER_CAPTURE_LABEL: &str = "soccer-capture";
const CAPTURE_TIMEOUT_SECS: u64 = 45;
/// Sniff attempts per candidate (spaced; tokens/CDNs can lag
/// the player's first request by a few seconds).
const CAPTURE_CANDIDATE_ATTEMPTS: u32 = 3;
const CAPTURE_SCRIPT: &str = include_str!("../../src/soccer-capture.js");

#[derive(Default)]
struct CaptureSession {
    generation: u64,
    active: bool,
    helper_closed: bool,
    /// (candidate stream URL, reporting page URL) in arrival order.
    candidates: Vec<(String, String)>,
    /// Nested player frame / worker script pages to resolve
    /// directly (hooks may not reach inside them).
    frames: Vec<String>,
    /// (origin host, document.cookie) from helper frames; used
    /// host-matched for the manifest sniff/playback headers.
    cookies: Vec<(String, String)>,
}

fn capture_session() -> &'static std::sync::Mutex<CaptureSession> {
    static SESSION: std::sync::OnceLock<std::sync::Mutex<CaptureSession>> =
        std::sync::OnceLock::new();
    SESSION.get_or_init(|| std::sync::Mutex::new(CaptureSession::default()))
}

/// Serializes helper create/reuse/destroy on blocking threads,
/// like the player/site locks (never the main thread).
fn soccer_capture_lock() -> &'static std::sync::Mutex<()> {
    static LOCK: std::sync::OnceLock<std::sync::Mutex<()>> = std::sync::OnceLock::new();
    LOCK.get_or_init(|| std::sync::Mutex::new(()))
}

static SOCCER_CAPTURE_CLOSING: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);

/// One decoded VTXCAP title report from the capture script.
#[derive(Debug, PartialEq)]
enum CaptureReport {
    Candidate {
        id: u64,
        url: String,
        page: String,
    },
    Frame {
        id: u64,
        url: String,
        page: String,
    },
    Cookie {
        id: u64,
        host: String,
        cookie: String,
    },
    State {
        detail: String,
    },
}

fn capture_page_ok(page: &str) -> bool {
    match url::Url::parse(page) {
        Ok(u) => {
            matches!(u.scheme(), "https" | "http")
                && u.username().is_empty()
                && u.password().is_none()
                && public_host(&u)
        }
        Err(_) => false,
    }
}

/// Decode + validate one VTXCAP title report. Pure;
/// fixture-tested. Candidates: HTTPS (http upgraded), public
/// host, no embedded credentials, manifest-shaped. Frames:
/// http(s) public host. Cookies: bounded, no control chars,
/// keyed by the reporting origin's host.
fn decode_capture_report(title: &str) -> Option<CaptureReport> {
    use base64::Engine as _;
    let payload = title.strip_prefix("VTXCAP:")?;
    if payload.is_empty() || payload.len() > 8192 {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(payload.as_bytes())
        .ok()?;
    let value: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let kind = value.get("t").and_then(|v| v.as_str()).unwrap_or("c");
    let id = value.get("id").and_then(|v| v.as_u64()).unwrap_or(0);
    let url = value.get("u")?.as_str()?;
    let page = value.get("p")?.as_str()?;
    if url.len() > 4096 || page.len() > 4096 || !capture_page_ok(page) {
        return None;
    }
    match kind {
        "s" => {
            let detail = value.get("d")?.as_str()?;
            let clean: String = detail
                .chars()
                .map(|c| if c.is_control() { ' ' } else { c })
                .take(160)
                .collect();
            Some(CaptureReport::State { detail: clean })
        }
        "k" => {
            let cookie = value.get("c")?.as_str()?;
            if cookie.is_empty() || cookie.len() > 2048 || cookie.chars().any(|c| c.is_control()) {
                return None;
            }
            let host = url::Url::parse(page).ok()?.host_str()?.to_string();
            Some(CaptureReport::Cookie {
                id,
                host,
                cookie: cookie.to_string(),
            })
        }
        "f" => {
            if !capture_page_ok(url) {
                return None;
            }
            Some(CaptureReport::Frame {
                id,
                url: url.to_string(),
                page: page.to_string(),
            })
        }
        _ => {
            // Upgrade http candidates; Rust only fetches HTTPS.
            let candidate = if let Some(rest) = url.strip_prefix("http://") {
                format!("https://{rest}")
            } else {
                url.to_string()
            };
            if stream_kind_of(&candidate).is_none() && weak_stream_kind_of(&candidate).is_none() {
                return None;
            }
            Some(CaptureReport::Candidate {
                id,
                url: candidate,
                page: page.to_string(),
            })
        }
    }
}

/// Back-compat candidate-only decode (fixture-tested shape).
#[cfg(test)]
fn decode_capture_title(title: &str) -> Option<(String, String)> {
    match decode_capture_report(title) {
        Some(CaptureReport::Candidate { url, page, .. }) => Some((url, page)),
        _ => None,
    }
}

/// Cookie header value for a candidate host from helper-session
/// cookies: exact host, or a parent-domain cookie origin (a
/// cookie set for example.net may apply to cdn.example.net).
/// Never the reverse. Pure; fixture-tested.
fn cookie_for_host(cookies: &[(String, String)], candidate: &str) -> Option<String> {
    let host = url::Url::parse(candidate).ok()?.host_str()?.to_string();
    cookies
        .iter()
        .find(|(origin, _)| host == *origin || host.ends_with(&format!(".{origin}")))
        .map(|(_, cookie)| cookie.clone())
}

/// Record a candidate from the helper (title handler). Only while
/// a capture is active; deduped and capped. Returns true when new.
fn note_capture_candidate(candidate: String, page: String) -> bool {
    let mut session = capture_session().lock().unwrap();
    if !session.active
        || session.candidates.len() >= 48
        || session.candidates.iter().any(|(u, _)| u == &candidate)
    {
        return false;
    }
    session.candidates.push((candidate, page));
    true
}

fn note_capture_frame(frame: String) -> bool {
    let mut session = capture_session().lock().unwrap();
    if !session.active || session.frames.len() >= 12 || session.frames.iter().any(|u| u == &frame) {
        return false;
    }
    session.frames.push(frame);
    true
}

fn note_capture_cookie(host: String, cookie: String) {
    let mut session = capture_session().lock().unwrap();
    if !session.active {
        return;
    }
    if let Some(slot) = session.cookies.iter_mut().find(|(h, _)| *h == host) {
        slot.1 = cookie;
    } else if session.cookies.len() < 12 {
        session.cookies.push((host, cookie));
    }
}

/// Begin a capture session, superseding any in-flight one (its
/// poll loop sees the generation move and bails without touching
/// the helper, which the new session reuses or rebuilds).
fn begin_capture() -> u64 {
    let mut session = capture_session().lock().unwrap();
    session.generation += 1;
    session.active = true;
    session.helper_closed = false;
    session.candidates.clear();
    session.frames.clear();
    session.cookies.clear();
    session.generation
}

fn capture_is_current(generation: u64) -> bool {
    let session = capture_session().lock().unwrap();
    session.active && session.generation == generation
}

/// End the session if it is still the current one.
fn end_capture(generation: u64) {
    let mut session = capture_session().lock().unwrap();
    if session.generation == generation {
        session.active = false;
        session.candidates.clear();
        session.frames.clear();
        session.cookies.clear();
    }
}

/// Destroy the helper (child panel webview or fallback window;
/// stops any ghost audio with it). Lock-free and non-blocking —
/// safe from the main thread during app exit, like
/// destroy_soccer_player.
pub fn destroy_soccer_capture(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window(SOCCER_CAPTURE_LABEL) {
        SOCCER_CAPTURE_CLOSING.store(true, std::sync::atomic::Ordering::SeqCst);
        if let Ok(blank) = url::Url::parse("about:blank") {
            let _ = window.navigate(blank);
        }
        let _ = window.destroy();
    } else if let Some(webview) = app.get_webview(SOCCER_CAPTURE_LABEL) {
        // Child panel: blank first (silence), then close.
        let _ = webview.eval(
            "try{document.querySelectorAll('video,audio').forEach(function(m){try{m.pause();m.muted=true}catch(e){}})}catch(e){};try{location.replace('about:blank')}catch(e){}",
        );
        if let Ok(blank) = url::Url::parse("about:blank") {
            let _ = webview.navigate(blank);
        }
        let _ = webview.close();
    }
}

/// Cancel any in-flight capture and destroy the helper. Called
/// when a new resolve supersedes it, on Close player, and at app
/// exit (via destroy_soccer_capture there).
pub fn cancel_soccer_capture(app: &tauri::AppHandle) {
    {
        let mut session = capture_session().lock().unwrap();
        session.generation += 1;
        session.active = false;
        session.candidates.clear();
        session.frames.clear();
        session.cookies.clear();
    }
    destroy_soccer_capture(app);
}

/// Handle one helper title report: record it, ACK it (so the
/// script stops resending), and surface stage diagnostics with
/// hosts/counts/reason classes only — never URLs or cookies.
fn handle_capture_title(app: &tauri::AppHandle, title: &str, eval: impl Fn(String)) {
    let Some(report) = decode_capture_report(title) else {
        return;
    };
    let ack = |id: u64| {
        if id > 0 {
            eval(format!(
                "try{{window.__vtxAck&&window.__vtxAck({id})}}catch(e){{}}"
            ));
        }
    };
    match report {
        CaptureReport::Candidate { id, url, page } => {
            let host = url::Url::parse(&url)
                .map(|u| diag_host(&u))
                .unwrap_or_default();
            if note_capture_candidate(url, page) {
                let count = capture_session().lock().unwrap().candidates.len();
                emit_soccer_diag(
                    app,
                    "capture",
                    &host,
                    &format!("stream candidate {count} found, checking it"),
                );
            }
            ack(id);
        }
        CaptureReport::Frame { id, url, .. } => {
            let host = url::Url::parse(&url)
                .map(|u| diag_host(&u))
                .unwrap_or_default();
            if note_capture_frame(url) {
                emit_soccer_diag(
                    app,
                    "capture",
                    &host,
                    "nested player frame found, checking it",
                );
            }
            ack(id);
        }
        CaptureReport::Cookie { id, host, cookie } => {
            note_capture_cookie(host, cookie);
            ack(id);
        }
        CaptureReport::State { detail } => {
            emit_soccer_diag(app, "capture", "", &format!("player state: {detail}"));
        }
    }
    // Restore the fallback window's title the script borrowed
    // (the child panel has no title to restore).
    if let Some(window) = app.get_webview_window(SOCCER_CAPTURE_LABEL) {
        let _ = window.set_title("Finding stream - VertexTV");
    }
}

/// Wait (bounded) for a destroyed helper to disappear so its
/// label can be rebuilt in the other shape (panel <-> window).
fn wait_capture_gone(app: &tauri::AppHandle) {
    for _ in 0..60 {
        if app.get_webview_window(SOCCER_CAPTURE_LABEL).is_none()
            && app.get_webview(SOCCER_CAPTURE_LABEL).is_none()
        {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    SOCCER_CAPTURE_CLOSING.store(false, std::sync::atomic::Ordering::SeqCst);
}

/// Create (or reuse + navigate) the VISIBLE helper on the embed
/// page: a child webview over the frontend's "Finding stream"
/// panel when bounds are given, else a small visible window the
/// user can click. Blocking-thread only, under the capture lock
/// — window/webview creation must never run on the main thread
/// (wry#583 lesson). Visibility is the point: v0.4.13's
/// offscreen helper evidently never started the player.
fn open_capture_helper_blocking(
    app: tauri::AppHandle,
    url: url::Url,
    bounds: Option<(f64, f64, f64, f64)>,
) -> Result<(), String> {
    let _guard = soccer_capture_lock().lock().unwrap();
    if SOCCER_CAPTURE_CLOSING.load(std::sync::atomic::Ordering::SeqCst) {
        wait_capture_gone(&app);
    }
    // Reuse the existing helper when it already has the wanted
    // shape; rebuild when switching panel <-> window.
    let existing_window = app.get_webview_window(SOCCER_CAPTURE_LABEL);
    let existing_child = if existing_window.is_none() {
        app.get_webview(SOCCER_CAPTURE_LABEL)
    } else {
        None
    };
    match (bounds, &existing_window, &existing_child) {
        (Some((x, y, width, height)), None, Some(webview)) => {
            let _ = webview.set_position(tauri::LogicalPosition::new(x, y));
            let _ = webview.set_size(tauri::LogicalSize::new(width, height));
            webview
                .navigate(url)
                .map_err(|_| "could not load the match for stream capture".to_string())?;
            let _ = webview.show();
            let _ = webview.set_focus();
            return Ok(());
        }
        (None, Some(window), _) => {
            window
                .navigate(url)
                .map_err(|_| "could not load the match for stream capture".to_string())?;
            let _ = window.show();
            return Ok(());
        }
        _ => {}
    }
    if existing_window.is_some() || existing_child.is_some() {
        destroy_soccer_capture(&app);
        wait_capture_gone(&app);
    }
    let data_dir = app
        .path()
        .app_data_dir()
        .map(|d| d.join("soccer-player-profile"))
        .ok();
    if let Some((x, y, width, height)) = bounds {
        let window = app
            .get_window("main")
            .ok_or_else(|| "main window not found".to_string())?;
        let app_nav = app.clone();
        let app_popup = app.clone();
        let app_load = app.clone();
        let app_title = app.clone();
        let mut builder = tauri::webview::WebviewBuilder::new(
            SOCCER_CAPTURE_LABEL,
            tauri::WebviewUrl::External(url),
        )
        .background_color(tauri::window::Color(0, 0, 0, 255))
        .focused(true)
        .additional_browser_args(SOCCER_PLAYER_BROWSER_ARGS)
        .initialization_script_for_all_frames(CAPTURE_SCRIPT)
        .on_navigation(move |url| {
            let allowed = soccer_navigation_allowed(url);
            if url.as_str() != "about:blank" {
                emit_soccer_diag(
                    &app_nav,
                    "capture",
                    &diag_host(url),
                    if allowed {
                        "loading match page"
                    } else {
                        "navigation blocked by policy"
                    },
                );
            }
            allowed
        })
        .on_new_window(move |url, _features| match soccer_popup_decision(&url) {
            SoccerPopup::AllowBlank => {
                emit_soccer_diag(&app_popup, "capture", "about", "blank popup allowed");
                tauri::webview::NewWindowResponse::Allow
            }
            SoccerPopup::NavigateSameWindow => {
                emit_soccer_diag(
                    &app_popup,
                    "capture",
                    &diag_host(&url),
                    "popup redirected into capture panel",
                );
                if let Some(webview) = app_popup.get_webview(SOCCER_CAPTURE_LABEL) {
                    let _ = webview.navigate(url);
                }
                tauri::webview::NewWindowResponse::Deny
            }
            SoccerPopup::Deny => {
                emit_soccer_diag(&app_popup, "capture", &diag_host(&url), "popup blocked");
                tauri::webview::NewWindowResponse::Deny
            }
        })
        .on_page_load(move |_webview, payload| {
            if payload.url().as_str() == "about:blank" {
                return;
            }
            let detail = match payload.event() {
                tauri::webview::PageLoadEvent::Started => "loading match page",
                tauri::webview::PageLoadEvent::Finished => {
                    "match page loaded, waiting for stream (tap play if it shows)"
                }
            };
            emit_soccer_diag(&app_load, "capture", &diag_host(payload.url()), detail);
        })
        .on_document_title_changed(move |webview, title| {
            handle_capture_title(&app_title, &title, |script| {
                let _ = webview.eval(script);
            });
        })
        .on_permission_request(|_webview, kind| {
            use tauri::webview::{PermissionKind, PermissionResponse};
            match kind {
                PermissionKind::MediaKeySystemAccess | PermissionKind::PointerLock => {
                    PermissionResponse::Allow
                }
                _ => PermissionResponse::Deny,
            }
        });
        if let Some(dir) = data_dir {
            builder = builder.data_directory(dir);
        }
        // Blocks this blocking-pool thread until the main thread
        // has created the child webview — the event loop (and
        // main-window close) stays free.
        window
            .add_child(
                builder,
                tauri::LogicalPosition::new(x, y),
                tauri::LogicalSize::new(width, height),
            )
            .map_err(|_| "could not open the stream capture panel".to_string())?;
        return Ok(());
    }
    // No panel bounds (e.g. player recovery re-resolve without a
    // measurable panel): a small VISIBLE window, closable by the
    // user (close cancels the capture), never offscreen.
    let app_nav = app.clone();
    let app_popup = app.clone();
    let app_load = app.clone();
    let app_title = app.clone();
    let mut builder = tauri::WebviewWindowBuilder::new(
        &app,
        SOCCER_CAPTURE_LABEL,
        tauri::WebviewUrl::External(url),
    )
    .title("Finding stream - VertexTV")
    .inner_size(854.0, 480.0)
    .min_inner_size(480.0, 270.0)
    .center()
    .focused(false)
    .background_color(tauri::window::Color(0, 0, 0, 255))
    .additional_browser_args(SOCCER_PLAYER_BROWSER_ARGS)
    .initialization_script_for_all_frames(CAPTURE_SCRIPT)
    .on_navigation(move |url| {
        let allowed = soccer_navigation_allowed(url);
        if url.as_str() != "about:blank" {
            emit_soccer_diag(
                &app_nav,
                "capture",
                &diag_host(url),
                if allowed {
                    "loading match page"
                } else {
                    "navigation blocked by policy"
                },
            );
        }
        allowed
    })
    .on_new_window(move |url, _features| match soccer_popup_decision(&url) {
        SoccerPopup::AllowBlank => {
            emit_soccer_diag(&app_popup, "capture", "about", "blank popup allowed");
            tauri::webview::NewWindowResponse::Allow
        }
        SoccerPopup::NavigateSameWindow => {
            emit_soccer_diag(
                &app_popup,
                "capture",
                &diag_host(&url),
                "popup redirected into capture window",
            );
            if let Some(window) = app_popup.get_webview_window(SOCCER_CAPTURE_LABEL) {
                let _ = window.navigate(url);
            }
            tauri::webview::NewWindowResponse::Deny
        }
        SoccerPopup::Deny => {
            emit_soccer_diag(&app_popup, "capture", &diag_host(&url), "popup blocked");
            tauri::webview::NewWindowResponse::Deny
        }
    })
    .on_page_load(move |_webview, payload| {
        if payload.url().as_str() == "about:blank" {
            return;
        }
        let detail = match payload.event() {
            tauri::webview::PageLoadEvent::Started => "loading match page",
            tauri::webview::PageLoadEvent::Finished => {
                "match page loaded, waiting for stream (tap play if it shows)"
            }
        };
        emit_soccer_diag(&app_load, "capture", &diag_host(payload.url()), detail);
    })
    .on_document_title_changed(move |webview, title| {
        handle_capture_title(&app_title, &title, |script| {
            let _ = webview.eval(script);
        });
    })
    .on_permission_request(|_webview, kind| {
        use tauri::webview::{PermissionKind, PermissionResponse};
        match kind {
            PermissionKind::MediaKeySystemAccess | PermissionKind::PointerLock => {
                PermissionResponse::Allow
            }
            _ => PermissionResponse::Deny,
        }
    });
    if let Some(dir) = data_dir {
        builder = builder.data_directory(dir);
    }
    let window = builder
        .build()
        .map_err(|_| "could not open the stream capture helper".to_string())?;
    SOCCER_CAPTURE_CLOSING.store(false, std::sync::atomic::Ordering::SeqCst);
    window.on_window_event(move |event| match event {
        tauri::WindowEvent::CloseRequested { .. } => {
            SOCCER_CAPTURE_CLOSING.store(true, std::sync::atomic::Ordering::SeqCst);
            capture_session().lock().unwrap().helper_closed = true;
        }
        tauri::WindowEvent::Destroyed => {
            SOCCER_CAPTURE_CLOSING.store(false, std::sync::atomic::Ordering::SeqCst);
            capture_session().lock().unwrap().helper_closed = true;
        }
        _ => {}
    });
    Ok(())
}

/// Reposition/resize the capture panel (window resize, sidebar
/// collapse). A no-op when the helper is the fallback window or
/// not created yet.
#[tauri::command]
pub async fn soccer_capture_set_bounds(
    app: tauri::AppHandle,
    x: f64,
    y: f64,
    width: f64,
    height: f64,
) -> Result<(), String> {
    let (x, y, width, height) = soccer_site_bounds(x, y, width, height)?;
    tauri::async_runtime::spawn_blocking(move || {
        let _guard = soccer_capture_lock().lock().unwrap();
        if app.get_webview_window(SOCCER_CAPTURE_LABEL).is_none() {
            if let Some(webview) = app.get_webview(SOCCER_CAPTURE_LABEL) {
                let _ = webview.set_position(tauri::LogicalPosition::new(x, y));
                let _ = webview.set_size(tauri::LogicalSize::new(width, height));
            }
        }
    })
    .await
    .map_err(|_| "could not resize the stream capture panel".to_string())
}

/// Run one capture: the visible helper loads the embed,
/// candidates are validated as they arrive (retried, with
/// referer variants, full browser headers and host-matched
/// session cookies), nested frame/worker pages are resolved
/// directly, first good manifest wins. Bounded by
/// CAPTURE_TIMEOUT_SECS; supersede/close bail out fast. Stage
/// diagnostics carry candidate/rejected counts and the last
/// rejection reason class — never URLs.
async fn capture_soccer_stream(
    app: &tauri::AppHandle,
    client: &reqwest::Client,
    embed: &url::Url,
    bounds: Option<(f64, f64, f64, f64)>,
) -> Result<
    (
        String,
        std::collections::HashMap<String, String>,
        crate::hls::StreamKind,
    ),
    String,
> {
    let generation = begin_capture();
    emit_soccer_diag(
        app,
        "capture",
        &diag_host(embed),
        "opening stream capture (finding stream, up to 45s)",
    );
    let app_open = app.clone();
    let embed_open = embed.clone();
    let opened = tauri::async_runtime::spawn_blocking(move || {
        open_capture_helper_blocking(app_open, embed_open, bounds)
    })
    .await
    .map_err(|_| "could not open the stream capture helper".to_string())
    .and_then(|r| r);
    if let Err(e) = opened {
        end_capture(generation);
        return Err(e);
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(CAPTURE_TIMEOUT_SECS);
    // candidate -> (attempts, next attempt time)
    let mut attempts: std::collections::HashMap<String, (u32, std::time::Instant)> =
        std::collections::HashMap::new();
    let mut tried_frames: HashSet<String> = HashSet::new();
    let mut rejected = 0usize;
    let mut last_reason = String::new();
    let mut last_stage = std::time::Instant::now();
    let result = loop {
        if !capture_is_current(generation) {
            break Err("stream capture was superseded".to_string());
        }
        let (candidates, frames, cookies, helper_closed) = {
            let session = capture_session().lock().unwrap();
            (
                session.candidates.clone(),
                session.frames.clone(),
                session.cookies.clone(),
                session.helper_closed,
            )
        };
        // Strict manifest shapes before weak ones, arrival order
        // within each class.
        let mut ordered = candidates.clone();
        ordered.sort_by_key(|(u, _)| u8::from(stream_kind_of(u).is_none()));
        let mut found = None;
        for (candidate, page) in &ordered {
            let (count, next_at) = attempts
                .get(candidate)
                .copied()
                .unwrap_or((0, std::time::Instant::now()));
            if count >= CAPTURE_CANDIDATE_ATTEMPTS || std::time::Instant::now() < next_at {
                continue;
            }
            let Some(kind) = stream_kind_of(candidate).or_else(|| weak_stream_kind_of(candidate))
            else {
                continue;
            };
            attempts.insert(
                candidate.clone(),
                (
                    count + 1,
                    std::time::Instant::now() + std::time::Duration::from_secs(4),
                ),
            );
            // Referer variants: the frame that requested the
            // manifest, then the embed page, then none (some
            // CDNs refuse a foreign referer outright).
            let mut reason = String::new();
            for referer in [page.as_str(), embed.as_str(), ""] {
                let mut headers = stream_headers(referer);
                if let Some(cookie) = cookie_for_host(&cookies, candidate) {
                    headers.insert("Cookie".to_string(), cookie);
                }
                match manifest_check(client, candidate, &headers, &kind, 6).await {
                    Ok(()) => {
                        found = Some((candidate.clone(), headers, kind.clone()));
                        break;
                    }
                    Err(r) => reason = r,
                }
                if !capture_is_current(generation) {
                    break;
                }
            }
            if found.is_some() {
                break;
            }
            if count + 1 >= CAPTURE_CANDIDATE_ATTEMPTS {
                rejected += 1;
                last_reason = reason.clone();
                emit_soccer_diag(
                    app,
                    "capture",
                    &url::Url::parse(candidate)
                        .map(|u| diag_host(&u))
                        .unwrap_or_default(),
                    &format!(
                        "candidate rejected ({reason}); {} found, {rejected} rejected",
                        candidates.len()
                    ),
                );
            } else if !reason.is_empty() {
                last_reason = reason;
            }
        }
        if let Some(found) = found {
            emit_soccer_diag(
                app,
                "capture",
                &url::Url::parse(&found.0)
                    .map(|u| diag_host(&u))
                    .unwrap_or_default(),
                "stream captured for the VertexTV player",
            );
            break Ok(found);
        }
        // Nested player frame / worker page: resolve it directly
        // (one per pass, bounded) — hooks may not reach inside a
        // cross-origin frame, and a worker's manifest fetch is
        // invisible to main-thread hooks.
        if let Some(frame) = frames.iter().find(|f| !tried_frames.contains(*f)) {
            let frame = frame.clone();
            tried_frames.insert(frame.clone());
            let resolved = tokio::time::timeout(
                std::time::Duration::from_secs(8),
                resolve_embed_page(client, &frame, embed.as_str(), 1),
            )
            .await;
            if let Ok(Ok(found)) = resolved {
                emit_soccer_diag(
                    app,
                    "capture",
                    &url::Url::parse(&found.0)
                        .map(|u| diag_host(&u))
                        .unwrap_or_default(),
                    "stream captured from nested player frame",
                );
                break Ok(found);
            }
            if !capture_is_current(generation) {
                break Err("stream capture was superseded".to_string());
            }
        }
        if helper_closed {
            break Err("the stream capture helper was closed".to_string());
        }
        if std::time::Instant::now() >= deadline {
            emit_soccer_diag(
                app,
                "capture",
                &diag_host(embed),
                &format!(
                    "no stream found in 45s ({} candidates, {rejected} rejected{})",
                    candidates.len(),
                    if last_reason.is_empty() {
                        String::new()
                    } else {
                        format!(", last: {last_reason}")
                    }
                ),
            );
            break Err("no stream could be captured from the match embed".to_string());
        }
        if last_stage.elapsed() >= std::time::Duration::from_secs(5) {
            last_stage = std::time::Instant::now();
            let left = deadline
                .saturating_duration_since(std::time::Instant::now())
                .as_secs();
            emit_soccer_diag(
                app,
                "capture",
                &diag_host(embed),
                &format!(
                    "finding stream: waiting for player ({} candidates, {rejected} rejected{}, {left}s left; tap play if it shows)",
                    candidates.len(),
                    if last_reason.is_empty() {
                        String::new()
                    } else {
                        format!(", last: {last_reason}")
                    }
                ),
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(250)).await;
    };
    // Only the current session owns the helper; a superseded one
    // leaves it to its successor.
    if capture_is_current(generation) {
        end_capture(generation);
        destroy_soccer_capture(app);
    }
    result
}

/// Play in the app's own player: resolve the match embed to a
/// stream and register it with the loopback proxy. Path 1 is the
/// direct resolver (bounded, so a slow embed cannot stall the
/// click); path 2 is runtime capture in the visible helper
/// panel (bounds measured by the frontend; a small visible
/// window when absent). Fresh on every call (the player
/// re-resolves through here too); on total failure the frontend
/// falls back to the player window. A new call supersedes any
/// capture still running.
#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn resolve_soccer_stream(
    app: tauri::AppHandle,
    state: State<'_, crate::AppState>,
    embed_url: String,
    title: String,
    x: Option<f64>,
    y: Option<f64>,
    width: Option<f64>,
    height: Option<f64>,
) -> Result<crate::resolve::ResolveResult, String> {
    let url = validated_embed_url(&embed_url)?;
    cancel_soccer_capture(&app);
    let bounds = match (x, y, width, height) {
        (Some(x), Some(y), Some(width), Some(height)) => {
            soccer_site_bounds(x, y, width, height).ok()
        }
        _ => None,
    };
    let client = state.proxy.client();
    emit_soccer_diag(&app, "capture", &diag_host(&url), "checking direct stream");
    let direct = tokio::time::timeout(
        std::time::Duration::from_secs(6),
        resolve_embed_page(&client, url.as_str(), SOCCER_PAGE_URL, 0),
    )
    .await;
    let (stream_url, headers, kind) = match direct {
        Ok(Ok(found)) => found,
        _ => {
            emit_soccer_diag(
                &app,
                "capture",
                &diag_host(&url),
                "direct stream unavailable, capturing from match page",
            );
            capture_soccer_stream(&app, &client, &url, bounds).await?
        }
    };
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
    fn player_navigation_policy() {
        let ok = |u: &str| soccer_navigation_allowed(&url::Url::parse(u).unwrap());
        assert!(ok("https://beststreameast.xyz/match/a-vs-b/123/"));
        // Player/CDN/Cloudflare redirect hosts are not enumerable
        // from the VM (embed 403s here), so any HTTPS host may be
        // navigated to top-level; popups stay denied.
        assert!(ok("https://player.example.net/embed/1"));
        assert!(ok("about:blank"));
        // http redirect + page-created blob pages are allowed in
        // this IPC-less window; denying them was a blank page.
        assert!(ok("http://beststreameast.xyz/match/a-vs-b/123/"));
        assert!(ok("blob:https://beststreameast.xyz/abc"));
        assert!(!ok("data:text/html,hi"));
        assert!(!ok("javascript:alert(1)"));
        assert!(!ok("file:///etc/passwd"));
        assert!(!ok("tauri://localhost/index.html"));
    }

    #[test]
    fn popup_policy_allows_blank_and_embed_only() {
        let decide = |u: &str| soccer_popup_decision(&url::Url::parse(u).unwrap());
        assert_eq!(decide("about:blank"), SoccerPopup::AllowBlank);
        assert_eq!(
            decide("https://beststreameast.xyz/match/a-vs-b/123/"),
            SoccerPopup::NavigateSameWindow
        );
        assert_eq!(
            decide("https://player.beststreameast.xyz/embed/1"),
            SoccerPopup::NavigateSameWindow
        );
        assert_eq!(
            decide("https://streamking.cx/categories/soccer/"),
            SoccerPopup::NavigateSameWindow
        );
        assert_eq!(decide("https://ads.example.net/pop"), SoccerPopup::Deny);
        assert_eq!(
            decide("https://beststreameast.xyz.evil.com/pop"),
            SoccerPopup::Deny
        );
        assert_eq!(
            decide("http://beststreameast.xyz/match/a/1/"),
            SoccerPopup::Deny
        );
    }

    #[test]
    fn soccer_site_bounds_are_validated() {
        assert!(soccer_site_bounds(268.0, 150.0, 900.0, 600.0).is_ok());
        assert!(soccer_site_bounds(0.0, 54.0, 50.0, 50.0).is_ok());
        assert!(soccer_site_bounds(-1.0, 0.0, 900.0, 600.0).is_err());
        assert!(soccer_site_bounds(0.0, 0.0, 10.0, 600.0).is_err());
        assert!(soccer_site_bounds(0.0, 0.0, 900.0, f64::NAN).is_err());
        assert!(soccer_site_bounds(0.0, 0.0, f64::INFINITY, 600.0).is_err());
        assert!(soccer_site_bounds(0.0, 0.0, 20000.0, 600.0).is_err());
    }

    #[test]
    fn weak_and_relative_stream_candidates() {
        // Weak shape (marker not the extension) after strict ones.
        let html = "https://cdn.example.net/live/abc/m3u8?tok=1 https://cdn.example.net/a.m3u8";
        let got = extract_stream_candidates(html);
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got[0].ends_with("/a.m3u8"), "strict candidate first");
        assert!(weak_stream_kind_of(&got[1]).is_some());
        // Relative + protocol-relative references resolve.
        let html =
            r#"<script>var a="/live/x.m3u8?tok=9";var b="//cdn.example.net/y.m3u8";</script>"#;
        let got = extract_relative_stream_candidates(html, "https://beststreameast.xyz/match/a/1/");
        assert_eq!(got.len(), 2, "{got:?}");
        assert!(got
            .iter()
            .any(|u| u.contains("beststreameast.xyz/live/x.m3u8?tok=9")));
        assert!(got.iter().any(|u| u.contains("cdn.example.net/y.m3u8")));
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

    #[test]
    fn capture_title_decodes_and_validates() {
        use base64::Engine as _;
        let encode = |u: &str, p: &str| {
            let json = serde_json::json!({ "u": u, "p": p }).to_string();
            format!(
                "VTXCAP:{}",
                base64::engine::general_purpose::STANDARD.encode(json.as_bytes())
            )
        };
        let ok = encode(
            "https://cdn.example.net/live/a.m3u8?tok=1",
            "https://player.example.net/embed/1",
        );
        let (candidate, page) = decode_capture_title(&ok).expect("valid report");
        assert!(candidate.ends_with("/a.m3u8?tok=1"));
        assert!(page.contains("player.example.net"));
        // Weak manifest shape is accepted (sniff decides).
        assert!(decode_capture_title(&encode(
            "https://cdn.example.net/live/abc/m3u8?tok=1",
            "https://beststreameast.xyz/match/a/1/",
        ))
        .is_some());
        // http candidates upgrade to HTTPS; http reporting pages
        // are accepted as referer.
        let (upgraded, _) = decode_capture_title(&encode(
            "http://cdn.example.net/a.m3u8",
            "http://player.example.net/",
        ))
        .expect("http candidate upgrades");
        assert_eq!(upgraded, "https://cdn.example.net/a.m3u8");
        // Rejected: private host, credentials, non-manifest,
        // bad page, garbage payload, missing prefix, oversized.
        for bad in [
            encode("https://127.0.0.1/a.m3u8", "https://player.example.net/"),
            encode(
                "https://user:pass@cdn.example.net/a.m3u8",
                "https://player.example.net/",
            ),
            encode(
                "https://cdn.example.net/a.mp4",
                "https://player.example.net/",
            ),
            encode("https://cdn.example.net/a.m3u8", "https://localhost/"),
            "VTXCAP:not-base64!!".to_string(),
            "VTXCAP:".to_string(),
            format!("VTXCAP:{}", "A".repeat(9000)),
            "playing videos=1".to_string(),
        ] {
            assert!(decode_capture_title(&bad).is_none(), "{bad:.60}");
        }
    }

    #[test]
    fn capture_session_supersede_and_dedupe() {
        // No active session: candidates are dropped.
        {
            let mut session = capture_session().lock().unwrap();
            session.active = false;
            session.candidates.clear();
        }
        assert!(!note_capture_candidate(
            "https://cdn.example.net/a.m3u8".to_string(),
            "https://player.example.net/".to_string(),
        ));
        let gen = begin_capture();
        assert!(capture_is_current(gen));
        assert!(note_capture_candidate(
            "https://cdn.example.net/a.m3u8".to_string(),
            "https://player.example.net/".to_string(),
        ));
        assert!(!note_capture_candidate(
            "https://cdn.example.net/a.m3u8".to_string(),
            "https://player.example.net/".to_string(),
        ));
        // A newer capture supersedes: old generation is stale and
        // its candidate list is gone.
        let gen2 = begin_capture();
        assert!(!capture_is_current(gen));
        assert!(capture_is_current(gen2));
        assert!(capture_session().lock().unwrap().candidates.is_empty());
        end_capture(gen2);
        assert!(!capture_is_current(gen2));
    }
    #[test]
    fn capture_report_frame_cookie_state_and_cookie_matching() {
        use base64::Engine as _;
        let encode = |v: serde_json::Value| {
            format!(
                "VTXCAP:{}",
                base64::engine::general_purpose::STANDARD.encode(v.to_string().as_bytes())
            )
        };
        // Nested frame + worker pages.
        match decode_capture_report(&encode(serde_json::json!({
            "t": "f", "id": 7,
            "u": "https://player.example.net/embed/9",
            "p": "https://beststreameast.xyz/match/a/1/",
        }))) {
            Some(CaptureReport::Frame { id, url, .. }) => {
                assert_eq!(id, 7);
                assert!(url.contains("player.example.net"));
            }
            other => panic!("frame report: {other:?}"),
        }
        assert!(decode_capture_report(&encode(serde_json::json!({
            "t": "f", "id": 7, "u": "https://127.0.0.1/embed",
            "p": "https://beststreameast.xyz/match/a/1/",
        })))
        .is_none());
        // Cookie keyed by reporting host; control chars refused.
        match decode_capture_report(&encode(serde_json::json!({
            "t": "k", "id": 8, "u": "https://player.example.net/embed/9",
            "p": "https://player.example.net/embed/9", "c": "session=abc",
        }))) {
            Some(CaptureReport::Cookie { host, cookie, .. }) => {
                assert_eq!(host, "player.example.net");
                assert_eq!(cookie, "session=abc");
            }
            other => panic!("cookie report: {other:?}"),
        }
        assert!(decode_capture_report(&encode(serde_json::json!({
            "t": "k", "id": 8, "u": "https://player.example.net/",
            "p": "https://player.example.net/", "c": "a=b\r\nInjected: x",
        })))
        .is_none());
        // State detail sanitized.
        match decode_capture_report(&encode(serde_json::json!({
            "t": "s", "id": 0, "u": "https://player.example.net/",
            "p": "https://player.example.net/",
            "d": "playing videos=1\nframes=2",
        }))) {
            Some(CaptureReport::State { detail }) => {
                assert_eq!(detail, "playing videos=1 frames=2");
            }
            other => panic!("state report: {other:?}"),
        }
        // Cookie applies exact-host and parent-domain only.
        let cookies = vec![("example.net".to_string(), "session=abc".to_string())];
        assert_eq!(
            cookie_for_host(&cookies, "https://example.net/a.m3u8").as_deref(),
            Some("session=abc")
        );
        assert_eq!(
            cookie_for_host(&cookies, "https://cdn.example.net/a.m3u8").as_deref(),
            Some("session=abc")
        );
        assert!(cookie_for_host(&cookies, "https://example.net.evil.com/a.m3u8").is_none());
        assert!(cookie_for_host(&cookies, "https://other.net/a.m3u8").is_none());
        let sub = vec![("cdn.example.net".to_string(), "s=1".to_string())];
        assert!(cookie_for_host(&sub, "https://example.net/a.m3u8").is_none());
    }

    #[test]
    fn manifest_rejection_reason_classes() {
        use crate::hls::StreamKind;
        assert!(
            classify_manifest_response(200, "#EXTM3U\n#EXT-X-VERSION:3", &StreamKind::Hls).is_ok()
        );
        assert!(classify_manifest_response(200, "\u{feff}  #EXTM3U", &StreamKind::Hls).is_ok());
        assert_eq!(
            classify_manifest_response(403, "forbidden", &StreamKind::Hls).unwrap_err(),
            "manifest_http_403"
        );
        assert_eq!(
            classify_manifest_response(404, "", &StreamKind::Hls).unwrap_err(),
            "manifest_http_404"
        );
        assert_eq!(
            classify_manifest_response(200, "<html>player</html>", &StreamKind::Hls).unwrap_err(),
            "manifest_not_manifest"
        );
        assert!(classify_manifest_response(200, "<MPD></MPD>", &StreamKind::Dash).is_ok());
        assert_eq!(
            classify_manifest_response(200, "#EXTM3U", &StreamKind::Dash).unwrap_err(),
            "manifest_not_manifest"
        );
        // Weak shapes: marker anywhere in path/query.
        assert!(
            weak_stream_kind_of("https://cdn.example.net/live/a.m3u8/playlist?tok=1").is_some()
        );
        assert!(weak_stream_kind_of("https://cdn.example.net/hls.m3u8.js").is_some());
        assert!(weak_stream_kind_of("https://cdn.example.net/play?file=x.mpd").is_some());
        assert!(weak_stream_kind_of("https://cdn.example.net/poster.jpg").is_none());
    }
}
