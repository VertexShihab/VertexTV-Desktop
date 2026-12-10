// VertexTV — Sportzfy-style DVR seekbar tests (5-minute window).
// Run: node --test tests/player.dvr.test.js
//
// Loads the REAL src/player.js in a vm with a stub DOM. Fixtures are
// shaped like the data the player actually consumes per engine:
//   HLS  — hls.js level details (parsed playlist: fragments with
//          start/duration, live flag) + liveSyncPosition; the
//          element seekable range is deliberately narrower (MSE
//          buffered range) to prove the manifest window wins.
//   DASH — dash.js exposes the MPD timeShiftBufferDepth through the
//          element seekable range (dash.js 5.x has no DVR-window
//          API); live position trails the edge by liveDelay.
//   TS   — mpegts.js: no seekable DVR window, honest pinned state.
// No stream URLs or keys anywhere in these fixtures.
'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

function eq(actual, expected, msg) {
  assert.equal(JSON.stringify(actual), JSON.stringify(expected), msg);
}

function makeEl(tag) {
  const listeners = {};
  return {
    tagName: (tag || 'DIV').toUpperCase(),
    hidden: false, textContent: '', innerHTML: '', value: '', dataset: {},
    className: '', children: [], _listeners: listeners, _attrs: {},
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
    removeEventListener() {},
    setAttribute(k, val) { this._attrs[k] = String(val); },
    getAttribute(k) { return k in this._attrs ? this._attrs[k] : null; },
    removeAttribute() {}, offsetWidth: 0, offsetHeight: 0,
    // Track box: 600 px wide starting at x=0, so clientX maps
    // straight onto the seek ratio (300 px = 0.5).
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
  video.currentTime = 0; video._bufEnd = 0;
  video._seekStart = 0; video._seekEnd = 0; video._seekLen = 0;
  video.buffered = { length: 1, start: () => video.currentTime, end: () => video._bufEnd };
  video.seekable = {
    get length() { return video._seekLen; },
    start: () => video._seekStart, end: () => video._seekEnd,
  };
  video.readyState = 4; video.paused = false; video.ended = false;
  video.playbackRate = 1; video.muted = false; video.volume = 0.5;
  video.duration = Infinity; video.videoWidth = 0; video.videoHeight = 0;
  const els = {};
  const shell = makeEl();
  const root = makeEl(); root.hidden = false;
  root.querySelector = () => shell;
  const store = new Map();
  const docListeners = {};
  const unrefTimeout = (fn, ms, ...a) => { const t = setTimeout(fn, ms, ...a); t.unref(); return t; };
  const unrefInterval = (fn, ms, ...a) => { const t = setInterval(fn, ms, ...a); t.unref(); return t; };
  const sandbox = {
    console, setTimeout: unrefTimeout, clearTimeout, setInterval: unrefInterval, clearInterval,
    addEventListener() {}, removeEventListener() {},
    performance: { now: () => 0 },
    requestAnimationFrame: (fn) => { fn(); return 1; },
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
  const P = sandbox.VertexPlayer;
  assert.ok(P, 'player.js must expose window.VertexPlayer');
  const calls = { toast: [] };
  P._toast = (m) => calls.toast.push(m);
  P.ctx = { title: 'Match', sub: 'League', isLive: true, streamIndex: 0,
    streams: [{ label: 'A', available: true }, { label: 'B', available: true }] };
  P._gen = 1;
  const fireTrack = (type, e) => (els['p-track']._listeners[type] || []).forEach((fn) => fn(e));
  const fireDoc = (type, e) => (docListeners[type] || []).forEach((fn) => fn(e));
  const scrubTo = (clientX) => {
    fireTrack('pointerdown', { clientX });
    fireDoc('pointerup', { clientX });
  };
  return { P, video, els, root, shell, sandbox, calls, scrubTo, fireTrack };
}

// hls.js parsed-playlist fixture: `count` fragments of `segS`
// starting at `startAt` (element timeline), live playlist.
function hlsDetails(startAt, count, segS) {
  const fragments = [];
  for (let i = 0; i < count; i++) {
    fragments.push({ start: startAt + i * segS, duration: segS });
  }
  return { live: true, targetduration: segS, totalduration: count * segS, fragments };
}

// HLS server with a 6-minute playlist window (90 x 4 s from 1000,
// edge 1360), live sync position 1348 (3 segments behind edge).
// Element seekable is only the buffered tail (1300..1360).
function hlsDvrSetup() {
  const h = loadPlayer();
  const { P, video } = h;
  video._seekLen = 1; video._seekStart = 1300; video._seekEnd = 1360;
  video.currentTime = 1348; video._bufEnd = 1360;
  P.hls = {
    liveSyncPosition: 1348, currentLevel: 0, config: {},
    levels: [{ details: hlsDetails(1000, 90, 4) }],
  };
  return h;
}

test('HLS manifest window: parsed from level details, capped at 5 minutes', () => {
  const { P } = hlsDvrSetup();
  eq(P._hlsManifestWindow(hlsDetails(1000, 90, 4)), { start: 1000, end: 1360 });
  assert.equal(P._hlsManifestWindow(null), null);
  assert.equal(P._hlsManifestWindow({ fragments: [] }), null);
  assert.equal(P._hlsManifestWindow({ fragments: [{ start: NaN, duration: 4 }] }), null);
  const dvr = P._dvrWindow();
  assert.equal(dvr.source, 'hls-manifest');
  assert.equal(dvr.rawStart, 1000, 'manifest window, not the narrow buffered seekable');
  assert.equal(dvr.end, 1348, 'live position is the right edge');
  assert.equal(dvr.start, 1048, 'start capped to live position - 300 s');
  assert.equal(dvr.span, 300);
  assert.equal(dvr.capped, true);
});

test('HLS short playlist: honest smaller window, no fake 5 minutes', () => {
  const { P, video } = loadPlayer();
  // 8 x 6 s playlist from 2000 (edge 2048), sync position 2030.
  video._seekLen = 1; video._seekStart = 2000; video._seekEnd = 2048;
  video.currentTime = 2030;
  P.hls = { liveSyncPosition: 2030, currentLevel: 0, config: {},
    levels: [{ details: hlsDetails(2000, 8, 6) }] };
  const dvr = P._dvrWindow();
  assert.equal(dvr.start, 2000);
  assert.equal(dvr.span, 30, 'window is what the manifest holds: 30 s behind live');
  assert.equal(dvr.capped, false);
});

test('at live edge: thumb pinned far right, LIVE label, seekbar enabled', () => {
  const { P, els } = hlsDvrSetup();
  P._paintTime();
  assert.equal(els['p-time'].textContent, 'LIVE');
  assert.equal(els['p-fill'].style.width, '100%');
  assert.equal(els['p-thumb'].style.left, '100%');
  assert.equal(els['p-track'].classList.contains('dvr'), true);
  assert.equal(els['p-track'].getAttribute('aria-disabled'), 'false');
});

test('scrub back from live enters timeshift; scrub to right edge returns to live', () => {
  const { P, video, els, scrubTo } = hlsDvrSetup();
  scrubTo(300); // ratio 0.5 of the 300 s window: 150 s behind
  assert.equal(video.currentTime, 1198);
  assert.equal(P._behindLive, true);
  assert.equal(els['p-time'].textContent, '-02:30 / 05:00 behind live');
  assert.equal(els['p-thumb'].style.left, '50%');
  scrubTo(600); // far right edge
  assert.equal(video.currentTime, 1348, 'right edge is the live position');
  assert.equal(P._behindLive, false);
  assert.equal(els['p-time'].textContent, 'LIVE');
  assert.equal(els['p-thumb'].style.left, '100%');
});

test('scrub clamps: past-left clamps to window start, near-live snaps to live', () => {
  const { P, video, scrubTo } = hlsDvrSetup();
  scrubTo(-50);
  assert.equal(video.currentTime, 1048, 'clamped to the 5-minute window start');
  assert.equal(P._behindLive, true);
  scrubTo(595); // ~2.5 s behind: inside the snap-to-live band
  assert.equal(video.currentTime, 1348);
  assert.equal(P._behindLive, false);
});

test('arrow nudge from live edge seeks back into DVR and forward to live', () => {
  const { P, video } = hlsDvrSetup();
  P.nudge(-10);
  assert.equal(video.currentTime, 1338);
  assert.equal(P._behindLive, true);
  P.nudge(-1000);
  assert.equal(video.currentTime, 1048, 'backward nudge clamps to window start');
  P.nudge(1000);
  assert.equal(video.currentTime, 1348, 'forward nudge clamps to live position');
  assert.equal(P._behindLive, false);
  P.nudge(10);
  assert.equal(video.currentTime, 1348, 'forward at live is a no-op, never past live');
});

test('Go Live pill returns to live from behind (existing UI only)', () => {
  const { P, video, els, shell, scrubTo } = hlsDvrSetup();
  scrubTo(0);
  assert.equal(P._behindLive, true);
  const bar = shell.children.find((c) => c.children.length === 2);
  assert.ok(bar, 'behind-live pill built');
  assert.equal(bar.style.display, 'flex');
  bar.children[1].onclick(); // Go Live button
  assert.equal(video.currentTime, 1348);
  assert.equal(P._behindLive, false);
  // No new UI: the seek-row label is not a control, server change
  // stays in player settings (no chips row in the player).
  assert.equal(els['p-time'].onclick, undefined);
});

test('DASH timeshift buffer: seekable depth capped at 5 minutes, liveDelay edge', () => {
  const { P, video, els, scrubTo } = loadPlayer();
  // MPD timeShiftBufferDepth 30 min: seekable 0..1800, liveDelay 12.
  video._seekLen = 1; video._seekStart = 0; video._seekEnd = 1800;
  video.currentTime = 1788; video._bufEnd = 1800;
  const settings = [];
  P.dash = { updateSettings: (s) => settings.push(s) };
  P._liveDelayS = 12;
  const dvr = P._dvrWindow();
  assert.equal(dvr.source, 'seekable');
  assert.equal(dvr.end, 1788, 'live position trails the edge by liveDelay');
  assert.equal(dvr.start, 1488);
  assert.equal(dvr.span, 300);
  P._paintTime();
  assert.equal(els['p-thumb'].style.left, '100%', 'pinned right at live');
  scrubTo(0);
  assert.equal(video.currentTime, 1488);
  assert.equal(P._behindLive, true);
  eq(settings.at(-1), { streaming: { liveCatchup: { enabled: false } } },
    'liveCatchup off while behind so dash.js cannot drag back to edge');
  P._goLive();
  assert.equal(video.currentTime, 1788);
  eq(settings.at(-1), { streaming: { liveCatchup: { enabled: false } } });
});

test('unsupported: no window / tiny window / raw TS stay pinned and disabled', () => {
  // No seekable at all (pre-manifest or non-DVR server).
  let h = loadPlayer();
  h.video.currentTime = 500;
  assert.equal(h.P._dvrWindow(), null);
  h.P._paintTime();
  assert.equal(h.els['p-time'].textContent, 'LIVE');
  assert.equal(h.els['p-thumb'].style.left, '100%', 'pinned far right');
  assert.equal(h.els['p-track'].classList.contains('no-dvr'), true);
  assert.equal(h.els['p-track'].getAttribute('aria-disabled'), 'true');
  h.scrubTo(0);
  assert.equal(h.video.currentTime, 500, 'scrub does nothing: no fake seek');
  h.P.nudge(-10);
  assert.equal(h.video.currentTime, 500, 'nudge does nothing without a window');

  // Tiny window (6 s behind live): below the useful minimum.
  h = loadPlayer();
  h.video._seekLen = 1; h.video._seekStart = 1000; h.video._seekEnd = 1012;
  h.video.currentTime = 1006;
  h.P.hls = { liveSyncPosition: 1006, currentLevel: 0, config: {},
    levels: [{ details: hlsDetails(1000, 2, 6) }] };
  assert.equal(h.P._dvrWindow(), null, 'window under the minimum is not seekable');
  h.scrubTo(0);
  assert.equal(h.video.currentTime, 1006);

  // Raw TS: seekable may report buffered data, still no DVR.
  h = loadPlayer();
  h.video._seekLen = 1; h.video._seekStart = 0; h.video._seekEnd = 900;
  h.video.currentTime = 880;
  h.P.mpegts = { destroy() {} };
  assert.equal(h.P._dvrWindow(), null);
  h.P._paintTime();
  assert.equal(h.els['p-thumb'].style.left, '100%');
  h.scrubTo(0);
  assert.equal(h.video.currentTime, 880);
});

test('server switch recalculates: reset pins disabled, new server window rules', () => {
  const { P, video, els, scrubTo } = hlsDvrSetup();
  P._paintTime();
  assert.equal(els['p-track'].classList.contains('dvr'), true);
  // Switch: _loadStream -> _stopPlayback -> _resetTimeshift. The old
  // server window must not stay painted over the new server.
  P._resetTimeshift();
  assert.equal(els['p-thumb'].style.left, '100%', 'pinned while the new server loads');
  assert.equal(els['p-track'].classList.contains('no-dvr'), true);
  assert.equal(els['p-time'].textContent, 'LIVE');
  // New server: DASH with only a 60 s timeshift buffer.
  P.hls = null;
  P.dash = { updateSettings() {} };
  P._liveDelayS = 12;
  video._seekLen = 1; video._seekStart = 5000; video._seekEnd = 5072;
  video.currentTime = 5060;
  const dvr = P._dvrWindow();
  assert.equal(dvr.span, 60, 'window recalculated from the new server');
  P._paintTime();
  assert.equal(els['p-track'].classList.contains('dvr'), true);
  scrubTo(0);
  assert.equal(video.currentTime, 5000);
  // Switch again to a server with no DVR: honest disabled state.
  P._resetTimeshift();
  P.dash = null; P.mpegts = { destroy() {} };
  video._seekLen = 0;
  P._paintTime();
  assert.equal(els['p-track'].classList.contains('no-dvr'), true);
  assert.equal(els['p-thumb'].style.left, '100%');
});

test('finite-duration live (EVENT/MSE) uses the DVR window, not VOD maths', () => {
  const { P, video, scrubTo } = hlsDvrSetup();
  video.duration = 1360; // some engines report the playlist length
  P._paintTime();
  assert.equal(video.currentTime, 1348);
  scrubTo(300);
  assert.equal(video.currentTime, 1198, 'scrub maps onto the DVR window');
  assert.equal(P._behindLive, true);
  P._seekTo(150); // mediaSession scale: seconds into the DVR window
  assert.equal(video.currentTime, 1198);
  P.nudge(-10);
  assert.equal(video.currentTime, 1188);
});

test('behind beyond 5 minutes (long pause): thumb at left edge, label honest', () => {
  const { P, video, els } = hlsDvrSetup();
  video.currentTime = 1000; // 348 s behind, older than the window
  P._behindLive = true;
  P._paintTime();
  assert.equal(els['p-time'].textContent, '-05:48 / 05:00 behind live');
  assert.equal(els['p-thumb'].style.left, '0%', 'clamped to the window left edge');
  P.nudge(-10);
  assert.equal(video.currentTime, 1000, 'Left never jumps forward to the window start');
  P.nudge(10);
  assert.equal(video.currentTime, 1010, 'Right still moves toward live');
});

test('hover tip shows behind-live offset on DVR, nothing when unsupported', () => {
  const { P, els, fireTrack } = hlsDvrSetup();
  fireTrack('pointermove', { clientX: 300 });
  assert.equal(els['p-tip'].textContent, '-02:30');
  assert.equal(els['p-tip'].classList.contains('on'), true);
  fireTrack('pointermove', { clientX: 600 });
  assert.equal(els['p-tip'].textContent, 'LIVE');
  P.hls = null; P.mpegts = { destroy() {} };
  fireTrack('pointermove', { clientX: 300 });
  assert.equal(els['p-tip'].classList.contains('on'), false, 'no tip without DVR');
});

test('scrub while paused stays paused at the scrub point on resume', () => {
  const { P, video, scrubTo } = hlsDvrSetup();
  P._toggle(); // user pauses at live
  assert.equal(video.paused, true);
  scrubTo(300);
  assert.equal(video.currentTime, 1198);
  assert.equal(video.paused, true, 'scrubbing does not unpause');
  P._toggle(); // resume: from the scrub point, not the old pause point
  assert.equal(video.paused, false);
  assert.equal(video.currentTime, 1198);
  assert.equal(P._behindLive, true);
});

test('VOD highlights unchanged: duration scale, no DVR state', () => {
  const { P, video, els, scrubTo } = loadPlayer();
  P.ctx = { title: 'Highlights', sub: '', isLive: false, streamIndex: 0, streams: [] };
  video.duration = 600; video.currentTime = 60; video._bufEnd = 120;
  assert.equal(P._dvrWindow(), null);
  P._paintTime();
  assert.equal(els['p-time'].textContent, '1:00 / 10:00');
  assert.equal(els['p-thumb'].style.left, '10%');
  scrubTo(300);
  assert.equal(video.currentTime, 300);
  P.nudge(-10);
  assert.equal(video.currentTime, 290);
});

test('ABR seed: only a measured race throughput seeds the estimate', () => {
  const { P } = loadPlayer();
  // Latency-only race (today): no invented bandwidth.
  P.ctx.streams[0].latencyMs = 120;
  assert.equal(P._raceAbrEstimate(), null);
  assert.equal(P._dashInitialVideoKbps(), 1000);
  // Measured throughput on the winning server seeds both engines.
  P.ctx.streams[0].throughputBps = 8500000;
  assert.equal(P._raceAbrEstimate(), 8500000);
  assert.equal(P._dashInitialVideoKbps(), 8500);
  // Clamped to sane bounds; garbage ignored.
  P.ctx.streams[0].throughputBps = 900000000;
  assert.equal(P._raceAbrEstimate(), 50000000);
  P.ctx.streams[0].throughputBps = NaN;
  assert.equal(P._raceAbrEstimate(), null);
});
