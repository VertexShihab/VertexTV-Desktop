// VertexTV — title bar design B regression tests (user pick
// 2026-12-08: glass bar, centred search, back + forward required,
// refresh kept in the nav cluster).
// Run: node --test tests/titlebar.test.js   (no deps)
//
// Static checks over the real src/index.html + src/styles.css:
// layout structure, no-drag coverage (AniFam lesson: a drag region
// must never eat button/search clicks), player-mode slim variant,
// both-theme glass tokens, and zero emoji in the bar markup.
'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..');
const html = fs.readFileSync(path.join(root, 'src/index.html'), 'utf8');
const css = fs.readFileSync(path.join(root, 'src/styles.css'), 'utf8');
const appJs = fs.readFileSync(path.join(root, 'src/app.js'), 'utf8');
const caps = fs.readFileSync(path.join(root, 'src-tauri/capabilities/default.json'), 'utf8');

const barStart = html.indexOf('<header id="topbar">');
const barEnd = html.indexOf('</header>', barStart);
assert.ok(barStart >= 0 && barEnd > barStart, 'topbar header present');
const bar = html.slice(barStart, barEnd);

test('design B structure: brand left, nav in bar above chips, centred search, controls right', () => {
  // User correction 2026-12-09: back/forward/refresh IN the
  // title bar, horizontally above the All sports chips (content
  // left edge), not in the content area, not on the sidebar
  // line, not beside search. Left: sidebar icon, logo, name.
  const order = ['btnSidebarToggle', 'brand-logo', 'brand-name',
    'tb-nav', 'btnBack', 'btnForward', 'btnRefresh',
    'tb-search', 'globalSearchInput',
    'btnTheme', 'tb-win-min', 'tb-win-max', 'tb-win-close'];
  let last = -1;
  for (const id of order) {
    const i = bar.indexOf(id);
    assert.ok(i > last, `${id} present in left-to-right order in title bar`);
    last = i;
  }
  assert.equal(html.indexOf('content-nav'), -1, 'no content-nav row');
  const main = html.slice(html.indexOf('<main id="main">'));
  assert.equal(main.indexOf('id="btnBack"'), -1, 'nav not in content area');
  assert.ok(bar.indexOf('tb-center') < bar.indexOf('tb-search'), 'search inside .tb-center');
  // Cluster anchored to chips left edge: sidebar + main padding
  // + 1180px column centring, tracking collapse via --sidebar-w.
  assert.match(css, /\.tb-nav \{[^}]*position: absolute;[^}]*left: max\(190px, calc\(var\(--sidebar-w\) \+ var\(--main-pad-x\) \+ max\(0px, \(100vw - var\(--sidebar-w\) - 1180px\) \/ 2\)\)\);/s);
  assert.match(css, /--sidebar-w: 248px;/);
  assert.match(css, /body\.sidebar-collapsed \{ --sidebar-w: 76px; \}/);
});

test('back, forward and refresh all kept, SVG only, zero emoji in the bar', () => {
  for (const id of ['btnBack', 'btnForward', 'btnRefresh']) {
    const m = html.match(new RegExp(`<button id="${id}"[\\s\\S]*?</button>`));
    assert.ok(m, `${id} button present`);
    assert.match(m[0], /<svg /, `${id} carries an SVG icon`);
  }
  assert.doesNotMatch(bar, /[\u{1F000}-\u{1FAFF}\u{2600}-\u{27BF}\u{FE0F}]/u, 'no emoji in title bar markup');
});

test('every interactive child is no-drag (clicks cannot be eaten by dragging)', () => {
  const interactive = bar.match(/<(?:button|input|label)\b[^>]*>/g) || [];
  assert.ok(interactive.length >= 10, 'all bar controls found');
  for (const tag of interactive) {
    assert.match(tag, /data-tauri-drag-region="false"/, `no-drag on ${tag.slice(0, 60)}`);
  }
  assert.match(bar, /<label class="tb-search"[^>]*data-tauri-drag-region="false"/,
    'whole search pill (padding + icon) is no-drag and label-focuses the input');
  assert.match(css, /\.tb-btn \{[^}]*-webkit-app-region: no-drag;/s);
  assert.match(css, /\.win-btn \{[^}]*-webkit-app-region: no-drag;/s);
  assert.match(css, /\.tb-search \{[^}]*-webkit-app-region: no-drag;/s);
});

test('theme-matched bar + centred search pill in both themes', () => {
  // User order 2026-12-09: title bar colour matched to the app
  // theme — background exactly --surface (sidebar token) in
  // dark and light, no glass gradient/blur/sheen.
  assert.match(css, /#topbar \{[^}]*background: var\(--surface\);/s);
  assert.doesNotMatch(css, /#topbar \{[^}]*backdrop-filter/s);
  assert.equal(css.split('--tb-glass: var(--surface);').length - 1, 2,
    'tb-glass token is the surface token in both themes');
  // Bigger window buttons (2026-12-09): 40x32 hit area.
  assert.match(css, /\.win-btn \{[^}]*width: 40px; height: 32px;/s);
  assert.match(css, /\.win-btn svg \{ width: 14px; height: 14px; \}/);
  assert.match(css, /\.tb-center \{[^}]*position: absolute; left: max\(50%, 575px\); top: 50%; transform: translate\(-50%, -50%\)/s);
  assert.match(css, /\.tb-search-results \{[^}]*left: 50%; transform: translateX\(-50%\)/s);
  // Tokens defined for dark (:root) and light.
  for (const token of ['--tb-glass', '--tb-search-bg', '--tb-cluster', '--tb-hover']) {
    assert.equal(css.split(token + ':').length - 1, 2, `${token} defined in both themes`);
  }
  assert.match(css, /@media \(prefers-reduced-transparency: reduce\) \{[\s\S]*?#topbar[^{]*\{[^}]*backdrop-filter: none;/);
});

test('match kebab at card right edge (hero + league rows)', () => {
  // User order 2026-12-09: kebab further right. Hero slot eats
  // card padding; event-row grid has no spare column after it.
  assert.match(css, /\.hero-top \.card-kebab-slot \{ margin-left: auto; margin-right: -14px;/);
  assert.match(css, /\.event-row \{[^}]*grid-template-columns: 118px minmax\(0, 1fr\) auto 150px 30px;/s);
  assert.match(css, /\.event-row \{[^}]*padding: 14px 0 14px 2px;/s);
});

test('player mode: 40px slim bar, brand + window controls only', () => {
  assert.match(css, /body\.player-mode #topbar \{ flex: 0 0 40px; height: 40px;/);
  const hide = css.match(/body\.player-mode #topbar #btnSidebarToggle,[\s\S]*?\{ display: none; \}/);
  assert.ok(hide, 'player-mode hide rule present');
  for (const sel of ['.tb-nav', '.tb-search', '#btnTheme']) {
    assert.ok(hide[0].includes(sel), `player mode hides ${sel}`);
  }
  assert.ok(!hide[0].includes('.tb-brand'), 'brand stays in player bar');
  assert.ok(!hide[0].includes('win-controls'), 'window controls stay in player bar');
});

test('F11 toggles native window fullscreen, player fullscreen untouched', () => {
  assert.match(appJs, /e\.key === 'F11'/);
  assert.match(appJs, /w\.setFullscreen\(!fs\)/);
  assert.match(appJs, /document\.fullscreenElement && document\.exitFullscreen/);
  assert.match(caps, /core:window:allow-set-fullscreen/);
  assert.match(caps, /core:window:allow-is-fullscreen/);
});
