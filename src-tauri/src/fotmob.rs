//! FotMob scores (Scores page football data, source-independent).
//!
//! `GET https://www.fotmob.com/api/data/matches?date=YYYYMMDD`
//! normalized Rust-side into the existing API-Sports scores shape
//! the frontend already renders (teams/goals/league/status), plus
//! team logos and short names for the Watch join.
//!
//! Probe 2026-12-10 (VM): the endpoint answers HTTP 401 with an
//! empty body — FotMob now gates it behind a signed token header.
//! We do NOT forge/bypass that protection. The command therefore
//! tries the plain request, serves the last-good cached copy for
//! that date when one exists, and otherwise errors so the frontend
//! falls back to the Vertex scores feed. If FotMob opens the
//! endpoint again this starts working with no frontend change.

use serde_json::{json, Value};
use tauri::State;

fn valid_date(date: &str) -> bool {
    date.len() == 8 && date.chars().all(|c| c.is_ascii_digit())
}

fn cache_file(date: &str) -> String {
    format!("fotmob_scores_{date}.json")
}

fn read_cache(dir: &std::path::Path, date: &str) -> Option<Value> {
    let text = std::fs::read_to_string(dir.join(cache_file(date))).ok()?;
    let v: Value = serde_json::from_str(&text).ok()?;
    if v.as_array().map(|a| !a.is_empty()).unwrap_or(false) {
        Some(v)
    } else {
        None
    }
}

fn write_cache(dir: &std::path::Path, date: &str, data: &Value) {
    if std::fs::create_dir_all(dir).is_err() {
        return;
    }
    let tmp = dir.join(format!("{}.tmp", cache_file(date)));
    if std::fs::write(&tmp, data.to_string()).is_ok() {
        let _ = std::fs::rename(&tmp, dir.join(cache_file(date)));
    }
}

fn team(v: &Value) -> Value {
    let id = v.get("id").and_then(|x| x.as_i64());
    json!({
        "name": v.get("name").and_then(|x| x.as_str()).unwrap_or(""),
        "shortName": v.get("shortName").and_then(|x| x.as_str()).unwrap_or(""),
        "logo": id.map(|i| format!(
            "https://images.fotmob.com/image_resources/logo/teamlogo/{i}.png"
        )).unwrap_or_default(),
    })
}

fn score(v: &Value) -> Value {
    match v.get("score") {
        Some(Value::Number(n)) => Value::Number(n.clone()),
        _ => Value::Null,
    }
}

/// FotMob status -> API-Sports-ish {short,long,elapsed} the Scores
/// UI already classifies (live minute / HT / FT / NS + kickoff).
fn status(m: &Value) -> (Value, String) {
    let st = m.get("status").cloned().unwrap_or_else(|| json!({}));
    let kickoff = st
        .get("utcTime")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_string();
    let live_short = st
        .pointer("/liveTime/short")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .trim()
        .to_string();
    let reason = st
        .pointer("/reason/short")
        .and_then(|x| x.as_str())
        .unwrap_or("")
        .to_ascii_uppercase();
    let finished = st
        .get("finished")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let started = st.get("started").and_then(|x| x.as_bool()).unwrap_or(false);
    let cancelled = st
        .get("cancelled")
        .and_then(|x| x.as_bool())
        .unwrap_or(false);
    let minute: Option<i64> = live_short
        .trim_end_matches('\'')
        .split('+')
        .next()
        .and_then(|s| s.trim().parse().ok());
    let (short, long, elapsed) = if cancelled || reason == "CANC" {
        ("CANC", "Cancelled".to_string(), None)
    } else if finished || reason == "FT" {
        ("FT", "Match Finished".to_string(), minute)
    } else if live_short.eq_ignore_ascii_case("HT") || reason == "HT" {
        ("HT", "Halftime".to_string(), Some(45))
    } else if started {
        let half = if minute.unwrap_or(0) > 45 { "2H" } else { "1H" };
        (
            half,
            if live_short.is_empty() {
                "Live".to_string()
            } else {
                live_short.clone()
            },
            minute,
        )
    } else {
        ("NS", "Not Started".to_string(), None)
    };
    (
        json!({ "short": short, "long": long, "elapsed": elapsed }),
        kickoff,
    )
}

/// Normalize a FotMob matches payload into the scores array shape.
pub fn normalize(payload: &Value) -> Value {
    let mut out = Vec::new();
    let leagues = payload
        .get("leagues")
        .and_then(|x| x.as_array())
        .cloned()
        .unwrap_or_default();
    for league in &leagues {
        let lname = league.get("name").and_then(|x| x.as_str()).unwrap_or("");
        let country = league.get("ccode").and_then(|x| x.as_str()).unwrap_or("");
        let matches = league
            .get("matches")
            .and_then(|x| x.as_array())
            .cloned()
            .unwrap_or_default();
        for m in &matches {
            let home = m.get("home").cloned().unwrap_or_else(|| json!({}));
            let away = m.get("away").cloned().unwrap_or_else(|| json!({}));
            let (status, kickoff) = status(m);
            out.push(json!({
                "teams": { "home": team(&home), "away": team(&away) },
                "goals": { "home": score(&home), "away": score(&away) },
                "league": { "name": lname, "country": country, "round": "" },
                "status": status,
                "kickoff": kickoff,
                "fotmobId": m.get("id").cloned().unwrap_or(Value::Null),
            }));
        }
    }
    Value::Array(out)
}

#[tauri::command]
pub async fn get_fotmob_scores(
    state: State<'_, crate::AppState>,
    date: String,
) -> Result<Value, String> {
    let date = date.trim().to_string();
    if !valid_date(&date) {
        return Err("invalid date (expected YYYYMMDD)".to_string());
    }
    let url = format!("https://www.fotmob.com/api/data/matches?date={date}&timezone=Asia%2FDhaka");
    let fetched = async {
        let resp = state
            .api
            .client()
            .get(&url)
            .header("Accept", "application/json")
            .send()
            .await
            .map_err(|e| {
                format!(
                    "FotMob request failed: {}",
                    crate::net::reqwest_error_detail(&e)
                )
            })?;
        if !resp.status().is_success() {
            return Err(format!("FotMob HTTP {}", resp.status()));
        }
        let payload: Value = resp.json().await.map_err(|e| {
            format!(
                "FotMob JSON failed: {}",
                crate::net::reqwest_error_detail(&e)
            )
        })?;
        let normalized = normalize(&payload);
        if normalized.as_array().map(|a| a.is_empty()).unwrap_or(true) {
            return Err("FotMob returned no matches".to_string());
        }
        Ok::<Value, String>(normalized)
    }
    .await;
    match fetched {
        Ok(data) => {
            write_cache(&state.cache_dir, &date, &data);
            Ok(data)
        }
        Err(e) => match read_cache(&state.cache_dir, &date) {
            Some(cached) => Ok(cached),
            None => Err(e),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_live_ht_ft_ns() {
        let payload = json!({
            "leagues": [{
                "name": "Champions League", "ccode": "INT",
                "matches": [
                    { "id": 1,
                      "home": {"id": 8633, "name": "Real Madrid", "shortName": "RMA", "score": 2},
                      "away": {"id": 9825, "name": "Arsenal", "shortName": "ARS", "score": 1},
                      "status": {"utcTime": "2026-12-09T20:00:00Z", "started": true,
                                 "finished": false, "liveTime": {"short": "67'"}} },
                    { "id": 2,
                      "home": {"id": 1, "name": "A", "shortName": "A", "score": 0},
                      "away": {"id": 2, "name": "B", "shortName": "B", "score": 0},
                      "status": {"started": true, "finished": false,
                                 "liveTime": {"short": "HT"}} },
                    { "id": 3,
                      "home": {"id": 3, "name": "C", "shortName": "C", "score": 3},
                      "away": {"id": 4, "name": "D", "shortName": "D", "score": 0},
                      "status": {"started": true, "finished": true,
                                 "reason": {"short": "FT"}} },
                    { "id": 4,
                      "home": {"id": 5, "name": "E", "shortName": "E"},
                      "away": {"id": 6, "name": "F", "shortName": "F"},
                      "status": {"utcTime": "2026-12-10T18:45:00Z",
                                 "started": false, "finished": false} }
                ]
            }]
        });
        let out = normalize(&payload);
        let arr = out.as_array().unwrap();
        assert_eq!(arr.len(), 4);
        assert_eq!(arr[0]["status"]["short"], "2H");
        assert_eq!(arr[0]["status"]["elapsed"], 67);
        assert_eq!(arr[0]["goals"]["home"], 2);
        assert_eq!(
            arr[0]["teams"]["home"]["logo"],
            "https://images.fotmob.com/image_resources/logo/teamlogo/8633.png"
        );
        assert_eq!(arr[0]["teams"]["home"]["shortName"], "RMA");
        assert_eq!(arr[1]["status"]["short"], "HT");
        assert_eq!(arr[2]["status"]["short"], "FT");
        assert_eq!(arr[3]["status"]["short"], "NS");
        assert_eq!(arr[3]["kickoff"], "2026-12-10T18:45:00Z");
        assert!(arr[3]["goals"]["home"].is_null());
    }

    #[test]
    fn date_validation() {
        assert!(valid_date("20261210"));
        assert!(!valid_date("2026-12-10"));
        assert!(!valid_date("../../etc"));
    }
}
