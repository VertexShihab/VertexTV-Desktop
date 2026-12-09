// VertexTV — player round features tests (media keys, channel
// zapping, quality badge, buffer presets, timeshift pause-live,
// vendor lazy-load). Run: node --test tests/player.features.test.js
//
// Loads the REAL src/player.js in a vm with a stub DOM (richer than
// the recovery harness: createElement/appendChild for the feature
// chrome, a fake mediaSession, captured keydown/video listeners)
// and fake Hls/dashjs/mpegts engines capturing their configs.
'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

// Objects built inside the vm realm fail deepStrictEqual on
// prototype identity alone; compare their JSON shape instead.
function eq(actual, expected, msg) {
  assert.equal(JSON.stringify(actual), JSON.stringify(expected), msg);
}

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
    getBoundingClientRect() { return { width: 640, height: 360, left: 0, top: 0, right: 640, bottom: 360 }; },
    contains() { return false; },
    play() { this.paused = false; return Promise.resolve(); },
    pause() { this.paused = true; },
    load() {}, canPlayType() { return ''; },
  };
}

function loadPlayer() {
  let nowMs = 0;
  const video = makeEl('video');
  video.currentTime = 100; video._bufEnd = 130;
  video._seekStart = 0; video._seekEnd = 128;
  video.buffered = { length: 1, start: () => video.currentTime, end: () => video._bufEnd };
  video.seekable = { length: 1, start: () => video._seekStart, end: () => video._seekEnd };
  video.readyState = 4; video.paused = true; video.ended = false;
  video.playbackRate = 1; video.muted = false; video.volume = 0.5; video.duration = NaN;
  video.videoWidth = 0; video.videoHeight = 0;
  const els = {};
  const shell = makeEl();
  const root = makeEl(); root.hidden = true;
  root.querySelector = () => shell;
  const store = new Map();
  const docListeners = {};
  const rafQueue = [];
  const mediaSession = {
    handlers: {}, metadata: null, playbackState: 'none', positionStates: [],
    setActionHandler(action, fn) { this.handlers[action] = fn; },
    setPositionState(state) { this.positionStates.push(state); },
  };
  const unrefTimeout = (fn, ms, ...a) => { const t = setTimeout(fn, ms, ...a); t.unref(); return t; };
  const unrefInterval = (fn, ms, ...a) => { const t = setInterval(fn, ms, ...a); t.unref(); return t; };
  const sandbox = {
    console, setTimeout: unrefTimeout, clearTimeout, setInterval: unrefInterval, clearInterval,
    addEventListener() {}, removeEventListener() {},
    performance: { now: () => nowMs },
    requestAnimationFrame: (fn) => { rafQueue.push(fn); return rafQueue.length; },
    localStorage: {
      getItem: (k) => (store.has(k) ? store.get(k) : null),
      setItem: (k, v) => store.set(k, String(v)),
      removeItem: (k) => store.delete(k),
    },
    navigator: { mediaSession },
    MediaMetadata: class { constructor(init) { Object.assign(this, init); } },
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
  vm.runInContext(fs.readFileSync(path.join(__dirname, '..', 'src', 'player.js'), 'utf8'), sandbox, { filename: 'player.js' });
  const P = sandbox.VertexPlayer;
  assert.ok(P, 'player.js must expose window.VertexPlayer');
  const calls = { toast: [] };
  P._toast = (m) => calls.toast.push(m);
  const key = (code, extra) => {
    const e = { code, target: { tagName: 'BODY' }, preventDefault() { this.defaultPrevented = true; }, ...(extra || {}) };
    (docListeners.keydown || []).forEach((fn) => fn(e));
    return e;
  };
  const fireVideo = (type) => (video._listeners[type] || []).forEach((fn) => fn());
  return {
    P, video, els, root, shell, sandbox, calls, store, mediaSession, key, fireVideo, rafQueue,
    advance: (ms) => { nowMs += ms; },
  };
}

function fakeHls(sandbox) {
  const state = { instances: [] };
  sandbox.Hls = class {
    static isSupported() { return true; }
    constructor(config) { this.config = config; this.levels = []; this.liveSyncPosition = NaN; state.instances.push(this); }
    loadSource(url) { this.url = url; } attachMedia() {} destroy() {}
    on() {} startLoad() {} recoverMediaError() {}
  };
  sandbox.Hls.Events = { MANIFEST_PARSED: 'mp', FRAG_LOADED: 'fl', LEVEL_SWITCHED: 'ls', ERROR: 'error' };
  sandbox.Hls.ErrorTypes = { NETWORK_ERROR: 'networkError', MEDIA_ERROR: 'mediaError', OTHER_ERROR: 'otherError' };
  return state;
}

function fakeDash(sandbox) {
  const state = { settings: [], initialized: null };
  const player = {
    setProtectionData() {},
    updateSettings(s) { state.settings.push(s); },
    initialize(v, url, autoplay) { state.initialized = { url, autoplay }; },
    on() {}, reset() {},
    getRepresentationsByType() { return []; },
  };
  state.player = player;
  const MediaPlayer = () => ({ create: () => player });
  MediaPlayer.events = { STREAM_INITIALIZED: 'si', QUALITY_CHANGE_RENDERED: 'qcr', ERROR: 'err' };
  sandbox.dashjs = { supportsMediaSource: () => true, MediaPlayer };
  return state;
}

function fakeMpegts(sandbox) {
  const state = { calls: [], loaded: 0 };
  sandbox.mpegts = {
    isSupported: () => true,
    Events: { ERROR: 'error', LOADING_COMPLETE: 'lc' },
    createPlayer(...args) {
      state.calls.push(args);
      return {
        attachMediaElement() {}, load() { state.loaded++; }, on() {}, destroy() {},
      };
    },
  };
  return state;
}

function liveCtx(P, extra) {
  P.ctx = { title: 'Match', sub: 'League', isLive: true, streamIndex: 0,
    streams: [{ label: 'A', available: true }], ...(extra || {}) };
  P._gen = 1;
}

/* ------------------------------ buffer presets ------------------------------ */

test('HLS buffer presets: balanced is the Sportzfy v32 class mapping', async () => {
  const { P, sandbox, store } = loadPlayer();
  const hls = fakeHls(sandbox);
  liveCtx(P);
  const common = {
    backBufferLength: 300, startLevel: -1, capLevelToPlayerSize: true,
    abrBandWidthFactor: 0.9, abrBandWidthUpFactor: 0.75,
    fragLoadingMaxRetry: 6, lowLatencyMode: false, maxLiveSyncPlaybackRate: 1,
  };
  await P._attachHls('u1', 1);
  eq(hls.instances[0].config, { ...common,
    maxBufferLength: 60, maxMaxBufferLength: 120,
    maxBufferSize: 90 * 1000 * 1000, liveSyncDuration: 16, fragLoadingTimeOut: 15000 });
  store.set('vertex.bufferPref', 'low');
  await P._attachHls('u2', 1);
  eq(hls.instances[1].config, { ...common,
    maxBufferLength: 15, maxMaxBufferLength: 30,
    maxBufferSize: 30 * 1000 * 1000, liveSyncDuration: 10, fragLoadingTimeOut: 15000 });
  store.set('vertex.bufferPref', 'high');
  await P._attachHls('u3', 1);
  eq(hls.instances[2].config, { ...common,
    maxBufferLength: 90, maxMaxBufferLength: 180,
    maxBufferSize: 120 * 1000 * 1000, liveSyncDuration: 24, fragLoadingTimeOut: 15000 });
  store.set('vertex.bufferPref', 'nonsense');
  assert.equal(P._bufferPref(), 'balanced', 'unknown pref falls back to balanced');
});

test('DASH buffer presets: balanced liveDelay 16, top buffer 50', async () => {
  const { P, sandbox, store } = loadPlayer();
  const dash = fakeDash(sandbox);
  liveCtx(P);
  await P._attachDash('u1', 1, null);
  eq(dash.settings[0], {
    streaming: {
      delay: { liveDelay: 16 },
      buffer: { bufferTimeAtTopQuality: 50, bufferTimeDefault: 30 },
      liveCatchup: { enabled: false },
      abr: { initialBitrate: { video: 1000, audio: 128 } },
    },
  });
  assert.equal(P._liveDelayS, 16, 'live-position maths follows the attached delay');
  store.set('vertex.bufferPref', 'high');
  await P._attachDash('u2', 1, null);
  assert.equal(dash.settings[1].streaming.delay.liveDelay, 20);
  eq(dash.settings[1].streaming.buffer,
    { bufferTimeAtTopQuality: 60, bufferTimeDefault: 40 });
  store.set('vertex.bufferPref', 'low');
  await P._attachDash('u3', 1, null);
  assert.equal(dash.settings[2].streaming.delay.liveDelay, 8);
  eq(dash.settings[2].streaming.buffer,
    { bufferTimeAtTopQuality: 15, bufferTimeDefault: 10 });
});

test('mpegts buffer presets: balanced passes no config, low/high resize the stash', async () => {
  const { P, sandbox, store } = loadPlayer();
  const ts = fakeMpegts(sandbox);
  liveCtx(P);
  await P._attachMpegTs('u1', 1);
  assert.equal(ts.calls[0].length, 1, 'balanced = the v0.4.2 createPlayer call, no config argument');
  assert.ok(P.mpegts && ts.loaded === 1, 'TS still attaches and loads');
  store.set('vertex.bufferPref', 'low');
  await P._attachMpegTs('u2', 1);
  eq(ts.calls[1][1], { enableStashBuffer: true, stashInitialSize: 128 * 1024 });
  store.set('vertex.bufferPref', 'high');
  await P._attachMpegTs('u3', 1);
  eq(ts.calls[2][1], { enableStashBuffer: true, stashInitialSize: 1024 * 1024 });
});

test('setBufferPref persists, normalises, and nudges a running DASH/HLS buffer', () => {
  const { P, store } = loadPlayer();
  const dashSettings = [];
  P.dash = { updateSettings: (s) => dashSettings.push(s) };
  P.hls = { config: { maxBufferLength: 30 } };
  assert.equal(P.setBufferPref('high'), 'high');
  assert.equal(store.get('vertex.bufferPref'), 'high');
  eq(dashSettings[0].streaming.buffer,
    { bufferTimeAtTopQuality: 60, bufferTimeDefault: 40 });
  assert.equal(P.hls.config.maxBufferLength, 90);
  assert.equal(P.hls.config.maxMaxBufferLength, 180);
  assert.equal(P.hls.config.backBufferLength, 300);
  assert.equal(P.setBufferPref('bogus'), 'balanced');
  assert.equal(store.get('vertex.bufferPref'), 'balanced');
});

/* ------------------------------ vendor lazy-load ------------------------------ */

test('attach awaits __loadVendor; close during the load aborts the attach', async () => {
  const { P, sandbox } = loadPlayer();
  const hls = fakeHls(sandbox);
  liveCtx(P);
  let release;
  const kinds = [];
  sandbox.__loadVendor = (kind) => { kinds.push(kind); return new Promise((r) => { release = r; }); };
  const pending = P._attachHls('u1', 1);
  assert.equal(hls.instances.length, 0, 'no engine constructed before the vendor loads');
  P._stopPlayback(); // close / switch while the script is loading
  release();
  await pending;
  eq(kinds, ['hls']);
  assert.equal(hls.instances.length, 0, 'stale attach must not construct over the teardown');
  assert.equal(P.hls, null);
});

test('server switch during vendor load: only the newest attach constructs', async () => {
  const { P, sandbox } = loadPlayer();
  const hls = fakeHls(sandbox);
  liveCtx(P);
  const releases = [];
  sandbox.__loadVendor = () => new Promise((r) => releases.push(r));
  const first = P._attachHls('old-server', 1);
  const second = P._attachHls('new-server', 1); // same gen: server switch
  releases.forEach((r) => r());
  await Promise.all([first, second]);
  assert.equal(hls.instances.length, 1, 'exactly one engine constructed');
  assert.equal(hls.instances[0].url, 'new-server');
});

test('vendor load failure falls through to the unsupported-engine path', async () => {
  const { P, sandbox, calls } = loadPlayer();
  liveCtx(P);
  sandbox.__loadVendor = () => Promise.reject(new Error('script 404'));
  let errors = 0;
  P._showError = () => { errors++; };
  await P._attachDash('u1', 1, null); // no dashjs global either
  assert.equal(errors, 1);
  void calls;
});

/* ------------------------------ media keys ------------------------------ */

test('mediaSession registers on open (no track handlers without zap) and clears on close', async () => {
  const { P, sandbox, mediaSession, video } = loadPlayer();
  fakeHls(sandbox);
  const stream = { label: 'A', available: true, resolve: async () => ({ proxy_url: 'u', kind: 'hls' }) };
  await P.open({ title: 'Arsenal vs Chelsea', sub: 'Premier League', isLive: true, streams: [stream] });
  assert.equal(typeof mediaSession.handlers.play, 'function');
  assert.equal(typeof mediaSession.handlers.pause, 'function');
  assert.equal(typeof mediaSession.handlers.stop, 'function');
  assert.equal(typeof mediaSession.handlers.seekto, 'function');
  assert.equal(mediaSession.handlers.nexttrack, null, 'no channel list: next/previous omitted');
  assert.equal(mediaSession.handlers.previoustrack, null);
  assert.equal(mediaSession.metadata.title, 'Arsenal vs Chelsea');
  assert.equal(mediaSession.metadata.artist, 'Premier League');
  assert.equal(mediaSession.metadata.album, 'VertexTV');

  video.paused = false;
  mediaSession.handlers.pause();
  assert.equal(video.paused, true, 'OS pause pauses through _toggle');
  assert.equal(P._userPaused, true);
  mediaSession.handlers.play();
  assert.equal(video.paused, false, 'OS play resumes through _toggle');

  P.close();
  assert.equal(mediaSession.handlers.play, null, 'handlers cleared on close');
  assert.equal(mediaSession.handlers.stop, null);
  assert.equal(mediaSession.metadata, null);
  assert.equal(mediaSession.playbackState, 'none');
});

test('mediaSession next/previous zap when the app provides __zap', async () => {
  const { P, sandbox, mediaSession } = loadPlayer();
  fakeHls(sandbox);
  const zapped = [];
  sandbox.__zap = {
    next: () => { zapped.push('next'); return 'BBC One'; },
    prev: () => { zapped.push('prev'); return 'ITV'; },
    goto: () => null,
    label: () => '12 · BBC One',
  };
  const stream = { label: 'A', available: true, resolve: async () => ({ proxy_url: 'u', kind: 'hls' }) };
  await P.open({ title: 'Channel', sub: '', isLive: true, streams: [stream] });
  assert.equal(typeof mediaSession.handlers.nexttrack, 'function');
  mediaSession.handlers.nexttrack();
  mediaSession.handlers.previoustrack();
  eq(zapped, ['next', 'prev']);
  P.close();
});

test('media position state: VOD timeline, 1s throttle + dedupe, live DVR window', () => {
  const { P, video, root, mediaSession } = loadPlayer();
  root.hidden = false;
  liveCtx(P, { isLive: false });
  video.duration = 600; video.currentTime = 60;
  P._mediaSyncPosition(true);
  eq(mediaSession.positionStates.at(-1),
    { duration: 600, position: 60, playbackRate: 1 });
  const sent = mediaSession.positionStates.length;
  video.currentTime = 61;
  P._mediaSyncPosition(false);
  assert.equal(mediaSession.positionStates.length, sent, 'non-forced sync inside 1s is throttled');
  video.currentTime = 60;
  P._mediaSyncPosition(true);
  assert.equal(mediaSession.positionStates.length, sent, 'identical state is deduped');

  // Live: window 1000..1300, live position 1280, playhead 1220.
  liveCtx(P);
  video.duration = NaN; video.currentTime = 1220;
  video._seekStart = 1000; video._seekEnd = 1300;
  P.hls = { liveSyncPosition: 1280, config: {} };
  P._mediaSyncPosition(true);
  eq(mediaSession.positionStates.at(-1),
    { duration: 280, position: 220, playbackRate: 1 });
});

/* ------------------------------ zapping keys ------------------------------ */

test('ArrowUp/Down: volume without zap, channel zap with zap', () => {
  const { P, sandbox, video, root, key, calls } = loadPlayer();
  root.hidden = false;
  liveCtx(P);
  key('ArrowUp');
  assert.equal(video.volume, 0.55, 'no zap: Up is volume, as before');
  const steps = [];
  sandbox.__zap = {
    next: () => { steps.push(1); return 'BBC One'; },
    prev: () => { steps.push(-1); return 'ITV'; },
    goto: () => null,
    label: () => '12 · BBC One',
  };
  key('ArrowUp');
  key('ArrowDown');
  eq(steps, [1, -1], 'Up = next channel, Down = previous');
  assert.equal(video.volume, 0.55, 'volume untouched while zapping');
  assert.match(calls.toast.join(' | '), /12 · BBC One/, 'overlay shows number + title from label()');
  void P;
});

test('digit entry accumulates, Enter commits, Escape cancels, unknown channel reported', () => {
  const { P, sandbox, root, key, calls } = loadPlayer();
  root.hidden = false;
  liveCtx(P);
  const gotos = [];
  sandbox.__zap = {
    next: () => null, prev: () => null,
    goto: (n) => { gotos.push(n); return n === 12 ? 'BBC One' : null; },
    label: () => null,
  };
  key('Digit1'); key('Digit2');
  assert.equal(P._zapDigits, '12');
  assert.match(calls.toast.at(-1), /Channel 12/);
  key('Enter');
  eq(gotos, [12]);
  assert.match(calls.toast.at(-1), /12 — BBC One/);
  key('Digit9'); key('Digit9'); key('Enter');
  assert.match(calls.toast.at(-1), /Channel 99 not found/);
  key('Digit5');
  key('Escape');
  assert.equal(P._zapDigits, '', 'Escape cancels the pending entry instead of closing');
  assert.equal(root.hidden, false, 'player still open after Escape-cancel');
});

test('digits do nothing without zap; Media* keydown fallback toggles/stops', () => {
  const { P, video, root, key } = loadPlayer();
  root.hidden = false;
  liveCtx(P);
  key('Digit3');
  assert.equal(P._zapDigits, '');
  video.paused = false;
  key('MediaPlayPause');
  assert.equal(video.paused, true);
  key('MediaPlay');
  assert.equal(video.paused, false);
  key('MediaPause');
  assert.equal(video.paused, true);
});

/* ------------------------------ quality badge ------------------------------ */

test('quality badge labels and painting (unknown hidden, mini hidden)', () => {
  const { P, video, root, shell } = loadPlayer();
  assert.equal(P._qualityLabel(3840, 2160), '4K');
  assert.equal(P._qualityLabel(1920, 1080), 'FHD');
  assert.equal(P._qualityLabel(1280, 720), 'HD');
  assert.equal(P._qualityLabel(854, 480), 'SD');
  assert.equal(P._qualityLabel(0, 0), '');
  const badge = shell.children.find((c) => c.className.includes('quality-badge'));
  assert.ok(badge, 'badge element built into the player shell');
  root.hidden = false;
  liveCtx(P);
  video.videoWidth = 1920; video.videoHeight = 1080;
  P._paintQualityBadge();
  assert.equal(badge.hidden, false);
  assert.equal(badge.textContent, 'FHD 1080p');
  video.videoWidth = 1280; video.videoHeight = 720;
  P._paintQualityBadge();
  assert.equal(badge.textContent, 'HD 720p', 'badge follows the rendered size');
  P.mini = true; P._badgeDims = '';
  P._paintQualityBadge();
  assert.equal(badge.hidden, true, 'hidden in mini mode');
  P.mini = false;
  video.videoWidth = 0; video.videoHeight = 0;
  P._paintQualityBadge();
  assert.equal(badge.hidden, true, 'hidden while the size is unknown');
});

/* ------------------------------ timeshift ------------------------------ */

function timeshiftSetup() {
  const h = loadPlayer();
  const { P, video, root } = h;
  root.hidden = false;
  liveCtx(P);
  video.duration = NaN;
  video._seekStart = 1000; video._seekEnd = 1300;
  video.currentTime = 1280; video.paused = false;
  P.hls = { liveSyncPosition: 1280, config: {} };
  return h;
}

test('timeshift: pause live, resume behind live with indicator; nudge and Go Live', () => {
  const { P, video, shell, calls } = timeshiftSetup();
  P._toggle(); // user pauses at the live position
  assert.equal(video.paused, true);
  eq(P._pausePoint, { t: 1280 });
  // A minute passes: the window and live position slide forward.
  video._seekStart = 1060; video._seekEnd = 1360; P.hls.liveSyncPosition = 1340;
  P._toggle(); // resume
  assert.equal(video.paused, false);
  assert.equal(video.currentTime, 1280, 'resumes at the pause point, not the live edge');
  assert.equal(P._behindLive, true);
  assert.equal(Math.round(P._behindSeconds()), 60);
  assert.match(calls.toast.join(' | '), /Behind live by 1:00/);
  const bar = shell.children.find((c) => c.children.length === 2);
  assert.ok(bar, 'behind-live pill built');
  assert.equal(bar.style.display, 'flex');
  assert.equal(bar.children[0].textContent, 'Behind live 1:00');

  P.nudge(-10);
  assert.equal(video.currentTime, 1270, 'Left/Right seek inside the DVR window while behind');
  P.nudge(1000);
  assert.equal(video.currentTime, 1340, 'forward seek clamps to the live position');
  assert.equal(P._behindLive, false, 'catching up ends timeshift');

  // Behind again, then the Go Live button.
  video.currentTime = 1200; P._setBehindLive(true);
  bar.children[1].onclick();
  assert.equal(video.currentTime, 1340);
  assert.equal(P._behindLive, false);
  assert.equal(bar.style.display, 'none');
});

test('timeshift: pause point expired from the window jumps to live; short pause just plays', () => {
  const { P, video, calls } = timeshiftSetup();
  P._toggle(); // pause at 1280
  video._seekStart = 1290; video._seekEnd = 1590; P.hls.liveSyncPosition = 1570;
  P._toggle();
  assert.equal(video.currentTime, 1570, 'expired pause point: jump to the live position');
  assert.equal(P._behindLive, false);
  assert.match(calls.toast.join(' | '), /Jumped to live/);

  const h2 = timeshiftSetup();
  h2.P._toggle(); // pause at 1280
  h2.video._seekEnd = 1302; h2.P.hls.liveSyncPosition = 1282; // 2 s later
  h2.P._toggle();
  assert.equal(h2.P._behindLive, false, 'a 2s pause is not behind-live mode');
  assert.equal(h2.video.currentTime, 1280, 'playhead untouched');
});

test('timeshift DASH: liveCatchup stays disabled (1x lock) behind and at live', () => {
  const { P, video, root } = loadPlayer();
  root.hidden = false;
  liveCtx(P);
  video.duration = NaN;
  video._seekStart = 1000; video._seekEnd = 1300;
  P._liveDelayS = 12; // live position = 1288
  video.currentTime = 1288; video.paused = false;
  const settings = [];
  P.dash = { updateSettings: (s) => settings.push(s) };
  P._toggle();
  video._seekStart = 1060; video._seekEnd = 1360; // live position 1348
  P._toggle();
  assert.equal(P._behindLive, true);
  assert.equal(Math.round(P._behindSeconds()), 60);
  eq(settings.at(-1), { streaming: { liveCatchup: { enabled: false } } });
  P._goLive();
  assert.equal(video.currentTime, 1348);
  eq(settings.at(-1), { streaming: { liveCatchup: { enabled: false } } });
});

test('timeshift TS limit: no pause point, no behind-live, pause/resume untouched', () => {
  const { P, video, root } = loadPlayer();
  root.hidden = false;
  liveCtx(P);
  video.duration = NaN; video.currentTime = 500; video.paused = false;
  P.mpegts = { destroy() {} };
  P._toggle();
  assert.equal(P._pausePoint, null, 'raw TS has no DVR window to record');
  P._toggle();
  assert.equal(P._behindLive, false);
  assert.equal(video.currentTime, 500);
});

test('watchdog: playing behind live is not a stall; trip 2 never resyncs timeshift away', () => {
  const { P, video, advance } = timeshiftSetup();
  video.currentTime = 1200; video._bufEnd = 1360; video.paused = false; video.readyState = 4;
  P._setBehindLive(true);
  P._watchLastAdvance = 0; P._watchPrevTime = 1200; P._watchPrevAt = 0;
  P._watchLastBuf = 1360; P._watchTrips = 0; P._diag = { tFirstFrame: 1 };
  advance(2000);
  video.currentTime = 1202; // advancing normally, 138 s behind the edge
  P._watchdogTick();
  assert.equal(P._watchTrips, 0, 'normal advance behind live does not trip');

  let resyncs = 0;
  P._resyncLive = () => { resyncs++; };
  P._armStallTimer = () => {};
  P._watchTrips = 1;
  P._watchdogTrip(10000); // trip 2 with huge drift
  assert.equal(P._watchTrips, 2);
  assert.equal(resyncs, 0, 'trip 2 must not discard the user-chosen position');
});

test('_seekTo: VOD clamp; live window-relative seek enters/leaves timeshift', () => {
  const { P, video } = timeshiftSetup();
  // VOD clamp needs a VOD context: on a live context a finite
  // duration is the playlist length and _seekTo uses the DVR
  // window scale instead (player.dvr.test.js).
  P.ctx.isLive = false;
  video.duration = 600;
  P._seekTo(9999);
  assert.equal(video.currentTime, 600);
  P.ctx.isLive = true;
  video.duration = NaN;
  P._seekTo(220); // window 1000..1300, live position 1280 -> target 1220
  assert.equal(video.currentTime, 1220);
  assert.equal(P._behindLive, true);
  P._seekTo(280); // the live position itself
  assert.equal(video.currentTime, 1280);
  assert.equal(P._behindLive, false);
});

/* ------------------------------ optimisation ------------------------------ */

test('timeupdate painting is rAF-coalesced', () => {
  const { P, video, root, els, fireVideo, rafQueue } = loadPlayer();
  root.hidden = false;
  liveCtx(P, { isLive: false });
  video.duration = 60; video.currentTime = 10; video.paused = false;
  fireVideo('timeupdate');
  fireVideo('timeupdate');
  fireVideo('timeupdate');
  assert.equal(rafQueue.length, 1, 'a burst of timeupdates schedules one paint');
  rafQueue[0]();
  assert.equal(els['p-time'].textContent, '0:10 / 1:00');
  void P;
});
