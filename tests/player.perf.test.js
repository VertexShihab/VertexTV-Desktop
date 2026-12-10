// VertexTV — player hot-path optimization tests (2026-12-10).
// Run: node --test tests/player.perf.test.js   (no deps)
//
// Covers: single root pointermove (no duplicate mousemove wake),
// _wake early-out when already awake, mini drag by transform with
// cached size (left/top commit on release), debounced mini resize
// save, _paintTime/_paintBuffer write-on-change, seek hover tip
// cached track rect + rAF coalescing, scrub cached rect, and the
// settings sheet shortcut rows rendered identically every time.
// Behaviour (positions, labels, timing rules) must not change.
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
    getBoundingClientRect() { return { width: 600, height: 18, left: 0, top: 0, right: 600, bottom: 18 }; },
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
  video.volume = 0.5; video.duration = 200; video.videoWidth = 0; video.videoHeight = 0;
  video.buffered = { length: 1, start: () => 0, end: () => 100 };
  video.seekable = { length: 0, start: () => 0, end: () => 0 };
  const els = {};
  const shell = makeEl();
  const root = makeEl(); root.hidden = false;
  root.querySelector = () => shell;
  const store = new Map();
  const writes = [];
  const rafQueue = [];
  const winListeners = {};
  const docListeners = {};
  const unrefTimeout = (fn, ms, ...a) => { const t = setTimeout(fn, ms, ...a); t.unref(); return t; };
  const unrefInterval = (fn, ms, ...a) => { const t = setInterval(fn, ms, ...a); t.unref(); return t; };
  const sandbox = {
    console, setTimeout: unrefTimeout, clearTimeout, setInterval: unrefInterval, clearInterval,
    addEventListener(type, fn) { (winListeners[type] = winListeners[type] || []).push(fn); },
    removeEventListener() {},
    performance: { now: () => Date.now() },
    requestAnimationFrame: (fn) => { rafQueue.push(fn); return rafQueue.length; },
    innerWidth: 1440, innerHeight: 900,
    localStorage: {
      getItem: (k) => (store.has(k) ? store.get(k) : null),
      setItem: (k, v) => { writes.push([k, String(v)]); store.set(k, String(v)); },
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
      addEventListener(type, fn) { (docListeners[type] = docListeners[type] || []).push(fn); },
      removeEventListener() {},
      querySelector() { return makeEl(); }, exitFullscreen: undefined,
    },
  };
  sandbox.window = sandbox;
  sandbox.globalThis = sandbox;
  vm.createContext(sandbox);
  vm.runInContext(fs.readFileSync(path.join(__dirname, '..', 'src', 'player.js'), 'utf8'),
    sandbox, { filename: 'player.js' });
  const fire = (type, e) => (root._listeners[type] || []).forEach((fn) => fn(e));
  const fireTrack = (type, e) => (els['p-track']._listeners[type] || []).forEach((fn) => fn(e));
  const fireWin = (type, e) => (winListeners[type] || []).forEach((fn) => fn(e || {}));
  const flushRaf = () => { while (rafQueue.length) rafQueue.shift()(); };
  return { P: sandbox.VertexPlayer, video, root, shell, fire, fireTrack, fireWin, flushRaf, els, sandbox, writes, rafQueue };
}

// Count writes to a plain-object property (textContent / style.*).
function countWrites(obj, prop) {
  let value = obj[prop];
  const counter = { n: 0 };
  Object.defineProperty(obj, prop, {
    get: () => value,
    set: (v) => { counter.n++; value = v; },
    configurable: true,
  });
  return counter;
}

test('one root pointermove handler, no mousemove/mouseleave listeners', () => {
  const src = fs.readFileSync(path.join(__dirname, '..', 'src', 'player.js'), 'utf8');
  assert.doesNotMatch(src, /addEventListener\('mousemove'/);
  assert.doesNotMatch(src, /addEventListener\('mouseleave'/);
  assert.equal((src.match(/els\.root\.addEventListener\('pointermove'/g) || []).length, 1,
    'mini drag + chrome wake share one root pointermove handler');
  const h = loadPlayer();
  assert.equal((h.root._listeners.pointermove || []).length, 1);
  assert.equal(h.root._listeners.mousemove, undefined);
});

test('_wake early-out when awake: timer reset only, no top-bar sync', () => {
  const h = loadPlayer();
  let toggles = 0;
  const origToggle = h.sandbox.document.body.classList.toggle.bind(h.sandbox.document.body.classList);
  h.sandbox.document.body.classList.toggle = (c, f) => { toggles++; origToggle(c, f); };
  const delays = [];
  const origSetTimeout = h.sandbox.setTimeout;
  h.sandbox.setTimeout = (fn, ms, ...a) => { delays.push(ms); return origSetTimeout(fn, ms, ...a); };

  assert.equal(h.root.classList.contains('idle'), false, 'starts awake');
  h.P._wake();
  assert.equal(toggles, 0, 'already awake: no top-bar re-sync');
  assert.deepEqual(delays, [3000], 'idle timer still armed');
  h.P._wake(true);
  assert.equal(toggles, 0, 'hold wake while awake: still no sync');
  assert.deepEqual(delays, [3000], 'hold wake arms no timer (chrome stays up)');

  h.P._hideChrome({ x: 10, y: 10 });
  toggles = 0; delays.length = 0;
  h.P._wake();
  assert.equal(h.root.classList.contains('idle'), false, 'wake from idle shows chrome');
  assert.ok(toggles >= 1, 'wake from idle re-syncs top bars');
  assert.deepEqual(delays, [3000]);
});

test('_paintTime/_paintBuffer write only on change', () => {
  const h = loadPlayer();
  h.P.ctx = { isLive: true };
  h.video.duration = Infinity;
  h.els['p-time'].textContent = '-01:00 / 05:00 behind live'; // stale DVR label to clear
  const timeWrites = countWrites(h.els['p-time'], 'textContent');
  const fillWrites = countWrites(h.els['p-fill'].style, 'width');
  const thumbWrites = countWrites(h.els['p-thumb'].style, 'left');
  const bufferWrites = countWrites(h.els['p-buffer'].style, 'width');
  h.P._paintTime(); h.P._paintTime(); h.P._paintTime();
  assert.equal(h.els['p-time'].textContent, '');
  assert.equal(timeWrites.n, 1, 'live-edge empty label written once');
  assert.equal(fillWrites.n, 1, 'fill 100% written once');
  assert.equal(thumbWrites.n, 1, 'thumb 100% written once');
  h.P._paintBuffer(); h.P._paintBuffer();
  assert.equal(bufferWrites.n, 1, 'buffer 100% written once');

  // A real change still paints immediately.
  h.P.ctx = { isLive: false };
  h.video.duration = 200; h.video.currentTime = 50;
  h.P._paintTime();
  assert.equal(h.els['p-time'].textContent, '0:50 / 3:20');
  assert.equal(h.els['p-fill'].style.width, '25%');
  assert.equal(timeWrites.n, 2);
  h.video.currentTime = 100;
  h.P._paintTime(); h.P._paintTime();
  assert.equal(h.els['p-fill'].style.width, '50%');
  assert.equal(fillWrites.n, 3, 'changed width written, repeat skipped');
});

test('hover tip: cached track rect, rAF-coalesced, latest position wins', () => {
  const h = loadPlayer();
  h.P.ctx = { isLive: false };
  let rectReads = 0;
  h.els['p-track'].getBoundingClientRect = () => {
    rectReads++;
    return { width: 600, height: 18, left: 0, top: 0, right: 600, bottom: 18 };
  };
  h.fireTrack('pointermove', { clientX: 150 });
  h.fireTrack('pointermove', { clientX: 300 });
  h.fireTrack('pointermove', { clientX: 450 });
  assert.equal(rectReads, 1, 'track measured once for the hover');
  assert.equal(h.rafQueue.length, 1, 'move burst coalesced to one frame');
  assert.equal(h.els['p-tip'].classList.contains('on'), false, 'nothing painted before the frame');
  h.flushRaf();
  assert.equal(h.els['p-tip'].textContent, '2:30', 'latest position (450/600 of 200s)');
  assert.equal(h.els['p-tip'].style.left, '75%');
  assert.equal(h.els['p-tip'].classList.contains('on'), true);
  h.fireTrack('pointermove', { clientX: 300 });
  h.flushRaf();
  assert.equal(rectReads, 1, 'rect still cached within the same hover');
  assert.equal(h.els['p-tip'].textContent, '1:40');
  h.fireTrack('pointerleave', {});
  assert.equal(h.els['p-tip'].classList.contains('on'), false, 'leave hides the tip');
  h.fireTrack('pointermove', { clientX: 300 });
  assert.equal(rectReads, 2, 'leave invalidates the cached rect');
  h.flushRaf();
});

test('scrub: track rect measured once for the whole gesture', () => {
  const h = loadPlayer();
  h.P.ctx = { isLive: false };
  let rectReads = 0;
  h.els['p-track'].getBoundingClientRect = () => {
    rectReads++;
    return { width: 600, height: 18, left: 0, top: 0, right: 600, bottom: 18 };
  };
  const docMove = [];
  const origDocAdd = h.sandbox.document.addEventListener;
  // Capture the document-level scrub handlers player.js registers.
  const docListeners = {};
  h.sandbox.document.addEventListener = (type, fn) => {
    (docListeners[type] = docListeners[type] || []).push(fn);
  };
  h.fireTrack('pointerdown', { clientX: 300 });
  h.sandbox.document.addEventListener = origDocAdd;
  (docListeners.pointermove || []).forEach((fn) => docMove.push(fn));
  assert.equal(docMove.length, 1);
  docMove[0]({ clientX: 450 });
  docMove[0]({ clientX: 150 });
  assert.equal(h.els['p-fill'].style.width, '25%');
  assert.equal(rectReads, 1, 'no rect read per scrub move');
  (docListeners.pointerup || []).forEach((fn) => fn({ clientX: 150 }));
  assert.equal(h.video.currentTime, 50, 'release seeks to the picked ratio');
  assert.equal(rectReads, 1, 'release reuses the gesture rect');
});

test('mini drag: transform during, cached size, commit + save on release', () => {
  const h = loadPlayer();
  let rectReads = 0;
  h.root.getBoundingClientRect = () => {
    rectReads++;
    const left = parseFloat(h.root.style.left) || 1064;
    const top = parseFloat(h.root.style.top) || 648;
    return { width: 360, height: 236, left, top, right: left + 360, bottom: top + 236 };
  };
  h.P.ctx = { title: 'Team A vs Team B', isLive: true };
  h.P._enterMini();
  rectReads = 0;
  h.fire('pointerdown', { button: 0, pointerId: 3, target: h.video, clientX: 1200, clientY: 700 });
  assert.equal(rectReads, 1, 'measured once at drag start');
  h.fire('pointermove', { buttons: 1, pointerId: 3, target: h.video, clientX: 800, clientY: 500 });
  h.fire('pointermove', { buttons: 1, pointerId: 3, target: h.video, clientX: 200, clientY: 200 });
  assert.equal(rectReads, 1, 'no rect read per drag move');
  assert.equal(h.root.style.transform, 'translate(-1000px, -500px)');
  assert.equal(h.root.style.left, '', 'left/top untouched mid-drag');
  h.fire('pointerup', { button: 0, pointerId: 3, target: h.video, clientX: 200, clientY: 200 });
  assert.equal(rectReads, 1, 'release commits without a rect read');
  assert.equal(h.root.style.left, '64px');
  assert.equal(h.root.style.top, '148px');
  assert.equal(h.root.style.transform, '');
  assert.deepEqual(JSON.parse(h.sandbox.localStorage.getItem('vertex.miniPlayerPos')), { x: 64, y: 148 });
});

test('mini resize: clamp paints now, save debounced, drag save wins', async () => {
  const h = loadPlayer();
  h.root.getBoundingClientRect = () => {
    const left = parseFloat(h.root.style.left) || 1064;
    const top = parseFloat(h.root.style.top) || 648;
    return { width: 360, height: 236, left, top, right: left + 360, bottom: top + 236 };
  };
  h.P.ctx = { title: 'Team A vs Team B', isLive: true };
  h.P._enterMini();
  h.P._setMiniPos(1000, 600, true);
  const miniWrites = () => h.writes.filter(([k]) => k === 'vertex.miniPlayerPos').length;
  const before = miniWrites();

  h.sandbox.innerWidth = 1100; // box (360 wide) must clamp to x=740
  h.fireWin('resize');
  h.fireWin('resize');
  h.fireWin('resize');
  assert.equal(h.root.style.left, '740px', 'clamped immediately on resize');
  assert.equal(miniWrites(), before, 'no localStorage write per resize event');
  await sleep(350);
  assert.equal(miniWrites(), before + 1, 'one debounced save after settling');
  assert.deepEqual(JSON.parse(h.sandbox.localStorage.getItem('vertex.miniPlayerPos')), { x: 740, y: 600 });

  // A drag-end save before the debounce fires must not be
  // overwritten by the older resize spot.
  h.sandbox.innerWidth = 900;
  h.fireWin('resize');
  h.P._setMiniPos(100, 100, true);
  await sleep(350);
  assert.deepEqual(JSON.parse(h.sandbox.localStorage.getItem('vertex.miniPlayerPos')), { x: 100, y: 100 },
    'immediate save supersedes pending debounced save');
});

test('settings sheet: shortcut rows identical across re-renders, values update', () => {
  const h = loadPlayer();
  h.P.ctx = { title: 'Match', isLive: true, streamIndex: 0, streams: [{ label: 'Server 1' }] };
  h.P.menuOpen = true;
  h.P._renderMenu();
  const first = h.els.sheetBody.innerHTML;
  assert.match(first, /Keyboard shortcuts/);
  assert.equal((first.match(/p-sheet-row/g) || []).length, 17, 'all shortcut rows present');
  h.P.speed = 1.5;
  h.P._renderMenu();
  const second = h.els.sheetBody.innerHTML;
  const rows = (html) => html.slice(html.indexOf('id="keysList"'), html.indexOf('p-sheet-foot'));
  assert.equal(rows(second), rows(first), 'shortcut rows unchanged across re-renders');
  assert.match(second, /1\.5x|1\.5×/, 'speed value still updates in place of the old render');
});
