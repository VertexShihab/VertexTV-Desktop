//! Soccer Streams (streamking.cx category page -> native list +
//! in-app embed player).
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
//! Playback is the embed page itself in an iframe (frontend side);
//! no direct stream URL is resolved or extracted here. Embed
//! references are accepted only over HTTPS from the expected embed
//! host, so a changed or injected page cannot point the in-app
//! player at an arbitrary site — it fails visibly instead.
//!
//! Errors never include a URL: a status code or a plain reason is
//! all the frontend (and any log) ever sees.

use serde::Serialize;
use std::collections::HashSet;
use tauri::State;

/// Category page fetched for the match list (structure verified
/// live 2026-12-06: ~128 cards, featured + more + a few ended).
const SOCCER_PAGE_URL: &str = "https://streamking.cx/categories/soccer/";
/// The only host whose embed pages the in-app player will frame.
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
    /// Embed page reference for the in-app iframe player.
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
}
