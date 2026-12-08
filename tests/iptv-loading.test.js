// VertexTV — IPTV page loading (stale-while-revalidate) tests.
// Run: node --test tests/iptv-loading.test.js   (no deps)
//
// Loads the REAL src/app.js in a vm with a stub DOM (same harness
// as tests/nav.test.js; mock invoke answers) and proves the IPTV
// page paints cached data instantly instead of showing a loading
// state while a revalidate is still in flight. The Rust half
// (background due-refresh, no serial network await on list/browse)
// is covered by unit tests in src-tauri/src/iptv.rs.

'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

class El {
  constructor(tag) {
    this.tagName = String(tag || 'div').toUpperCase();
    this.children = [];
    this.dataset = {};
    this.style = {};
    this.classList = {
      _s: new Set(),
      add: (...c) => c.forEach((x) => this.classList._s.add(x)),
      remove: (...c) => c.forEach((x) => this.classList._s.delete(x)),
      toggle: (c, f) => {
        if (f === undefined) f = !this.classList._s.has(c);
        if (f) this.classList._s.add(c); else this.classList._s.delete(c);
        return f;
      },
      contains: (c) => this.classList._s.has(c),
    };
    this._listeners = {};
    this._qs = {};
    this.textContent = '';
    this.value = '';
    this.checked = false;
    this.disabled = false;
    this.hidden = false;
    this.scrollTop = 0;
    this.offsetWidth = 0;
    this.files = [];
    this.options = [];
    this.firstChild = null;
    this._innerHTML = '';
  }
  set innerHTML(v) { this._innerHTML = v; if (!v) this.children = []; }
  get innerHTML() { return this._innerHTML; }
  set className(v) {
    this.classList._s = new Set(String(v).split(/\s+/).filter(Boolean));
  }
  get className() { return [...this.classList._s].join(' '); }
  appendChild(child) {
    if (child && child._isFragment) {
      child.children.forEach((c) => this.children.push(c));
      child.children = [];
    } else if (child) {
      this.children.push(child);
    }
    this.firstChild = this.children[0] || null;
    return child;
  }
  insertBefore(child, _ref) { return this.appendChild(child); }
  addEventListener(type, fn) {
    (this._listeners[type] = this._listeners[type] || []).push(fn);
  }
  removeEventListener() {}
  dispatch(type, ev) {
    (this._listeners[type] || []).forEach((fn) => fn(ev || {}));
  }
  setAttribute(k, v) { this['_attr_' + k] = v; }
  getAttribute(k) { return this['_attr_' + k] || null; }
  removeAttribute() {}
  querySelector(sel) {
    if (!this._qs[sel]) this._qs[sel] = new El('span');
    return this._qs[sel];
  }
  querySelectorAll() { return []; }
  closest() { return null; }
  focus() {}
  blur() {}
  select() {}
  getBoundingClientRect() { return { top: 0, bottom: 100, width: 100, height: 100 }; }
  scrollIntoView() {}
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

function loadApp() {
  const byId = {};
  const mainScroll = new El('div');
  const windowListeners = {};
  const unrefTimeout = (fn, ms, ...a) => { const t = setTimeout(fn, ms, ...a); t.unref(); return t; };
  const unrefInterval = (fn, ms, ...a) => { const t = setInterval(fn, ms, ...a); t.unref(); return t; };
  const player = {
    ctx: null, mini: false, menuOpen: false, openCount: 0, _open: false,
    open(ctx) { this.ctx = { ...ctx }; this._open = true; this.mini = false; this.openCount++; },
    close() {
      if (!this._open) return;
      this._open = false; this.mini = false;
      if (this.onClose) this.onClose();
    },
    isPlayerOpen() { return this._open && !this.mini; },
    _enterMini() { this.mini = true; },
    _exitMini() { this.mini = false; },
    closeMenu() { this.menuOpen = false; },
    setQualityPref() {},
    resortStreams() {},
  };
  const storage = new Map();
  const sandbox = {
    console,
    setTimeout: unrefTimeout, clearTimeout,
    setInterval: unrefInterval, clearInterval,
    requestAnimationFrame: (fn) => unrefTimeout(fn, 0),
    performance: { now: () => Date.now() },
    URLSearchParams,
    location: { search: '' },
    localStorage: {
      getItem: (k) => (storage.has(k) ? storage.get(k) : null),
      setItem: (k, v) => storage.set(k, String(v)),
      removeItem: (k) => storage.delete(k),
    },
    navigator: {},
    innerHeight: 800,
    VertexPlayer: player,
    MultiView: { add: () => false, isOpen: () => false, close() {} },
    Updater: { check: () => Promise.resolve(null), init() {} },
    addEventListener(type, fn) {
      (windowListeners[type] = windowListeners[type] || []).push(fn);
    },
    removeEventListener() {},
    document: {
      documentElement: { dataset: { theme: 'dark' } },
      body: new El('body'),
      hidden: false,
      fullscreenElement: null,
      getElementById(id) {
        if (!byId[id]) byId[id] = new El('div');
        return byId[id];
      },
      createElement: (tag) => new El(tag),
      createDocumentFragment() {
        const f = new El('fragment');
        f._isFragment = true;
        return f;
      },
      querySelector(sel) {
        if (sel === '.app-main') return mainScroll;
        return new El('div');
      },
      querySelectorAll() { return []; },
      addEventListener() {},
      removeEventListener() {},
    },
  };
  sandbox.window = sandbox;
  sandbox.globalThis = sandbox;
  vm.createContext(sandbox);
  vm.runInContext(
    fs.readFileSync(path.join(__dirname, '..', 'src', 'app.js'), 'utf8'),
    sandbox, { filename: 'app.js' });
  const nav = sandbox.VertexNav;
  assert.ok(nav, 'app.js must expose window.VertexNav');
  // index.html ships the search dropdown hidden.
  if (byId.globalSearchResults) byId.globalSearchResults.classList.add('hidden');
  return { sandbox, nav, player, byId, mainScroll, windowListeners };
}

test('IPTV list revalidate paints cached playlists, no loading state', async () => {
  const { nav, sandbox, byId } = loadApp();
  await sleep(10);
  nav.goTab('iptv');
  await sleep(10);
  assert.equal(nav.state.loaded.iptv, true);
  assert.match(byId.iptvStatus.textContent, /1 playlist/);
  // Revalidate that never lands: the cached list must stay painted
  // and the status must not flip back to a loading message.
  vm.runInContext(
    "globalThis.__realInvoke = invoke;"
    + "invoke = (cmd, args) => cmd === 'iptv_list_playlists'"
    + " ? new Promise(() => {}) : globalThis.__realInvoke(cmd, args);",
    sandbox);
  vm.runInContext('loadIptvPlaylists()', sandbox);
  assert.doesNotMatch(byId.iptvStatus.textContent, /Loading/);
  assert.match(byId.iptvStatus.textContent, /1 playlist/);
  assert.ok(byId.iptvListBody.children.length > 0, 'cached rows stay painted');
  vm.runInContext('invoke = globalThis.__realInvoke', sandbox);
});

test('IPTV browse reopen paints cached channels instantly', async () => {
  const { nav, sandbox, byId } = loadApp();
  await sleep(10);
  nav.goTab('iptv');
  await sleep(10);
  vm.runInContext("openIptvBrowse('mock-pl')", sandbox);
  await sleep(10);
  assert.equal(nav.state.iptv.sub, 'browse');
  assert.match(byId.iptvBrowseStatus.textContent, /3 channels/);
  nav.goBack();
  await sleep(10);
  assert.equal(nav.state.iptv.sub, 'list');
  // Fresh reopen while the revalidate hangs: cached channels paint
  // synchronously, with no "Loading channels" state over them.
  vm.runInContext(
    "globalThis.__realInvoke = invoke;"
    + "invoke = (cmd, args) => cmd === 'iptv_browse'"
    + " ? new Promise(() => {}) : globalThis.__realInvoke(cmd, args);",
    sandbox);
  vm.runInContext("openIptvBrowse('mock-pl')", sandbox);
  assert.equal(nav.state.iptv.sub, 'browse');
  assert.doesNotMatch(byId.iptvBrowseStatus.textContent, /Loading/);
  assert.match(byId.iptvBrowseStatus.textContent, /3 channels/);
  assert.ok(byId.iptvBrowseBody.children.length > 0, 'cached groups paint at once');
  vm.runInContext('invoke = globalThis.__realInvoke', sandbox);
});

test('IPTV ping scan is deferred until after paint; refresh event wired', () => {
  const src = fs.readFileSync(path.join(__dirname, '..', 'src', 'app.js'), 'utf8');
  // Browse + custom-browse renders use the after-paint scheduler,
  // which waits two animation frames before the badge layout scan.
  assert.match(src, /scheduleLatencyMeasureAfterPaint\(\);\n\}/);
  assert.match(src, /requestAnimationFrame\(\(\) => requestAnimationFrame\(run\)\)/);
  // Rust background-refresh completion repaints counts / re-browses.
  assert.match(src, /listen\('iptv:playlists-updated'/);
  // Logos stay lazy/async so they never block the grid paint.
  assert.match(src, /loading="lazy" decoding="async"/);
});
