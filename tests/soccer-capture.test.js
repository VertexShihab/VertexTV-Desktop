// VertexTV Soccer Streams capture-script fixtures.
// Run: node --test tests/soccer-capture.test.js   (no deps)
//
// Loads the REAL src/soccer-capture.js (the script Rust injects
// into the VISIBLE capture panel webview) in a vm with a stub
// page and checks the VTXCAP title reports: DOM/script scan,
// fetch hook (request URL + JSON reply scan), XHR hook, media
// src setter, performance entries, dedupe, http upgrade,
// non-manifest rejection, subframe postMessage forwarding,
// ACK/resend of lost titles, play-click-required pages (repeat
// clicks, mute-first), nested iframe frame reports, delayed
// stream appearance, cookie reports and centre clicks.

'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const SCRIPT = fs.readFileSync(
  path.join(__dirname, '..', 'src', 'soccer-capture.js'), 'utf8');

function decodeTitle(title) {
  assert.ok(title.startsWith('VTXCAP:'), title);
  return JSON.parse(Buffer.from(title.slice(7), 'base64').toString('utf8'));
}

function loadCapture({ html = '', perf = [], top = true, videos = [], frames = [], clickables = [], cookie = '', centerEl = null } = {}) {
  const titles = [];
  const messages = [];
  const listeners = {};
  const intervals = [];
  class HTMLMediaElement {}
  Object.defineProperty(HTMLMediaElement.prototype, 'src', {
    configurable: true,
    enumerable: true,
    get() { return this._src || ''; },
    set(v) { this._src = v; },
  });
  class Element {
    setAttribute(k, v) { this[k] = v; }
  }
  class XMLHttpRequest {
    open(method, url) { this._url = url; }
    send() {
      this.responseText = '{"src":"https://cdn.example.net/xhr.m3u8"}';
      (this._load || []).forEach((fn) => fn());
    }
    addEventListener(type, fn) {
      if (type === 'load') (this._load = this._load || []).push(fn);
    }
  }
  const document = {
    _title: '',
    cookie,
    visibilityState: 'visible',
    documentElement: { outerHTML: html },
    querySelectorAll: (sel) => {
      if (sel.includes('iframe, embed')) return frames;
      if (sel.includes('video, audio')) return videos;
      if (sel.includes('button')) return clickables;
      if (sel === 'iframe') return frames;
      if (sel === 'video') return videos;
      return [];
    },
    elementFromPoint: () => centerEl,
  };
  Object.defineProperty(document, 'title', {
    get() { return this._title; },
    set(v) { this._title = v; titles.push(v); },
  });
  const sandbox = {
    console,
    URL,
    btoa: (s) => Buffer.from(s, 'binary').toString('base64'),
    atob: (s) => Buffer.from(s, 'base64').toString('binary'),
    escape,
    unescape,
    innerWidth: 854,
    innerHeight: 480,
    encodeURIComponent,
    setTimeout: () => 0,
    clearTimeout: () => {},
    setInterval: (fn) => { intervals.push(fn); return intervals.length; },
    clearInterval: () => {},
    document,
    location: { href: 'https://player.example.net/embed/1' },
    performance: { getEntriesByType: () => perf.map((name) => ({ name })) },
    MutationObserver: class { observe() {} },
    HTMLMediaElement,
    Element,
    XMLHttpRequest,
    fetch: async () => ({
      headers: { get: () => 'application/json' },
      clone() {
        return { text: async () => '{"file":"https:\\/\\/cdn.example.net\\/api.m3u8?tok=2"}' };
      },
    }),
    addEventListener: (type, fn) => { listeners[type] = fn; },
  };
  sandbox.window = sandbox;
  sandbox.window.top = top ? sandbox : { postMessage: (m) => messages.push(m) };
  vm.createContext(sandbox);
  vm.runInContext(SCRIPT, sandbox);
  return { sandbox, titles, messages, listeners, intervals, HTMLMediaElement };
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

// Candidate reports only (state/cookie/frame reports share the
// title channel with their own t: tag).
const candTitles = (titles) => titles.map(decodeTitle).filter((g) => !g.t || g.t === 'c');
const reportsOf = (titles, t) => titles.map(decodeTitle).filter((g) => g.t === t);

function fakeEl({ tagName = 'DIV', className = '', id = '', text = '', src = '' } = {}) {
  return {
    tagName, className, id, textContent: text, src,
    clicks: 0,
    getAttribute: () => null,
    setAttribute() {},
    getBoundingClientRect: () => ({ width: 120, height: 48, left: 10, top: 10 }),
    click() { this.clicks += 1; if (this.onClick) this.onClick(this.clicks); },
    dispatchEvent() { return true; },
  };
}

test('DOM scan reports manifest, upgrades http, rejects non-manifest', () => {
  const { titles } = loadCapture({
    html: '<script>var s="https://cdn.example.net/dom.m3u8?tok=1";'
      + 'var h="http://cdn.example.net/http.m3u8";'
      + 'var p="https://cdn.example.net/poster.jpg";'
      + 'var r="/live/rel.mpd";</script>',
  });
  const got = candTitles(titles);
  assert.deepEqual(got.map((g) => g.u), [
    'https://cdn.example.net/dom.m3u8?tok=1',
    'https://cdn.example.net/http.m3u8',
    'https://player.example.net/live/rel.mpd',
  ]);
  assert.equal(got[0].p, 'https://player.example.net/embed/1');
});

test('fetch hook reports request URL and scans JSON reply', async () => {
  const { sandbox, titles } = loadCapture();
  await sandbox.fetch('https://cdn.example.net/fetch.m3u8');
  await sleep(5);
  const got = candTitles(titles).map((g) => g.u);
  assert.ok(got.includes('https://cdn.example.net/fetch.m3u8'));
  assert.ok(got.includes('https://cdn.example.net/api.m3u8?tok=2'));
});

test('XHR hook reports open URL and scans response text', () => {
  const { sandbox, titles } = loadCapture();
  const xhr = new sandbox.XMLHttpRequest();
  xhr.open('GET', 'https://player.example.net/api/stream');
  xhr.send();
  const got = candTitles(titles).map((g) => g.u);
  assert.deepEqual(got, ['https://cdn.example.net/xhr.m3u8']);
});

test('media src setter and performance entries report, deduped', () => {
  const { sandbox, titles, intervals, HTMLMediaElement } = loadCapture({
    perf: ['https://cdn.example.net/perf.m3u8', 'https://cdn.example.net/seg1.ts'],
  });
  // Initial performance scan already reported perf.m3u8 once.
  const video = new HTMLMediaElement();
  video.src = 'https://cdn.example.net/perf.m3u8'; // duplicate
  video.src = 'https://cdn.example.net/media.mpd';
  intervals.forEach((fn) => fn()); // periodic rescan: deduped, but
  // unacked reports resend (a lost/coalesced title must not lose
  // the stream — the v0.4.13 send-once bug).
  const got = candTitles(titles).map((g) => g.u);
  assert.deepEqual(got, [
    'https://cdn.example.net/perf.m3u8',
    'https://cdn.example.net/media.mpd',
    'https://cdn.example.net/perf.m3u8',
    'https://cdn.example.net/media.mpd',
  ]);
  // After Rust ACKs, resends stop.
  candTitles(titles).forEach((g) => sandbox.__vtxAck(g.id));
  const before = candTitles(titles).length;
  intervals.forEach((fn) => fn());
  assert.equal(candTitles(titles).length, before);
  assert.equal(video.src, 'https://cdn.example.net/media.mpd');
  assert.ok(sandbox.__vtxCapture);
});

test('subframe reports via postMessage; top forwards to title', () => {
  const sub = loadCapture({
    top: false,
    html: '<video src="https://cdn.example.net/frame.m3u8"></video>',
  });
  assert.equal(sub.titles.length, 0);
  assert.equal(sub.messages.length, 1);
  const payload = sub.messages[0].__vtxCap;
  const top = loadCapture();
  top.listeners.message({ data: { __vtxCap: payload } });
  assert.equal(decodeTitle(top.titles[0]).u, 'https://cdn.example.net/frame.m3u8');
  // Junk messages are ignored.
  top.listeners.message({ data: { __vtxCap: 42 } });
  top.listeners.message(null);
  assert.equal(candTitles(top.titles).length, 1);
});


test('play-click-required page: muted, repeat clicks until stream appears', async () => {
  const video = {
    tagName: 'VIDEO', paused: true, readyState: 0, muted: false, volume: 1,
    currentSrc: '', src: '', getAttribute: () => null, setAttribute() {},
    getBoundingClientRect: () => ({ width: 640, height: 360, left: 0, top: 0 }),
    play() { return Promise.reject(new Error('needs click')); },
  };
  // Ad overlay eats the first two clicks; the third starts it.
  const playBtn = fakeEl({ tagName: 'BUTTON', className: 'big-play-button', text: 'Play' });
  playBtn.onClick = (n) => {
    if (n >= 3) {
      video.src = 'https://cdn.example.net/clicked.m3u8?tok=3';
      video.paused = false; video.readyState = 4;
    }
  };
  const { titles, intervals } = loadCapture({ videos: [video], clickables: [playBtn] });
  assert.equal(candTitles(titles).length, 0, 'no stream before click');
  await sleep(1300); // past the settle gate
  intervals.forEach((fn) => fn());
  intervals.forEach((fn) => fn());
  assert.equal(video.muted, true, 'helper is muted before play');
  assert.equal(candTitles(titles).length, 0, 'overlay ate first clicks');
  intervals.forEach((fn) => fn());
  intervals.forEach((fn) => fn()); // next tick reports the new src
  assert.ok(playBtn.clicks >= 3, 'play clicked repeatedly');
  assert.ok(candTitles(titles).map((g) => g.u)
    .includes('https://cdn.example.net/clicked.m3u8?tok=3'));
  // State report names visibility + candidate count.
  const states = reportsOf(titles, 's');
  assert.ok(states.some((g) => /visibility=visible/.test(g.d)));
});

test('nested iframe player is reported as a frame for Rust to resolve', () => {
  const frame = fakeEl({ tagName: 'IFRAME', src: 'https://player2.example.net/embed/9' });
  const { titles } = loadCapture({ frames: [frame] });
  const frames = reportsOf(titles, 'f');
  assert.equal(frames.length, 1);
  assert.equal(frames[0].u, 'https://player2.example.net/embed/9');
  assert.equal(frames[0].p, 'https://player.example.net/embed/1');
});

test('delayed stream appearance is caught on a later tick', () => {
  const perf = [];
  const { titles, intervals } = loadCapture({ perf });
  assert.equal(candTitles(titles).length, 0);
  perf.push('https://cdn.example.net/late.m3u8');
  intervals.forEach((fn) => fn());
  assert.deepEqual(candTitles(titles).map((g) => g.u),
    ['https://cdn.example.net/late.m3u8']);
});

test('cookie report and centre click fallback', async () => {
  const center = fakeEl({ className: 'player-overlay' });
  const { titles, intervals } = loadCapture({
    cookie: 'session=abc; other=1', centerEl: center,
  });
  const cookies = reportsOf(titles, 'k');
  assert.equal(cookies.length, 1);
  assert.equal(cookies[0].c, 'session=abc; other=1');
  await sleep(1300);
  intervals.forEach((fn) => fn());
  intervals.forEach((fn) => fn()); // centre click runs every other tick
  assert.ok(center.clicks >= 1, 'centre clicked when no play button');
});

test('weak and protocol-relative shapes are reported', () => {
  const { titles } = loadCapture({
    html: '<script>var a="https://cdn.example.net/live/x.m3u8/playlist?tok=1";'
      + 'var b="//cdn2.example.net/y.mpd?tok=2";</script>',
  });
  const got = candTitles(titles).map((g) => g.u);
  assert.ok(got.includes('https://cdn.example.net/live/x.m3u8/playlist?tok=1'));
  assert.ok(got.includes('https://cdn2.example.net/y.mpd?tok=2'));
});
