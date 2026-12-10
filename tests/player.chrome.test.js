// VertexTV — player click-hide / move-show chrome tests (2026-12-09).
// Run: node --test tests/player.chrome.test.js   (no deps)
//
// Regression: the hold guard was checked inside the 220 ms
// single/double-click timer, so any press longer than ~180 ms
// (a normal click) counted as a hold and left-click never hid
// the chrome. Also: clicks on the shell letterbox / empty
// transparent bar areas woke instead of toggling, and mouse
// jitter right after a click-hide instantly woke it again.
'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function makeEl(tag) {
  const listeners = {};
  return {
    tagName: (tag || 'DIV').toUpperCase(),
    hidden: false, textContent: '', innerHTML: '', value: '', dataset: {},
    className: '', children: [], _listeners: listeners,
    classList: {
      _s: new Set(),
      add(c) { this._s.add(c); }, remove(c) { this._s.delete(c); },
      toggle(c, f) { if (f) this._s.add(c); else this._s.delete(c); },
      contains(c) { return this._s.has(c); },
    },
    style: {},
    querySelector() { return makeEl(); },
    querySelectorAll() { return []; },
    appendChild(child) { this.children.push(child); return child; },
    replaceChildren() { this.children = []; },
    addEventListener(type, fn) { (listeners[type] = listeners[type] || []).push(fn); },
    removeEventListener() {}, setAttribute() {}, getAttribute() { return null; },
    removeAttribute() {}, offsetWidth: 0, offsetHeight: 0,
    getBoundingClientRect() { return { width: 1600, height: 900, left: 0, top: 0, right: 1600, bottom: 900 }; },
    contains() { return false; },
    closest() { return null; },
    play() { this.paused = false; return Promise.resolve(); },
    pause() { this.paused = true; },
    load() {}, canPlayType() { return ''; },
  };
}

function loadPlayer() {
  const video = makeEl('video');
  video.currentTime = 100; video.readyState = 4; video.paused = false;
  video.ended = false; video.playbackRate = 1; video.muted = false;
  video.volume = 0.5; video.duration = NaN; video.videoWidth = 0; video.videoHeight = 0;
  video.buffered = { length: 0, start: () => 0, end: () => 0 };
  video.seekable = { length: 0, start: () => 0, end: () => 0 };
  const els = {};
  const shell = makeEl();
  const root = makeEl(); root.hidden = false;
  root.querySelector = () => shell;
  const store = new Map();
  const unrefTimeout = (fn, ms, ...a) => { const t = setTimeout(fn, ms, ...a); t.unref(); return t; };
  const unrefInterval = (fn, ms, ...a) => { const t = setInterval(fn, ms, ...a); t.unref(); return t; };
  const sandbox = {
    console, setTimeout: unrefTimeout, clearTimeout, setInterval: unrefInterval, clearInterval,
    addEventListener() {}, removeEventListener() {},
    performance: { now: () => Date.now() },
    requestAnimationFrame: () => 1,
    localStorage: {
      getItem: (k) => (store.has(k) ? store.get(k) : null),
      setItem: (k, v) => store.set(k, String(v)),
      removeItem: (k) => store.delete(k),
    },
    navigator: {},
    document: {
      documentElement: { dataset: {} }, body: makeEl(), fullscreenElement: null, hidden: false,
      createElement: (tag) => makeEl(tag),
      getElementById: (id) => {
        if (id === 'video') return video;
        if (id === 'player-root') return root;
        if (!els[id]) els[id] = makeEl();
        return els[id];
      },
      addEventListener() {}, removeEventListener() {},
      querySelector() { return makeEl(); }, exitFullscreen: undefined,
    },
  };
  sandbox.window = sandbox;
  sandbox.globalThis = sandbox;
  vm.createContext(sandbox);
  vm.runInContext(fs.readFileSync(path.join(__dirname, '..', 'src', 'player.js'), 'utf8'),
    sandbox, { filename: 'player.js' });
  const fire = (type, e) => (root._listeners[type] || []).forEach((fn) => fn(e));
  return { P: sandbox.VertexPlayer, video, root, shell, fire, els, sandbox };
}

const clickAt = (h, target, x = 800, y = 450) => {
  h.fire('pointerdown', { button: 0, target, clientX: x, clientY: y });
  h.fire('click', { button: 0, target, clientX: x, clientY: y });
};

test('left-click hides all chrome; deliberate move shows it; jitter does not', async () => {
  const h = loadPlayer();
  clickAt(h, h.video);
  await sleep(300);
  assert.equal(h.root.classList.contains('idle'), true, 'click hides chrome');
  assert.equal(h.video.paused, false, 'click never pauses');
  h.fire('pointermove', { buttons: 0, target: h.video, clientX: 804, clientY: 453 });
  assert.equal(h.root.classList.contains('idle'), true, 'jitter keeps it hidden');
  h.fire('pointermove', { buttons: 0, target: h.video, clientX: 900, clientY: 500 });
  assert.equal(h.root.classList.contains('idle'), false, 'deliberate move shows chrome');
});

test('a slow 300ms press is still a click, not a hold', async () => {
  const h = loadPlayer();
  h.fire('pointerdown', { button: 0, target: h.video, clientX: 800, clientY: 450 });
  await sleep(300);
  h.fire('click', { button: 0, target: h.video, clientX: 800, clientY: 450 });
  await sleep(300);
  assert.equal(h.root.classList.contains('idle'), true);
});

test('shell letterbox click toggles; control click only wakes', async () => {
  const h = loadPlayer();
  clickAt(h, h.shell, 40, 450);
  await sleep(300);
  assert.equal(h.root.classList.contains('idle'), true, 'letterbox click hides');
  const btn = makeEl('button');
  btn.closest = (sel) => (sel.includes('button') ? btn : null);
  clickAt(h, btn, 60, 860);
  await sleep(300);
  assert.equal(h.root.classList.contains('idle'), false, 'control click wakes, never hides');
});

test('idle timer still hides chrome on its own', async () => {
  const h = loadPlayer();
  h.P._wake();
  await sleep(3200);
  assert.equal(h.root.classList.contains('idle'), true);
});

test('non-seekable live seekbar sits at the far right (live edge)', () => {
  const h = loadPlayer();
  h.P.ctx = { isLive: true };
  h.video.duration = Infinity;
  h.video.currentTime = 4863;
  h.P._paintTime();
  assert.equal(h.els['p-time'].textContent, '');
  assert.equal(h.els['p-fill'].style.width, '100%');
  assert.equal(h.els['p-thumb'].style.left, '100%');
  h.P._paintBuffer();
  assert.equal(h.els['p-buffer'].style.width, '100%');
});

test('behind-live timeshift keeps its window position; VOD unchanged', () => {
  const h = loadPlayer();
  h.P.ctx = { isLive: true };
  h.video.duration = Infinity;
  // DVR seekbar window is capped at 5 minutes behind the live
  // position (2000): displayed window 1700..2000, so 1850 is the
  // midpoint. (Was the full 1000 s seekable span before the cap.)
  h.video.seekable = { length: 1, start: () => 1000, end: () => 2000 };
  h.video.currentTime = 1850;
  h.P._behindLive = true;
  h.P._paintTime();
  assert.equal(h.els['p-fill'].style.width, '50%');
  assert.equal(h.els['p-thumb'].style.left, '50%');
  h.P._behindLive = false;
  h.P.ctx = { isLive: false };
  h.video.duration = 200;
  h.video.currentTime = 50;
  h.P._paintTime();
  assert.equal(h.els['p-fill'].style.width, '25%');
  assert.equal(h.els['p-thumb'].style.left, '25%');
});

const tapAt = (h, target, x = 800, y = 450, dx = 0, dy = 0) => {
  h.fire('pointerdown', { button: 0, pointerId: 7, pointerType: 'touch', target, clientX: x, clientY: y });
  h.fire('pointerup', { button: 0, pointerId: 7, pointerType: 'touch', target, clientX: x + dx, clientY: y + dy });
  // Compatibility click follows a real tap — must not toggle twice.
  h.fire('click', { button: 0, target, clientX: x + dx, clientY: y + dy });
};

test('touchpad tap hides chrome (pointerup tap, click suppressed); pointermove shows', async () => {
  const h = loadPlayer();
  tapAt(h, h.video, 800, 450, 6, 4); // tap drift within threshold
  await sleep(300);
  assert.equal(h.root.classList.contains('idle'), true, 'tap hides, no double toggle');
  assert.equal(h.video.paused, false, 'tap never pauses');
  h.fire('pointermove', { buttons: 0, target: h.video, clientX: 805, clientY: 453 });
  assert.equal(h.root.classList.contains('idle'), true, 'jitter pointermove keeps hidden');
  h.fire('pointermove', { buttons: 0, target: h.video, clientX: 950, clientY: 520 });
  assert.equal(h.root.classList.contains('idle'), false, 'touchpad move shows chrome');
});

test('tap drift while finger down does not wake-then-retoggle', async () => {
  const h = loadPlayer();
  h.P._hideChrome({ x: 800, y: 450 });
  h.fire('pointerdown', { button: 0, pointerId: 7, target: h.video, clientX: 800, clientY: 450 });
  h.fire('pointermove', { buttons: 1, target: h.video, clientX: 900, clientY: 500 });
  h.fire('pointermove', { buttons: 1, target: h.video, clientX: 920, clientY: 510 });
  assert.equal(h.root.classList.contains('idle'), true, 'move during press does not wake');
  h.fire('pointerup', { button: 0, pointerId: 7, target: h.video, clientX: 806, clientY: 454 });
  await sleep(300);
  assert.equal(h.root.classList.contains('idle'), false, 'tap on hidden chrome shows it');
});

test('drag, hold and two-finger press do not toggle chrome', async () => {
  const h = loadPlayer();
  tapAt(h, h.video, 800, 450, 80, 0); // drag
  await sleep(300);
  assert.equal(h.root.classList.contains('idle'), false, 'drag does not hide');
  h.fire('pointerdown', { button: 0, pointerId: 7, target: h.video, clientX: 800, clientY: 450 });
  await sleep(500);
  h.fire('pointerup', { button: 0, pointerId: 7, target: h.video, clientX: 800, clientY: 450 });
  await sleep(300);
  assert.equal(h.root.classList.contains('idle'), false, 'hold does not hide');
  h.fire('pointerdown', { button: 0, pointerId: 7, target: h.video, clientX: 800, clientY: 450 });
  h.fire('pointerdown', { button: 0, pointerId: 8, target: h.video, clientX: 820, clientY: 450 });
  h.fire('pointerup', { button: 0, pointerId: 7, target: h.video, clientX: 800, clientY: 450 });
  h.fire('pointerup', { button: 0, pointerId: 8, target: h.video, clientX: 820, clientY: 450 });
  await sleep(300);
  assert.equal(h.root.classList.contains('idle'), false, 'two-finger does not hide');
});

test('multi-view top / mini bottom: positions, no PiP, windowed entry', async () => {
  const html = fs.readFileSync(path.join(__dirname, '..', 'src', 'index.html'), 'utf8');
  const top = html.slice(html.indexOf('p-top'), html.indexOf('p-bottom'));
  const bottom = html.slice(html.indexOf('p-bottom'), html.indexOf('p-mini-bar'));
  assert.match(top, /id="p-multiview"[^>]*aria-label="Multi-view"[^>]*title="Multi-view"/);
  assert.doesNotMatch(top, /id="p-mini"/);
  assert.match(bottom, /id="p-mini"[^>]*aria-label="Mini player"[^>]*title="Mini player"/);
  assert.doesNotMatch(html, /id="p-pip"|id="p-pip-top"|Picture in picture/, 'PiP removed entirely');
  assert.equal((html.match(/id="p-mini"/g) || []).length, 1, 'exactly one mini player button');
  assert.ok(top.indexOf('id="p-multiview"') < top.indexOf('id="p-settings-top"'),
    'multi-view beside settings in top row');
  const playerJs = fs.readFileSync(path.join(__dirname, '..', 'src', 'player.js'), 'utf8');
  assert.doesNotMatch(playerJs, /requestPictureInPicture|exitPictureInPicture|togglePip/,
    'PiP function removed');
  assert.match(playerJs, /mini: _svgStroke\('<rect x="2" y="4" width="20" height="16"/,
    'mini button uses the PiP glyph');
  const h = loadPlayer();
  let entered = 0;
  h.sandbox.MultiView = { enterFromPlayer: () => { entered++; return true; } };
  h.P.ctx = {
    title: 'Team A vs Team B', sub: 'UEFA Champions League', streamIndex: 0,
    streams: [{ label: 'Server 1', resolve: async () => ({ proxy_url: 'x' }) }],
  };
  // Windowed too (user order 2026-12-10): button visible and
  // enters directly, no fullscreen needed.
  h.P._applyAspect();
  assert.equal(h.els['p-multiview'].classList.contains('hidden'), false,
    'multi-view button shown in windowed player');
  h.els['p-multiview'].onclick();
  assert.equal(entered, 1, 'windowed button enters multi-view directly (no queue)');
  // Fullscreen: still shown, still enters.
  h.P._fsOn = true;
  h.P._applyAspect();
  assert.equal(h.els['p-multiview'].classList.contains('hidden'), false,
    'multi-view button shown in fullscreen player');
  h.els['p-multiview'].onclick();
  assert.equal(entered, 2, 'fullscreen button enters multi-view directly');
});

test('multi-view entry: none in mini player, no action there', () => {
  const h = loadPlayer();
  let entered = 0;
  h.sandbox.MultiView = { enterFromPlayer: () => { entered++; return true; } };
  h.P.ctx = { title: 'Team A vs Team B', sub: 'League', streamIndex: 0, streams: [] };
  // Even coming from fullscreen, mini has no multi-view entry.
  h.P._fsOn = true;
  h.sandbox.document.fullscreenElement = h.root;
  h.P._applyAspect();
  assert.equal(h.els['p-multiview'].classList.contains('hidden'), false);
  h.P._enterMini();
  assert.equal(h.P.mini, true);
  assert.equal(h.els['p-multiview'].classList.contains('hidden'), true,
    'multi-view button hidden in mini player');
  h.els['p-multiview'].onclick();
  assert.equal(entered, 0, 'no multi-view action from mini player');
  // The mini bar itself carries no multi-view button at all.
  const html = fs.readFileSync(path.join(__dirname, '..', 'src', 'index.html'), 'utf8');
  const barStart = html.indexOf('id="p-mini-bar"');
  const bar = html.slice(barStart, html.indexOf('</div>', barStart));
  assert.doesNotMatch(bar, /multiview|multi-view/i, 'no multi-view in mini bar');
  // Back to windowed full player: entry returns (windowed allowed).
  h.P._exitMini();
  assert.equal(h.els['p-multiview'].classList.contains('hidden'), false,
    'multi-view button shown again after leaving mini (windowed)');
  h.els['p-multiview'].onclick();
  assert.equal(entered, 1);
});

test('clean mini: only play/title/expand/close, no seekbar or chrome', () => {
  const html = fs.readFileSync(path.join(__dirname, '..', 'src', 'index.html'), 'utf8');
  const barStart = html.indexOf('id="p-mini-bar"');
  const bar = html.slice(barStart, html.indexOf('</div>', barStart));
  assert.match(bar, /id="p-mini-play"/);
  assert.match(bar, /id="p-mini-title"/);
  assert.match(bar, /id="p-mini-restore"[^>]*aria-label="Expand player"/);
  assert.match(bar, /id="p-mini-close"/);
  assert.equal((bar.match(/<button/g) || []).length, 3, 'exactly three mini buttons');
  assert.doesNotMatch(bar, /seek|volume|aspect|settings|multiview|LIVE/i);
  const css = fs.readFileSync(path.join(__dirname, '..', 'src', 'styles.css'), 'utf8');
  assert.match(css, /#player-root\.mini \.p-chrome,[\s\S]*?display: none;/,
    'full-player chrome (top+bottom incl seekbar) hidden in mini');
  assert.doesNotMatch(css, /#player-root\.mini \.p-bottom \{ bottom:/);
});

test('mini drags anywhere, clamps to window, remembers spot; click pauses, dblclick expands', async () => {
  const h = loadPlayer();
  h.sandbox.innerWidth = 1440;
  h.sandbox.innerHeight = 900;
  // Rect follows the inline left/top once dragged (360x236 box).
  h.root.getBoundingClientRect = () => {
    const left = parseFloat(h.root.style.left) || 1064;
    const top = parseFloat(h.root.style.top) || 648;
    return { width: 360, height: 236, left, top, right: left + 360, bottom: top + 236 };
  };
  h.P.ctx = { title: 'Team A vs Team B', isLive: true };
  h.P._enterMini();
  assert.equal(h.P.mini, true);
  assert.equal(h.els['p-mini-title'].textContent, 'Team A vs Team B');
  // Drag from bottom-right toward top-left.
  h.fire('pointerdown', { button: 0, pointerId: 3, target: h.video, clientX: 1200, clientY: 700 });
  h.fire('pointermove', { buttons: 1, pointerId: 3, target: h.video, clientX: 200, clientY: 200 });
  // During the drag the box moves by transform only (no left/top
  // layout writes); left/top commit on release, same final spot.
  assert.equal(h.root.style.transform, 'translate(-1000px, -500px)');
  assert.equal(h.root.style.left, '', 'left untouched mid-drag');
  h.fire('pointerup', { button: 0, pointerId: 3, target: h.video, clientX: 200, clientY: 200 });
  assert.equal(h.root.style.left, '64px');
  assert.equal(h.root.style.top, '148px');
  assert.equal(h.root.style.transform, '', 'transform cleared on commit');
  h.fire('click', { button: 0, target: h.video, clientX: 200, clientY: 200 });
  await sleep(300);
  assert.equal(h.video.paused, false, 'drag end click does not play/pause');
  assert.deepEqual(JSON.parse(h.sandbox.localStorage.getItem('vertex.miniPlayerPos')),
    { x: 64, y: 148 }, 'position remembered');
  // Clamp: dragging past the corner stays inside the window.
  h.fire('pointerdown', { button: 0, pointerId: 3, target: h.video, clientX: 200, clientY: 200 });
  h.fire('pointermove', { buttons: 1, pointerId: 3, target: h.video, clientX: 5000, clientY: 5000 });
  h.fire('pointerup', { button: 0, pointerId: 3, target: h.video, clientX: 5000, clientY: 5000 });
  assert.equal(h.root.style.left, '1080px', '1440-360');
  assert.equal(h.root.style.top, '664px', '900-236');
  // Exit clears inline spot; re-enter restores the remembered one.
  h.P._exitMini();
  assert.equal(h.root.style.left, '');
  h.P._enterMini();
  assert.equal(h.root.style.left, '1080px');
  assert.equal(h.root.style.top, '664px');
  // Mini play button + picture click toggle playback.
  h.els['p-mini-play'].onclick();
  assert.equal(h.video.paused, true, 'mini play button pauses');
  tapAt(h, h.video, 1200, 700);
  await sleep(300);
  assert.equal(h.video.paused, false, 'picture click resumes');
  // Double-click expands back to the full player.
  h.fire('dblclick', { target: h.video, clientX: 1200, clientY: 700 });
  assert.equal(h.P.mini, false, 'double-click expands');
});

test('one LIVE label: top pill level with multi-view/settings, seekbar copy gone', () => {
  const html = fs.readFileSync(path.join(__dirname, '..', 'src', 'index.html'), 'utf8');
  const css = fs.readFileSync(path.join(__dirname, '..', 'src', 'styles.css'), 'utf8');
  // Pill is a direct .p-top child before the icon buttons (same flex
  // row, align-items: center), not inside the title row.
  const top = html.slice(html.indexOf('class="p-chrome p-top"'), html.indexOf('id="p-spinner"'));
  assert.ok(top.indexOf('id="p-live"') > top.indexOf('p-title-block'));
  assert.ok(top.indexOf('id="p-live"') < top.indexOf('id="p-multiview"'));
  assert.ok(top.indexOf('id="p-multiview"') < top.indexOf('id="p-settings-top"'));
  assert.equal((html.match(/id="p-live"/g) || []).length, 1);
  assert.match(css, /\.p-top \{[^}]*align-items: center/);
  assert.match(css, /\.live-badge \{[^}]*align-self: center[^}]*height: 22px/);
  // Seekbar label starts empty; only DVR behind-live text fills it.
  assert.ok(html.includes('<span class="p-time" id="p-time"></span>'));
});
