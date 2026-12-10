//! ESPN scores (Scores page football data, source-independent).
//!
//! `GET https://site.api.espn.com/apis/site/v2/sports/soccer/{league}/scoreboard?dates=YYYYMMDD`
//! is an open JSON endpoint (no key, no signing). Probe 2026-12-10
//! (VM): HTTP 200 for every curated slug below, events carry
//! status.displayClock (live minute), team logos and abbreviations.
//! FotMob's equivalent endpoint is gated behind a signed token
//! (HTTP 401, see fotmob.rs) which we do not forge, so ESPN is the
//! primary football scores source. Fallback order (user
//! 2026-12-10): today = ESPN fresh -> Vertex scores feed ->
//! cached ESPN only as last resort; other dates = ESPN fresh ->
//! that date's cache (Vertex feed is today-only). The frontend
//! drives that order via `allow_cache` + `get_espn_scores_cached`.
//! Cricket keeps the existing Vertex feed.
//!
//! Normalized Rust-side into the API-Sports scores shape the
//! frontend already renders (teams/goals/league/status/kickoff),
//! plus logo + shortName (abbreviation) for the Watch join.

use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::Arc;
use tauri::State;
use tokio::sync::Semaphore;

/// Curated leagues matching what the sources actually stream,
/// in display priority order: (slug, display name, country).
/// All verified HTTP 200 on 2026-12-10; `ban.1` does not exist
/// on ESPN (400) and `uefa.conference` is `uefa.europa.conf`.
const LEAGUES: &[(&str, &str, &str)] = &[
    ("uefa.champions", "Champions League", "Europe"),
    ("eng.1", "Premier League", "England"),
    ("esp.1", "La Liga", "Spain"),
    ("ita.1", "Serie A", "Italy"),
    ("ger.1", "Bundesliga", "Germany"),
    ("fra.1", "Ligue 1", "France"),
    ("uefa.europa", "Europa League", "Europe"),
    ("uefa.europa.conf", "Conference League", "Europe"),
    ("eng.fa", "FA Cup", "England"),
    ("eng.league_cup", "Carabao Cup", "England"),
    ("esp.copa_del_rey", "Copa del Rey", "Spain"),
    ("ita.coppa_italia", "Coppa Italia", "Italy"),
    ("ger.dfb_pokal", "DFB Pokal", "Germany"),
    ("fra.coupe_de_france", "Coupe de France", "France"),
    ("ned.1", "Eredivisie", "Netherlands"),
    ("por.1", "Primeira Liga", "Portugal"),
    ("tur.1", "Super Lig", "Turkey"),
    ("sco.1", "Scottish Premiership", "Scotland"),
    ("eng.2", "Championship", "England"),
    ("esp.2", "La Liga 2", "Spain"),
    ("ind.1", "Indian Super League", "India"),
    ("afc.champions", "AFC Champions League", "Asia"),
    ("afc.cup", "AFC Cup", "Asia"),
    ("fifa.world", "World Cup", "World"),
    ("uefa.euro", "Euro", "Europe"),
    ("uefa.nations", "Nations League", "Europe"),
    ("conmebol.america", "Copa America", "South America"),
    (
        "conmebol.libertadores",
        "Copa Libertadores",
        "South America",
    ),
    ("fifa.worldq.uefa", "World Cup Qualifying UEFA", "Europe"),
    ("fifa.worldq.afc", "World Cup Qualifying AFC", "Asia"),
    (
        "fifa.worldq.conmebol",
        "World Cup Qualifying CONMEBOL",
        "South America",
    ),
    ("mex.1", "Liga MX", "Mexico"),
    ("usa.1", "MLS", "USA"),
    ("bra.1", "Brasileirao", "Brazil"),
    ("arg.1", "Liga Profesional", "Argentina"),
];

fn valid_date(date: &str) -> bool {
    date.len() == 8 && date.chars().all(|c| c.is_ascii_digit())
}

fn cache_file(date: &str) -> String {
    format!("espn_scores_{date}.json")
}

fn read_cache(dir: &std::path::Path, date: &str) -> Option<Vec<Value>> {
    let text = std::fs::read_to_string(dir.join(cache_file(date))).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    match v {
        Value::Array(a) if !a.is_empty() => Some(a),
        _ => None,
    }
}

fn write_cache(dir: &std::path::Path, date: &str, data: &[Value]) {
    if data.is_empty() || std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let tmp = dir.join(format!("{}.tmp", cache_file(date)));
    if std::fs::write(&tmp, Value::Array(data.to_vec()).to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join(cache_file(date)));
    }
}

fn team(c: &Value) -> Value {
    let t = c.get("team").cloned().unwrap_or_else(|| json!({}));
    json!({
        "name": t.get("displayName").and_then(|x| x.as_str()).unwrap_or(""),
        "shortName": t.get("abbreviation").and_then(|x| x.as_str()).unwrap_or(""),
        "altName": t.get("shortDisplayName").and_then(|x| x.as_str()).unwrap_or(""),
        "logo": t.get("logo").and_then(|x| x.as_str()).unwrap_or(""),
    })
}

fn goal(c: &Value, started: bool) -> Value {
    if !started {
        return Value::Null;
    }
    match c
        .get("score")
        .and_then(|x| x.as_str())
        .and_then(|s| s.parse::<i64>().ok())
    {
        Some(n) => json!(n),
        None => Value::Null,
    }
}

/// ESPN status -> API-Sports-ish {short,long,elapsed} the Scores
/// UI already classifies (live minute / HT / FT / NS + kickoff).
fn status(comp: &Value) -> (Value, bool) {
    let st = comp.get("status").cloned().unwrap_or_else(|| json!({}));
    let ty = st.get("type").cloned().unwrap_or_else(|| json!({}));
    let name = ty.get("name").and_then(|x| x.as_str()).unwrap_or("");
    let state = ty.get("state").and_then(|x| x.as_str()).unwrap_or("");
    let clock = st
        .get("displayClock")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    // "67'" -> 67, "45+2'" -> 47, "90+4'" -> 94.
    let elapsed: Option<i64> = {
        let base = clock.trim_end_matches('\'');
        let mut parts = base.split('+');
        match (
            parts.next().and_then(|s| s.trim().parse::<i64>().ok()),
            parts.next().and_then(|s| s.trim().parse::<i64>().ok()),
        ) {
            (Some(b), Some(a)) => Some(b + a),
            (Some(b), None) if b > 0 => Some(b),
            _ => None,
        }
    };
    let period = comp
        .get("status")
        .and_then(|s| s.get("period"))
        .and_then(|x| x.as_i64())
        .unwrap_or(0);
    let (short, long, el, started) = if name.contains("POSTPONED") {
        ("PST", "Postponed".to_string(), None, false)
    } else if name.contains("CANCELED") || name.contains("CANCELLED") {
        ("CANC", "Cancelled".to_string(), None, false)
    } else if name.contains("HALFTIME") {
        ("HT", "Halftime".to_string(), Some(45), true)
    } else if state == "post"
        || ty
            .get("completed")
            .and_then(|x| x.as_bool())
            .unwrap_or(false)
    {
        let short = if name.contains("PENALT") {
            "PEN"
        } else if name.contains("EXTRA") || name.contains("AET") {
            "AET"
        } else {
            "FT"
        };
        (short, "Match Finished".to_string(), None, true)
    } else if state == "in" {
        let half = if period >= 2 || elapsed.unwrap_or(0) > 45 {
            "2H"
        } else {
            "1H"
        };
        (
            half,
            if clock.is_empty() {
                "Live".to_string()
            } else {
                clock
            },
            elapsed,
            true,
        )
    } else {
        ("NS", "Not Started".to_string(), None, false)
    };
    (
        json!({ "short": short, "long": long, "elapsed": el }),
        started,
    )
}

/// Normalize one ESPN scoreboard payload for a curated league.
pub fn normalize(payload: &Value, slug: &str, lname: &str, country: &str) -> Vec<Value> {
    let mut out = Vec::new();
    let events = payload
        .get("events")
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default();
    for e in &events {
        let comp = e
            .get("competitions")
            .and_then(|x| x.as_array())
            .and_then(|a| a.first())
            .cloned()
            .unwrap_or_else(|| json!({}));
        let competitors = comp
            .get("competitors")
            .and_then(|x| x.as_array())
            .cloned()
            .unwrap_or_default();
        let home = competitors
            .iter()
            .find(|c| c.get("homeAway").and_then(|x| x.as_str()) == Some("home"))
            .or_else(|| competitors.first());
        let away = competitors
            .iter()
            .find(|c| c.get("homeAway").and_then(|x| x.as_str()) == Some("away"))
            .or_else(|| competitors.get(1));
        let (Some(home), Some(away)) = (home, away) else {
            continue;
        };
        let (status, started) = status(&comp);
        out.push(json!({
            "teams": { "home": team(home), "away": team(away) },
            "goals": { "home": goal(home, started), "away": goal(away, started) },
            "league": { "name": lname, "country": country, "round": "" },
            "leagueSlug": slug,
            "status": status,
            "kickoff": e.get("date").and_then(|x| x.as_str()).unwrap_or(""),
            "espnId": e.get("id").cloned().unwrap_or(Value::Null),
        }));
    }
    out
}

/// Last-good cached ESPN rows for a date, no network. The
/// frontend asks for these only after ESPN fresh AND the Vertex
/// scores feed have both failed (today), so stale ESPN never
/// shadows live Vertex scores.
#[tauri::command]
pub fn get_espn_scores_cached(
    state: State<'_, crate::AppState>,
    date: String,
) -> Result<Value, String> {
    let date = date.trim().to_string();
    if !valid_date(&date) {
        return Err("invalid date (expected YYYYMMDD)".to_string());
    }
    match read_cache(&state.cache_dir, &date) {
        Some(cached) => Ok(Value::Array(cached)),
        None => Err("no cached ESPN scores for that date".to_string()),
    }
}

#[tauri::command]
pub async fn get_espn_scores(
    state: State<'_, crate::AppState>,
    date: String,
    allow_cache: Option<bool>,
) -> Result<Value, String> {
    // allow_cache=false (today): fresh only — on total failure
    // error out so the frontend shows Vertex scores next, not
    // stale cached ESPN. Default true keeps other dates on
    // fresh -> that date's cache.
    let allow_cache = allow_cache.unwrap_or(true);
    let date = date.trim().to_string();
    if !valid_date(&date) {
        return Err("invalid date (expected YYYYMMDD)".to_string());
    }
    let client = state.api.client();
    // Parallel per-league fetch, throttled to 8 in flight so a
    // 45s visible-page poll never bursts ESPN.
    let sem = Arc::new(Semaphore::new(8));
    let mut set = tokio::task::JoinSet::new();
    for (idx, (slug, lname, country)) in LEAGUES.iter().enumerate() {
        let (client, sem, date) = (client.clone(), Arc::clone(&sem), date.clone());
        let (slug, lname, country) = (*slug, *lname, *country);
        set.spawn(async move {
            let _permit = sem.acquire_owned().await.ok();
            let url = format!(
                "https://site.api.espn.com/apis/site/v2/sports/soccer/{slug}/scoreboard?dates={date}"
            );
            let fetched = async {
                let resp = client.get(&url)
                    .header("Accept", "application/json")
                    .timeout(std::time::Duration::from_secs(10))
                    .send().await
                    .map_err(|e| crate::net::reqwest_error_detail(&e))?;
                if !resp.status().is_success() {
                    return Err(format!("ESPN HTTP {}", resp.status()));
                }
                let payload: Value = resp.json().await
                    .map_err(|e| crate::net::reqwest_error_detail(&e))?;
                Ok::<Vec<Value>, String>(normalize(&payload, slug, lname, country))
            }.await;
            (idx, slug, fetched)
        });
    }
    let mut by_league: Vec<Option<Vec<Value>>> = vec![None; LEAGUES.len()];
    let mut ok_leagues: HashSet<&str> = HashSet::new();
    let mut last_err = String::new();
    while let Some(joined) = set.join_next().await {
        if let Ok((idx, slug, fetched)) = joined {
            match fetched {
                Ok(rows) => {
                    ok_leagues.insert(slug);
                    by_league[idx] = Some(rows);
                }
                Err(e) => last_err = e,
            }
        }
    }
    if ok_leagues.is_empty() {
        // Every league failed. With cache allowed (other dates)
        // serve last-good; fresh-only (today) errors so the
        // frontend falls back to Vertex scores before cache.
        if allow_cache {
            if let Some(cached) = read_cache(&state.cache_dir, &date) {
                return Ok(Value::Array(cached));
            }
        }
        return Err(if last_err.is_empty() {
            "ESPN scores unavailable".to_string()
        } else {
            format!("ESPN request failed: {last_err}")
        });
    }
    let mut out: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    for rows in by_league.into_iter().flatten() {
        for row in rows {
            let id = row.get("espnId").map(|v| v.to_string()).unwrap_or_default();
            if id.is_empty() || seen.insert(id) {
                out.push(row);
            }
        }
    }
    // Partial failure: keep last-good rows for leagues that failed
    // this cycle instead of dropping their matches from the page.
    // Fresh-only mode skips this too — no cached rows at all
    // until the Vertex fallback has had its turn.
    if allow_cache && ok_leagues.len() < LEAGUES.len() {
        if let Some(cached) = read_cache(&state.cache_dir, &date) {
            for row in cached {
                let slug = row.get("leagueSlug").and_then(|x| x.as_str()).unwrap_or("");
                if !ok_leagues.contains(slug) {
                    out.push(row);
                }
            }
        }
    }
    if !out.is_empty() {
        write_cache(&state.cache_dir, &date, &out);
    }
    Ok(Value::Array(out))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn payload(state: &str, name: &str, clock: &str, period: i64) -> Value {
        json!({ "events": [{
            "id": "401879206", "date": "2026-12-10T20:00Z",
            "competitions": [{
                "status": { "displayClock": clock, "period": period,
                    "type": { "name": name, "state": state,
                              "completed": state == "post" } },
                "competitors": [
                    { "homeAway": "home", "score": "2",
                      "team": { "displayName": "Real Madrid", "abbreviation": "RMA",
                                "shortDisplayName": "Real Madrid",
                                "logo": "https://a.espncdn.com/i/teamlogos/soccer/500/86.png" } },
                    { "homeAway": "away", "score": "1",
                      "team": { "displayName": "Arsenal", "abbreviation": "ARS",
                                "shortDisplayName": "Arsenal", "logo": "" } }
                ]
            }]
        }]})
    }

    #[test]
    fn normalizes_live_ht_ft_ns() {
        let live = normalize(
            &payload("in", "STATUS_IN_PROGRESS", "67'", 2),
            "uefa.champions",
            "Champions League",
            "Europe",
        );
        assert_eq!(live.len(), 1);
        assert_eq!(live[0]["status"]["short"], "2H");
        assert_eq!(live[0]["status"]["elapsed"], 67);
        assert_eq!(live[0]["goals"]["home"], 2);
        assert_eq!(live[0]["teams"]["home"]["shortName"], "RMA");
        assert!(live[0]["teams"]["home"]["logo"]
            .as_str()
            .unwrap()
            .contains("espncdn"));
        assert_eq!(live[0]["kickoff"], "2026-12-10T20:00Z");
        assert_eq!(live[0]["leagueSlug"], "uefa.champions");

        let stoppage = normalize(
            &payload("in", "STATUS_IN_PROGRESS", "45+2'", 1),
            "eng.1",
            "Premier League",
            "England",
        );
        assert_eq!(stoppage[0]["status"]["elapsed"], 47);

        let ht = normalize(
            &payload("in", "STATUS_HALFTIME", "45'", 1),
            "eng.1",
            "Premier League",
            "England",
        );
        assert_eq!(ht[0]["status"]["short"], "HT");

        let ft = normalize(
            &payload("post", "STATUS_FULL_TIME", "90'", 2),
            "eng.1",
            "Premier League",
            "England",
        );
        assert_eq!(ft[0]["status"]["short"], "FT");
        assert_eq!(ft[0]["goals"]["away"], 1);

        let ns = normalize(
            &payload("pre", "STATUS_SCHEDULED", "0'", 0),
            "eng.1",
            "Premier League",
            "England",
        );
        assert_eq!(ns[0]["status"]["short"], "NS");
        assert!(ns[0]["goals"]["home"].is_null());
    }

    #[test]
    fn date_validation() {
        assert!(valid_date("20261210"));
        assert!(!valid_date("2026-12-10"));
        assert!(!valid_date("../../etc"));
    }
}
