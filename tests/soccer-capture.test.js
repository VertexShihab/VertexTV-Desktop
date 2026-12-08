// VertexTV Soccer Streams capture-script fixtures.
// Run: node --test tests/soccer-capture.test.js   (no deps)
//
// Loads the REAL src/soccer-capture.js (the script Rust injects
// into the offscreen helper webview) in a vm with a stub page and
// checks the VTXCAP title reports: DOM/script scan, fetch hook
// (request URL + JSON reply scan), XHR hook, media src setter,
// performance entries, dedupe, http/non-manifest rejection, and
// subframe postMessage forwarding to the top frame.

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

function loadCapture({ html = '', perf = [], top = true } = {}) {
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
    documentElement: { outerHTML: html },
    querySelectorAll: () => [],
  };
  Object.defineProperty(document, 'title', {
    get() { return this._title; },
    set(v) { this._title = v; titles.push(v); },
  });
  const sandbox = {
    console,
    URL,
    btoa: (s) => Buffer.from(s, 'binary').toString('base64'),
    unescape,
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

test('DOM scan reports manifest, rejects http and non-manifest', () => {
  const { titles } = loadCapture({
    html: '<script>var s="https://cdn.example.net/dom.m3u8?tok=1";'
      + 'var h="http://cdn.example.net/http.m3u8";'
      + 'var p="https://cdn.example.net/poster.jpg";'
      + 'var r="/live/rel.mpd";</script>',
  });
  const got = titles.map(decodeTitle);
  assert.deepEqual(got.map((g) => g.u), [
    'https://cdn.example.net/dom.m3u8?tok=1',
    'https://player.example.net/live/rel.mpd',
  ]);
  assert.equal(got[0].p, 'https://player.example.net/embed/1');
});

test('fetch hook reports request URL and scans JSON reply', async () => {
  const { sandbox, titles } = loadCapture();
  await sandbox.fetch('https://cdn.example.net/fetch.m3u8');
  await sleep(5);
  const got = titles.map(decodeTitle).map((g) => g.u);
  assert.ok(got.includes('https://cdn.example.net/fetch.m3u8'));
  assert.ok(got.includes('https://cdn.example.net/api.m3u8?tok=2'));
});

test('XHR hook reports open URL and scans response text', () => {
  const { sandbox, titles } = loadCapture();
  const xhr = new sandbox.XMLHttpRequest();
  xhr.open('GET', 'https://player.example.net/api/stream');
  xhr.send();
  const got = titles.map(decodeTitle).map((g) => g.u);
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
  intervals.forEach((fn) => fn()); // periodic rescan: still deduped
  const got = titles.map(decodeTitle).map((g) => g.u);
  assert.deepEqual(got, [
    'https://cdn.example.net/perf.m3u8',
    'https://cdn.example.net/media.mpd',
  ]);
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
  assert.equal(top.titles.length, 1);
});
