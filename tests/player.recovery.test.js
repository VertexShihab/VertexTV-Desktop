// VertexTV — in-place recovery regression tests (custom-IPTV drop fix).
// Run: node --test tests/player.recovery.test.js   (no deps)
//
// Loads the REAL src/player.js in a vm with a stub DOM + fake engines
// and drives the recovery budget: HLS fatal network/media errors retry
// in place with backoff (capped), then escalate to a full re-resolve
// for single-stream `reconnect` contexts (custom IPTV) or failover
// for multi-server contexts, and only then the error overlay.
// mpegts.js error/EOF and native <video> errors take the same path.
// Backoffs are shrunk via P._recoverBackoffMs so the suite runs in ms.
'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

function makeEl() {
  const listeners = {};
  return {
    hidden: false, textContent: '', value: '', dataset: {}, _listeners: listeners,
    classList: {
      _s: new Set(),
      add(c) { this._s.add(c); }, remove(c) { this._s.delete(c); },
      toggle(c, f) { if (f) this._s.add(c); else this._s.delete(c); },
      contains(c) { return this._s.has(c); },
    },
    style: {}, querySelector() { return makeEl(); },
    addEventListener(type, fn) { (listeners[type] = listeners[type] || []).push(fn); },
    removeEventListener() {}, setAttribute() {}, getAttribute() { return null; },
    removeAttribute() {}, offsetWidth: 0,
    getBoundingClientRect() { return { width: 640, height: 360, left: 0, top: 0 }; },
    play() { return Promise.resolve(); }, pause() {}, load() {},
    canPlayType() { return ''; },
  };
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function loadPlayer() {
  const video = makeEl();
  video.currentTime = 100; video._bufEnd = 100;
  video.buffered = { length: 1, start: () => video.currentTime, end: () => video._bufEnd };
  video.seekable = { length: 1, start: () => 0, end: () => video.currentTime + 28 };
  video.readyState = 4; video.paused = false; video.ended = false;
  video.playbackRate = 1; video.muted = true; video.volume = 1; video.duration = NaN;
  const els = {};
  const root = makeEl(); root.hidden = false;
  // Unref'd timers: the player's 20-30 s stall timer must not hold
  // the test process open after the assertions are done.
  const unrefTimeout = (fn, ms, ...a) => { const t = setTimeout(fn, ms, ...a); t.unref(); return t; };
  const unrefInterval = (fn, ms, ...a) => { const t = setInterval(fn, ms, ...a); t.unref(); return t; };
  const sandbox = {
    console, setTimeout: unrefTimeout, clearTimeout, setInterval: unrefInterval, clearInterval,
    addEventListener() {}, removeEventListener() {},
    performance: { now: () => Date.now() },
    localStorage: { getItem: () => null, setItem() {}, removeItem() {} },
    navigator: {},
    document: {
      documentElement: { dataset: {} }, body: makeEl(), fullscreenElement: null, hidden: false,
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
  sandbox.window = sandbox; sandbox.globalThis = sandbox;
  vm.createContext(sandbox);
  vm.runInContext(fs.readFileSync(path.join(__dirname, '..', 'src', 'player.js'), 'utf8'), sandbox, { filename: 'player.js' });
  const P = sandbox.VertexPlayer;
  assert.ok(P, 'player.js must expose window.VertexPlayer');
  // Millisecond backoffs for the suite; production values are seconds.
  P._recoverBackoffMs = { inplace: [5, 5], reresolve: [5, 5, 5] };
  P._gen = 1;
  P._failoverTried = new Set();
  P._watchTrips = 0;
  const calls = { error: 0, toast: [] };
  P._showError = () => { calls.error++; };
  P._toast = (m) => calls.toast.push(m);
  return { P, video, els, sandbox, calls };
}

// Fake Hls engine capturing the ERROR handler + recovery actions.
function fakeHls(sandbox) {
  const state = { startLoad: 0, recover: 0, errHandler: null, instances: 0 };
  sandbox.Hls = class {
    static isSupported() { return true; }
    constructor() { this.levels = []; state.instances++; }
    loadSource() {} attachMedia() {} destroy() {}
    on(ev, fn) { if (ev === 'error') state.errHandler = fn; }
    startLoad() { state.startLoad++; }
    recoverMediaError() { state.recover++; }
  };
  sandbox.Hls.Events = { MANIFEST_PARSED: 'mp', FRAG_LOADED: 'fl', LEVEL_SWITCHED: 'ls', ERROR: 'error' };
  sandbox.Hls.ErrorTypes = { NETWORK_ERROR: 'networkError', MEDIA_ERROR: 'mediaError', OTHER_ERROR: 'otherError' };
  return state;
}

function iptvStream(kind, resolveImpl) {
  const stream = {
    label: 'IPTV', available: true, resolveCalls: 0,
    resolve: async () => {
      stream.resolveCalls++;
      if (resolveImpl) return resolveImpl(stream.resolveCalls);
      return { proxy_url: 'http://127.0.0.1:9/hls?token=t' + stream.resolveCalls, kind };
    },
  };
  return stream;
}

test('HLS fatal network: capped backoff startLoad, then re-resolve, then error', async () => {
  const { P, sandbox, calls } = loadPlayer();
  const hls = fakeHls(sandbox);
  const stream = iptvStream('hls');
  P.ctx = { title: 't', sub: '', isLive: true, reconnect: true, streamIndex: 0, streams: [stream] };
  await P._loadStream(1);
  assert.equal(stream.resolveCalls, 1);
  // Fatal network errors: 2 in-place retries, each after its backoff,
  // duplicates while one is pending are ignored.
  for (let i = 0; i < 2; i++) {
    hls.errHandler(null, { fatal: true, type: 'networkError' });
    hls.errHandler(null, { fatal: true, type: 'networkError' }); // duplicate: ignored
    assert.equal(hls.startLoad, i, 'startLoad waits for the backoff');
    await sleep(20);
    assert.equal(hls.startLoad, i + 1, 'in-place retry ' + (i + 1) + ' ran');
    assert.equal(calls.error, 0);
  }
  // Budget spent in place: next fatal escalates to a full re-resolve
  // (fresh proxy session), still no error overlay.
  hls.errHandler(null, { fatal: true, type: 'networkError' });
  await sleep(30);
  assert.equal(stream.resolveCalls, 2, 'escalated to re-resolve');
  assert.equal(calls.error, 0);
  // The re-resolved stream is a new Hls instance; keep failing it:
  // in-place budget is shared, so fatals go straight to re-resolve
  // attempts 2 and 3, then the overlay.
  hls.errHandler(null, { fatal: true, type: 'networkError' });
  await sleep(30);
  assert.equal(stream.resolveCalls, 3);
  hls.errHandler(null, { fatal: true, type: 'networkError' });
  await sleep(30);
  assert.equal(stream.resolveCalls, 4);
  assert.equal(calls.error, 0);
  hls.errHandler(null, { fatal: true, type: 'networkError' });
  await sleep(30);
  assert.equal(calls.error, 1, 'error overlay only after the whole budget');
  assert.match(calls.toast.join(' '), /reconnecting/);
});

test('HLS fatal media: recoverMediaError capped at 2, then re-resolve', async () => {
  const { P, sandbox, calls } = loadPlayer();
  const hls = fakeHls(sandbox);
  const stream = iptvStream('hls');
  P.ctx = { title: 't', sub: '', isLive: true, reconnect: true, streamIndex: 0, streams: [stream] };
  await P._loadStream(1);
  for (let i = 0; i < 2; i++) {
    hls.errHandler(null, { fatal: true, type: 'mediaError' });
    await sleep(20);
    assert.equal(hls.recover, i + 1);
  }
  hls.errHandler(null, { fatal: true, type: 'mediaError' });
  await sleep(30);
  assert.equal(hls.recover, 2, 'no third recoverMediaError');
  assert.equal(stream.resolveCalls, 2, 'escalated to re-resolve');
  assert.equal(calls.error, 0);
});

test('HLS other fatal: no instant overlay for reconnect contexts', async () => {
  const { P, sandbox, calls } = loadPlayer();
  const hls = fakeHls(sandbox);
  const stream = iptvStream('hls');
  P.ctx = { title: 't', sub: '', isLive: true, reconnect: true, streamIndex: 0, streams: [stream] };
  await P._loadStream(1);
  hls.errHandler(null, { fatal: true, type: 'otherError' });
  assert.equal(calls.error, 0, 'not instant');
  await sleep(30);
  assert.equal(stream.resolveCalls, 2, 're-resolved instead');
  assert.equal(calls.error, 0);
});

test('multi-server: in-place budget escalates to failover, not re-resolve', async () => {
  const { P, sandbox, calls } = loadPlayer();
  const hls = fakeHls(sandbox);
  const a = iptvStream('hls'); a.label = 'A';
  const b = iptvStream('hls'); b.label = 'B';
  P.ctx = { title: 't', sub: '', isLive: true, streamIndex: 0, streams: [a, b] };
  await P._loadStream(1);
  for (let i = 0; i < 2; i++) {
    hls.errHandler(null, { fatal: true, type: 'networkError' });
    await sleep(20);
  }
  assert.equal(hls.startLoad, 2);
  hls.errHandler(null, { fatal: true, type: 'networkError' });
  await sleep(30);
  assert.equal(P.ctx.streamIndex, 1, 'failed over to server B');
  assert.equal(b.resolveCalls, 1);
  assert.equal(a.resolveCalls, 1, 'no same-server re-resolve in multi-server contexts');
  assert.equal(calls.error, 0);
});

test('mpegts error and live EOF reconnect via fresh re-resolve', async () => {
  const { P, sandbox, calls } = loadPlayer();
  const handlers = {};
  sandbox.mpegts = {
    isSupported: () => true,
    Events: { ERROR: 'error', LOADING_COMPLETE: 'loading_complete' },
    createPlayer: () => ({
      attachMediaElement() {}, load() {}, unload() {}, destroy() {},
      on(ev, fn) { handlers[ev] = fn; },
    }),
  };
  const stream = iptvStream('ts');
  P.ctx = { title: 't', sub: '', isLive: true, reconnect: true, streamIndex: 0, streams: [stream] };
  await P._loadStream(1);
  assert.equal(stream.resolveCalls, 1);
  handlers.error('NetworkError', {});
  await sleep(30);
  assert.equal(stream.resolveCalls, 2, 'mpegts ERROR re-resolves');
  assert.equal(calls.error, 0);
  handlers.loading_complete();
  await sleep(30);
  assert.equal(stream.resolveCalls, 3, 'live EOF re-resolves');
  assert.equal(calls.error, 0);
});

test('native <video> error escalates; teardown/engine errors are ignored', async () => {
  const { P, video, calls } = loadPlayer();
  const stream = iptvStream('mp4');
  P.ctx = { title: 't', sub: '', isLive: false, reconnect: true, streamIndex: 0, streams: [stream] };
  await P._loadStream(1);
  const fireError = () => (video._listeners.error || []).forEach((fn) => fn());
  fireError();
  await sleep(30);
  assert.equal(stream.resolveCalls, 2, 'video error re-resolves instead of instant overlay');
  assert.equal(calls.error, 0);
  // Intentional teardown: ignored.
  P._stopping = true;
  fireError();
  await sleep(20);
  assert.equal(stream.resolveCalls, 2);
  assert.equal(calls.error, 0);
  // Engine attached: the engine fatal path owns it.
  P._stopping = false;
  P.hls = {};
  fireError();
  await sleep(20);
  assert.equal(stream.resolveCalls, 2);
  assert.equal(calls.error, 0);
});

test('watchdog trip 3 on reconnect context re-resolves; budget caps at 3', async () => {
  const { P, video, calls } = loadPlayer();
  const stream = iptvStream('ts');
  stream._resolved = { proxy_url: 'u', kind: 'ts' };
  P.ctx = { title: 't', sub: '', isLive: true, reconnect: true, streamIndex: 0, streams: [stream] };
  P.levels = [{ height: 720, bitrate: 1 }]; P.hls = null; P.dash = null;
  P._armStallTimer = () => {};
  P._renderMenu = () => {};
  const trip3 = () => { P._watchTrips = 2; P._watchdogTrip(Date.now()); };
  trip3();
  await sleep(30);
  assert.equal(stream.resolveCalls, 1, 'trip 3 re-resolves the same stream');
  assert.equal(calls.error, 0);
  trip3(); await sleep(30);
  trip3(); await sleep(30);
  assert.equal(stream.resolveCalls, 3);
  trip3(); await sleep(30);
  assert.equal(calls.error, 1, 'overlay after 3 re-resolve attempts');
  void video;
});

test('resolve failure retries with backoff for reconnect contexts', async () => {
  const { P, sandbox, calls } = loadPlayer();
  fakeHls(sandbox);
  const stream = iptvStream('hls', (n) => {
    if (n < 3) throw new Error('resolve failed');
    return { proxy_url: 'http://127.0.0.1:9/hls?token=ok', kind: 'hls' };
  });
  P.ctx = { title: 't', sub: '', isLive: true, reconnect: true, streamIndex: 0, streams: [stream] };
  await P._loadStream(1);
  await sleep(60);
  assert.equal(stream.resolveCalls, 3, 'resolve retried until it succeeded');
  assert.equal(calls.error, 0);
});

test('overlay Retry drops the stale resolve and resolves fresh', async () => {
  const { P, els, sandbox, calls } = loadPlayer();
  fakeHls(sandbox);
  const stream = iptvStream('hls');
  stream._resolved = { proxy_url: 'http://127.0.0.1:9/hls?token=stale', kind: 'hls' };
  P.ctx = { title: 't', sub: '', isLive: true, reconnect: true, streamIndex: 0, streams: [stream] };
  assert.ok(els.btnRetry && els.btnRetry.onclick, 'btnRetry wired');
  els.btnRetry.onclick();
  await sleep(30);
  assert.equal(stream.resolveCalls, 1, 'Retry re-resolves instead of reusing the stale session');
  assert.match(stream._resolved.proxy_url, /token=t1/);
  assert.equal(calls.error, 0);
});

test('recovery window caps total time even with attempts left', async () => {
  const { P, sandbox, calls } = loadPlayer();
  const hls = fakeHls(sandbox);
  const stream = iptvStream('hls');
  P.ctx = { title: 't', sub: '', isLive: true, reconnect: true, streamIndex: 0, streams: [stream] };
  P._recoverWindowMs = 30;
  P._recoverBackoffMs = { inplace: [5, 50, 50], reresolve: [5, 5, 5] };
  await P._loadStream(1);
  hls.errHandler(null, { fatal: true, type: 'networkError' }); // opens window
  await sleep(20);
  assert.equal(hls.startLoad, 1);
  await sleep(40); // window (30 ms) now expired
  // In-place budget is window-blocked, but the FIRST re-resolve is
  // exempt (slow failure shapes burn the window in place).
  hls.errHandler(null, { fatal: true, type: 'networkError' });
  await sleep(30);
  assert.equal(stream.resolveCalls, 2, 'first re-resolve survives window expiry');
  assert.equal(calls.error, 0);
  // A repeat re-resolve after expiry surfaces the overlay.
  hls.errHandler(null, { fatal: true, type: 'networkError' });
  await sleep(30);
  assert.equal(calls.error, 1, 'window expiry surfaces the overlay on repeat attempts');
});

test('autoPick: race winner attaches; manual pick and resort tried-set preserved', async () => {
  const { P } = loadPlayer();
  const mk = (label, latencyMs) => ({
    label, sub: '', available: true, health: 'online', latencyMs,
    resolve: async () => ({ proxy_url: 'http://127.0.0.1:9/x.mp4', kind: 'mp4' }),
  });
  const slow = mk('Slow 480p', 900);
  const fast = mk('Fast 1080p', 200);
  const mid = mk('Mid 720p', 400);
  await P.open({
    title: 't', sub: '', isLive: true, key: 'k1',
    streams: [slow, fast, mid], streamIndex: 0,
    autoPick: () => new Promise((r) => setTimeout(() => r(fast), 10)),
  });
  assert.equal(P.ctx.streams[P.ctx.streamIndex], fast,
    'attach waits bounded for the race winner, not feed order');
  // Resort: order by score, current preserved, tried remapped.
  P._failoverTried = new Set([P.ctx.streams.indexOf(slow)]);
  P.resortStreams();
  assert.equal(P.ctx.streams[P.ctx.streamIndex], fast, 'current preserved');
  assert.equal(P.ctx.streams[0], fast);
  assert.ok(P._failoverTried.has(P.ctx.streams.indexOf(slow)),
    'tried set follows the object across re-sort');
  assert.equal(P._nextAvailableStream(P.ctx.streamIndex),
    P.ctx.streams.indexOf(mid), 'failover skips tried, picks next best');
  // Manual switch during the autoPick wait beats the race.
  const a = mk('A 480p', 900);
  const b = mk('B 1080p', 100);
  const c = mk('C 720p', 500);
  const opening = P.open({
    title: 't', sub: '', isLive: true, key: 'k2',
    streams: [a, b, c], streamIndex: 0,
    autoPick: () => new Promise((r) => setTimeout(() => r(b), 30)),
  });
  await sleep(5);
  P.ctx.streamIndex = 2; // what the settings switch handler sets
  P._manualPick = true;
  await opening;
  assert.equal(P.ctx.streamIndex, 2, 'manual switch preserved over race');
});
