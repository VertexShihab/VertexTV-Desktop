// VertexTV — window opens centred / remembered placement (2026-12-10).
'use strict';
const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const read = (f) => fs.readFileSync(path.join(__dirname, '..', f), 'utf8');
const conf = JSON.parse(read('src-tauri/tauri.conf.json'));
const main = read('src-tauri/src/main.rs');

test('first launch centred, hidden until placed', () => {
  const w = conf.app.windows[0];
  assert.equal(w.center, true);
  assert.equal(w.visible, false);
});

test('remembered placement restored clamped, shown after placement', () => {
  assert.match(main, /fn clamp_window_rect/);
  assert.match(main, /available_monitors/);
  assert.match(main, /win\.center\(\)/);
  assert.match(main, /let _ = win\.show\(\);/);
  assert.match(main, /WindowEvent::Moved/);
  assert.match(main, /WindowEvent::CloseRequested/);
  assert.match(main, /window_state\.json/);
});
