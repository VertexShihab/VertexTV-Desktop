// VertexTV — Android parity: auto-refresh + live 1x rate lock.
// Run: node --test tests/parity-persistence.test.js
// Source-level assertions (same style as other guard tests): the
// behaviours are interval/config wiring inside app.js/player.js/
// multiview.js, exercised end-to-end only in the real shell.
'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const read = (f) => fs.readFileSync(path.join(__dirname, '..', f), 'utf8');
const app = read('src/app.js');
const player = read('src/player.js');
const mv = read('src/multiview.js');

test('auto-refresh: 90s interval, hidden/full-player gated, quiet', () => {
  assert.match(app, /\}, 90000\);/);
  assert.match(app, /if \(document\.hidden \|\| isFullOpen\(\)\) return;/);
  assert.match(app, /loadEvents\(true, true\)/);
  assert.match(app, /loadChannels\(true, true\)/);
  // Quiet background failure: no toast spam, cached list stays.
  assert.match(app, /if \(!quiet\) toast\(`Could not refresh \$\{sourceName\(src\)\} matches/);
  assert.match(app, /if \(!quiet\) toast\(`Could not refresh \$\{sourceName\(src\)\} channels/);
  // IPTV revalidate only on list/browse, never over a form.
  assert.match(app, /state\.iptv\.sub === 'list' \|\| state\.iptv\.sub === 'browse'/);
});

test('live 1x lock: open, load, speed keys, HLS + DASH catch-up off', () => {
  assert.match(player, /els\.video\.playbackRate = ctx\.isLive \? 1 : P\.speed;/);
  assert.match(player, /if \(P\.ctx && P\.ctx\.isLive\) els\.video\.playbackRate = 1; \/\/ server switch/);
  assert.match(player, /if \(P\.ctx && P\.ctx\.isLive\) \{ els\.video\.playbackRate = 1; return; \}/);
  assert.match(player, /maxLiveSyncPlaybackRate: 1/);
  assert.doesNotMatch(player, /liveCatchup: \{ enabled: true \}/);
  assert.doesNotMatch(player, /liveCatchup: \{ enabled: !on \}/);
  // VOD/highlights speed control untouched.
  assert.match(player, /P\.speed = next;/);
});

test('multi-view tiles: 1x lock on attach, catch-up off', () => {
  assert.match(mv, /maxLiveSyncPlaybackRate: 1/);
  assert.match(mv, /tile\.video\.playbackRate = 1;/);
  assert.doesNotMatch(mv, /liveCatchup: \{ enabled: true \}/);
});

test('Scores always VertexTV + league grouping; RVX aspect modes', () => {
  assert.match(app, /Scores always/);
  assert.match(app, /score-group-head/);
  assert.doesNotMatch(app, /loadScores[\s\S]{0,200}no Durbar Sportz scores/);
  assert.match(player, /ASPECTS = \['Fit Screen', 'Stretch', 'Crop'/);
  const css = read('src/styles.css');
  assert.match(css, /data-aspect="Fit Screen"[\s\S]*?object-fit: contain/);
  assert.match(css, /data-aspect="Stretch"[\s\S]*?object-fit: fill/);
  assert.match(css, /data-aspect="Crop"[\s\S]*?object-fit: cover/);
});
