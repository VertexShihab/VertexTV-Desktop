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
  return { P: sandbox.VertexPlayer, video, root, shell, fire, els };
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
  h.fire('mousemove', { target: h.video, clientX: 804, clientY: 453 });
  assert.equal(h.root.classList.contains('idle'), true, 'jitter keeps it hidden');
  h.fire('mousemove', { target: h.video, clientX: 900, clientY: 500 });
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
  assert.equal(h.els['p-time'].textContent, 'LIVE');
  assert.equal(h.els['p-fill'].style.width, '100%');
  assert.equal(h.els['p-thumb'].style.left, '100%');
  h.P._paintBuffer();
  assert.equal(h.els['p-buffer'].style.width, '100%');
});

test('behind-live timeshift keeps its window position; VOD unchanged', () => {
  const h = loadPlayer();
  h.P.ctx = { isLive: true };
  h.video.duration = Infinity;
  h.video.seekable = { length: 1, start: () => 1000, end: () => 2000 };
  h.video.currentTime = 1500;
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
