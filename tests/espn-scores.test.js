// VertexTV — ESPN Scores (Android parity port, 2026-12-10).
// Run: node --test tests/espn-scores.test.js
// Source-level assertions (same style as other guard tests):
// the fallback chain and date strip are wiring inside app.js,
// exercised end-to-end only in the real shell / mock harness.
'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const read = (f) => fs.readFileSync(path.join(__dirname, '..', f), 'utf8');
const app = read('src/app.js');
const html = read('src/index.html');
const css = read('src/styles.css');
const main = read('src-tauri/src/main.rs');
const espn = read('src-tauri/src/espn.rs');
const fotmob = read('src-tauri/src/fotmob.rs');

test('Rust: ESPN + dormant FotMob commands registered', () => {
  assert.match(main, /mod espn;/);
  assert.match(main, /mod fotmob;/);
  assert.match(main, /espn::get_espn_scores,/);
  assert.match(main, /espn::get_espn_scores_cached,/);
  assert.match(main, /fotmob::get_fotmob_scores,/);
  // Open ESPN scoreboard endpoint, 35 curated leagues.
  assert.match(espn, /site\.api\.espn\.com\/apis\/site\/v2\/sports\/soccer\/\{slug\}\/scoreboard\?dates=\{date\}/);
  const leagues = espn.match(/^ {4}\(\s*"[a-z0-9_.]+"/gm) || [];
  assert.equal(leagues.length, 35);
  assert.match(espn, /"uefa\.champions", "Champions League"/);
  assert.match(espn, /"eng\.1", "Premier League"/);
  assert.match(espn, /"arg\.1", "Liga Profesional", "Argentina"/);
  // Live minute + logo normalization.
  assert.match(espn, /displayClock/);
  assert.match(espn, /"logo": t\.get\("logo"\)/);
  assert.match(espn, /"shortName": t\.get\("abbreviation"\)/);
  // FotMob stays dormant: 401 documented, no token forging, and
  // the frontend never calls it.
  assert.match(fotmob, /HTTP 401/);
  assert.doesNotMatch(app, /get_fotmob_scores/);
});

test('fallback order: today ESPN fresh -> Vertex -> cached ESPN last', () => {
  const sc = app.slice(app.indexOf('async function loadScores'),
    app.indexOf('// --- IPTV (v0.3.3)'));
  const fresh = sc.indexOf("invoke('get_espn_scores',\n          { date: scoresDateKey(0), allowCache: false })");
  const vertex = sc.indexOf("football = await vertexSport('football')");
  const cached = sc.indexOf("invoke('get_espn_scores_cached'");
  assert.ok(fresh >= 0 && vertex > fresh && cached > vertex,
    'today order ESPN fresh -> Vertex -> cached ESPN');
  // Other dates: ESPN with cache allowed, honest empty.
  assert.match(sc, /\{ date: scoresDateKey\(offset\), allowCache: true \}/);
  // Football-only app (2026-12-10): no cricket/other rows fetched.
  assert.doesNotMatch(sc, /vertexSport\('cricket'\)/);
  assert.doesNotMatch(sc, /vertexSport\('other'\)/);
  // Empty today refresh never blanks; empty other date replaces.
  assert.match(sc, /if \(data\.length \|\| !state\.scoresData \|\| offset !== 0\)/);
});

test('date strip -3..+7, filter chips, source-independent', () => {
  assert.match(app, /for \(let offset = -3; offset <= 7; offset\+\+\)/);
  assert.match(html, /id="scoreDateStrip"/);
  for (const f of ['live', 'all', 'football', 'favourites']) {
    assert.ok(html.includes(`data-score-filter="${f}"`), f);
  }
  assert.match(app, /scoreFilter: 'live'/);
  assert.ok(!html.includes('data-score-filter="cricket"'), 'no cricket chip');
  // No source guard / no Durbar bounce on Scores.
  const sc = app.slice(app.indexOf('async function loadScores'),
    app.indexOf('// --- IPTV (v0.3.3)'));
  assert.doesNotMatch(sc, /src !== state\.source/);
  assert.doesNotMatch(app, /state\.tab === 'highlights' \|\| state\.tab === 'scores'\) \? 'home'/);
  // Watch joins the VertexTV live pool and resolves against it
  // even in Durbar source.
  assert.match(app, /invoke\('get_live_events', \{ force: !!force, source: 'vertex' \}\)/);
  assert.match(app, /playEventFastest\(ev, 'vertex'\)/);
  // 45 s poll while visible.
  assert.match(app, /state\.tab !== 'scores' \|\| document\.hidden/);
  assert.match(app, /Date\.now\(\) - state\.scoresLoadedAt >= 45000\) loadScores\(true\);/);
});

test('render: league groups, badge/crest hues, minute, logo fallback', () => {
  assert.match(app, /crestHue\(g\.league\.name\) \+ ',45%,30%\)/);
  assert.match(app, /crestHue\(name\)\s*\+ ',55%,38%\)/);
  assert.match(app, /scoreClassify/);
  assert.match(app, /'LIVE' \+ \(clock \? ' · ' \+ clock : ''\)/);
  assert.match(app, /onerror="this\.remove\(\)"/);
  assert.match(css, /\.score-date\.on \{ background: var\(--brand\)/);
  assert.match(css, /\.score-chip\.live\.on \{ background: var\(--live\)/);
  // Light-theme text on theme tokens, never hard-coded pale.
  assert.match(css, /\.score-league-name \{[^}]*color: var\(--text\)/);
  assert.match(css, /\.score-teams \.team-name \{[^}]*color: var\(--text\)/);
  assert.match(css, /:root\[data-theme="light"\] \.score-status\.ht/);
});

test('mock harness: ESPN fixture + fallback switches', () => {
  assert.match(app, /case 'get_espn_scores': \{/);
  assert.match(app, /case 'get_espn_scores_cached': \{/);
  assert.match(app, /mockEspnFail/);
  assert.match(app, /mockVertexScoresFail/);
  assert.match(app, /Cached United/);
});
