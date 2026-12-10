// VertexTV — scroll performance regressions (2026-12-09).
// Run: node --test tests/scroll-perf.test.js   (no deps)
//
// Measured on the headless harness (4x CPU throttle): skipped
// content-visibility rows were 22-95px off their rendered height
// because contain-intrinsic-size is a CONTENT-box size while the
// values were border-box heights, and a stray ".card" line turned
// the fixed-height Design B card rule into a dead descendant
// selector. Both made rows resize as they crossed the viewport,
// relayouting the grid mid-scroll.
'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const css = fs.readFileSync(path.join(__dirname, '..', 'src', 'styles.css'), 'utf8');
const app = fs.readFileSync(path.join(__dirname, '..', 'src', 'app.js'), 'utf8');

test('Design B card rule is not a dead descendant selector', () => {
  assert.doesNotMatch(css, /^\.card\s*\n\/\*/m);
  assert.match(css, /^\.card-b \{ height: 128px;/m);
});

test('contain-intrinsic-size values are content-box sizes', () => {
  // rendered height = intrinsic + padding + border:
  // card-b 128 = 98 + 28 + 2, has-epg 140 = 110 + 28 + 2,
  // event-row 92 = 64 + 28 + 0 (divider, no border box), custom-ch-row 68 = 44 + 22 + 2.
  assert.match(css, /\.card-b \{ contain-intrinsic-size: auto 98px; \}/);
  assert.match(css, /\.card-b\.has-epg \{ contain-intrinsic-size: auto 110px; \}/);
  assert.match(css, /\.event-row \{ content-visibility: auto; contain-intrinsic-size: auto 64px; \}/);
  assert.match(css, /\.hl-card \{ contain-intrinsic-size: auto 245px; \}/);
  assert.match(css, /\.custom-ch-row \{ content-visibility: auto; contain-intrinsic-size: auto 44px; \}/);
});

test('hero cards carry no backdrop blur; hover does not transition background', () => {
  assert.doesNotMatch(css, /\.hero-card \{[^}]*backdrop-filter:\s*blur/s);
  assert.doesNotMatch(css, /\.event-row \{[^}]*transition:[^}]*background/s);
  assert.doesNotMatch(css, /\.custom-ch-row \{[^}]*transition:[^}]*background/s);
});

test('latency scan rects the card, paints only on change', () => {
  assert.match(app, /const card = latCardOf\(el\);/);
  assert.match(app, /if \(visible\) paintLatBadge\(el, hit\);/);
  assert.match(app, /el\.classList\.contains\(cls\) !== want/);
});
