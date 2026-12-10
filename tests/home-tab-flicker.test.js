// VertexTV — Live/Upcoming/Ended flicker + player title (2026-12-10).
'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const read = (f) => fs.readFileSync(path.join(__dirname, '..', f), 'utf8');
const app = read('src/app.js');
const css = read('src/styles.css');
const html = read('src/index.html');
const player = read('src/player.js');

test('status tab switch renders quiet, same-tab no-op, scroll top', () => {
  const fn = app.slice(app.indexOf('function setStatusFilter'),
    app.indexOf('// Sidebar count badges'));
  assert.match(fn, /if \(status === state\.statusFilter\) return;/);
  assert.match(fn, /renderQuiet\(els\.eventList, renderEvents\)/);
  assert.doesNotMatch(fn, /^\s*renderEvents\(\);/m);
  assert.match(fn, /els\.mainScroll\.scrollTop = 0/);
});

test('no staggered group animation-delay blink', () => {
  assert.doesNotMatch(css, /\.tournament-group:nth-child/);
  assert.doesNotMatch(css, /animation-delay\s*:/);
});

test('player title only, no subtitle line', () => {
  assert.ok(html.includes('id="p-title"'));
  assert.ok(!html.includes('id="p-sub"'));
  assert.doesNotMatch(player, /els\.sub/);
  assert.doesNotMatch(css, /\.p-sub\s*\{/);
  // Title is Team A vs Team B.
  assert.match(app, /title: \(t1name && t2name\) \? `\$\{t1name\} vs \$\{t2name\}`/);
});
