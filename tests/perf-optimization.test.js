// VertexTV — frontend optimization invariants (2026-12-10):
// progressive chunked rendering, payload-signature render skip,
// dirty-tab deferral, IPTV browse render key, shared zap items,
// snapshot indexes, visible-only latency scan, vendor preload.
// Run: node --test tests/perf-optimization.test.js   (no deps)
//
// Loads the REAL src/app.js in a vm with a stub DOM + stub player
// (mock invoke answers the feeds and the W4/W5 commands) and drives
// window.VertexFeatures plus the same entry points the UI uses.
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
    this.scrollTop = 0;
    this.offsetWidth = 0;
    this.files = [];
    this.options = [];
    this.firstChild = null;
    this._innerHTML = '';
  }
  set innerHTML(v) { this._innerHTML = v; if (!v) this.children = []; }
  get innerHTML() { return this._innerHTML; }
  set className(v) { this.classList._s = new Set(String(v).split(/\s+/).filter(Boolean)); }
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
  addEventListener(type, fn) { (this._listeners[type] = this._listeners[type] || []).push(fn); }
  removeEventListener() {}
  dispatch(type, ev) { (this._listeners[type] || []).forEach((fn) => fn(ev || {})); }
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

function loadApp(seed) {
  const byId = {};
  const mainScroll = new El('div');
  const storage = new Map(Object.entries(seed || {}));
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
    addEventListener() {},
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
  assert.ok(sandbox.VertexFeatures, 'app.js must expose window.VertexFeatures');
  assert.ok(sandbox.VertexNav, 'app.js must expose window.VertexNav');
  if (byId.globalSearchResults) byId.globalSearchResults.classList.add('hidden');
  return { sandbox, F: sandbox.VertexFeatures, nav: sandbox.VertexNav, player, byId, storage };
}

const appSrc = fs.readFileSync(path.join(__dirname, '..', 'src', 'app.js'), 'utf8');
const cssSrc = fs.readFileSync(path.join(__dirname, '..', 'src', 'styles.css'), 'utf8');
const htmlSrc = fs.readFileSync(path.join(__dirname, '..', 'src', 'index.html'), 'utf8');

test('progressive: first chunk sync, rest async in order, done last', async () => {
  const { F, byId } = loadApp();
  await sleep(10);
  const ran = [];
  let done = false;
  const jobs = [0, 1, 2, 3].map((n) => () => ran.push(n));
  F.progressiveRender('home', byId.eventList, jobs, () => { done = true; });
  assert.deepEqual(ran, [0], 'only the first chunk blocks the caller');
  assert.equal(F.chunkPending('home'), true);
  assert.equal(done, false);
  await sleep(60);
  assert.deepEqual(ran, [0, 1, 2, 3], 'every chunk lands, in order');
  assert.equal(done, true);
  assert.equal(F.chunkPending('home'), false);
});

test('progressive: cancel and supersede drop pending chunks', async () => {
  const { F, byId } = loadApp();
  await sleep(10);
  const ran = [];
  F.progressiveRender('channels', byId.channelGrid,
    [() => ran.push('a0'), () => ran.push('a1'), () => ran.push('a2')]);
  F.cancelProgressive('channels');
  await sleep(40);
  assert.deepEqual(ran, ['a0'], 'cancelled chunks never run');
  // A newer render on the same surface supersedes the older one.
  F.progressiveRender('channels', byId.channelGrid,
    [() => ran.push('b0'), () => ran.push('b1')]);
  F.progressiveRender('channels', byId.channelGrid,
    [() => ran.push('c0'), () => ran.push('c1')]);
  await sleep(40);
  assert.deepEqual(ran, ['a0', 'b0', 'c0', 'c1'],
    'superseded render appends nothing more');
});

test('chunkJobs: first chunk smaller, indices preserved', () => {
  const { F } = loadApp();
  const seen = [];
  const items = Array.from({ length: 200 }, (_, i) => i);
  const jobs = F.chunkJobs(items, 48, 64, (item, idx) => seen.push([item, idx]));
  assert.equal(jobs.length, 4); // 48 + 64 + 64 + 24
  jobs.forEach((j) => j());
  assert.equal(seen.length, 200);
  assert.deepEqual(seen[199], [199, 199]);
});

test('channels grid chunks: 48 sync, all 200 land, key stamped after', async () => {
  const { F, nav, byId } = loadApp();
  await sleep(10);
  nav.goTab('channels');
  await sleep(10);
  nav.state.channels = Array.from({ length: 200 }, (_, i) => ({
    id: 'c' + i, name: 'Channel ' + i, category: 'Sports',
    streams: [{ label: 'HD', has_token: true }],
  }));
  nav.state.loaded.channels = true;
  F.renderChannels();
  assert.equal(byId.channelGrid.children.length, 48,
    'first chunk paints synchronously');
  assert.equal(F.chunkPending('channels'), true);
  for (let i = 0; i < 100 && F.chunkPending('channels'); i++) await sleep(20);
  assert.equal(byId.channelGrid.children.length, 200,
    'all cards eventually present');
  assert.equal(F.chunkPending('channels'), false);
  assert.ok(F.renderedKey().channels, 'render key stamped on completion');
});

test('payload signatures: identical equal, render-relevant change differs', () => {
  const { F } = loadApp();
  const ev = (id, token) => ({
    id, status: 'live', start_timestamp: 123,
    team1: { name: 'A' }, team2: { name: 'B' },
    tournament: { name: 'League' }, sport: { name: 'Football' },
    streams: [{ label: 'HD', has_token: token }],
  });
  const a = { live: [ev('1', true)], upcoming: [], ended: [] };
  const b = { live: [ev('1', true)], upcoming: [], ended: [] };
  assert.equal(F.eventsSignature(a), F.eventsSignature(b));
  assert.notEqual(F.eventsSignature(a),
    F.eventsSignature({ live: [ev('1', false)], upcoming: [], ended: [] }),
    'token flip changes the signature');
  assert.notEqual(F.eventsSignature(a),
    F.eventsSignature({ live: [ev('2', true)], upcoming: [], ended: [] }));
  const ch = [{ id: 'c1', name: 'One', category: 'Sports', streams: [] }];
  assert.equal(F.channelsSignature(ch), F.channelsSignature(
    [{ id: 'c1', name: 'One', category: 'Sports', streams: [] }]));
  assert.notEqual(F.channelsSignature(ch), F.channelsSignature(
    [{ id: 'c1', name: 'Renamed', category: 'Sports', streams: [] }]));
  const hl = [{ id: 'h1', title: 'Goal', tournament: 'League' }];
  assert.equal(F.highlightsSignature(hl), F.highlightsSignature(
    [{ id: 'h1', title: 'Goal', tournament: 'League' }]));
  const sc = [{ sport: 'football', m: { team1: 'A', team2: 'B', score1: 1, score2: 0, status: 'live' } }];
  assert.notEqual(F.scoresSignature(sc, 'espn', 0), F.scoresSignature(
    [{ sport: 'football', m: { team1: 'A', team2: 'B', score1: 2, score2: 0, status: 'live' } }],
    'espn', 0), 'score change changes the signature');
});

test('auto-refresh skip + dirty deferral are wired in the loaders', () => {
  // Unchanged payload: no dataVersion bump, no render. Changed on a
  // hidden tab: dirty, rendered on entry via switchTab.
  assert.match(appSrc, /const sig = eventsSignature\(state\.events\);/);
  assert.match(appSrc, /const sig = channelsSignature\(state\.channels\);/);
  assert.match(appSrc, /const sig = highlightsSignature\(state\.highlights\);/);
  assert.match(appSrc, /const sig = scoresSignature\(state\.scoresData/);
  assert.match(appSrc, /dirtyRender\.home = true;/);
  assert.match(appSrc, /dirtyRender\.channels = true;/);
  assert.match(appSrc, /if \(dirtyRender\.home \|\| renderedKey\.home !== homeRenderKey\(\)\)/);
  // Source switch still loads events (counts/search) but the render
  // defers when Home is not the visible tab.
  assert.match(appSrc, /if \(state\.tab !== 'home'\) \{\s*\n\s*dirtyRender\.home = true;/);
});

test('IPTV zap: one shared items array per grid, contexts share it', () => {
  const { F } = loadApp();
  const items = [{ id: 'a', name: 'A' }, { id: 'b', name: 'B' }, { id: 'c', name: 'C' }];
  const shared = F.iptvZapItems(items, 'Pl', 'pl1');
  const ctx0 = F.iptvZapContext(items, 'Pl', 'pl1', 0, shared);
  const ctx2 = F.iptvZapContext(items, 'Pl', 'pl1', 2, shared);
  assert.equal(ctx0.items, shared);
  assert.equal(ctx2.items, shared, 'same array reference, not a rebuild');
  assert.equal(ctx2.index, 2);
  assert.equal(shared[1].title, 'B');
  // The grid builds the shared array once and passes it per card.
  assert.match(appSrc, /const zapItems = kind === 'live' \? iptvZapItems\(items, pl\.title, pl\.id\) : null;/);
  assert.match(appSrc, /iptvZapContext\(items, pl\.title, pl\.id, startAt \+ k, zapItems\)/);
  assert.doesNotMatch(appSrc,
    /iptvChannelCard\(\s*ch, kind, pl\.title, pl\.id,\s*kind === 'live' \? iptvZapContext\(items, pl\.title, pl\.id, idx\)/);
});

test('IPTV browse: unchanged re-entry keeps DOM, changed query re-renders', async () => {
  const { F, nav, byId, sandbox } = loadApp();
  await sleep(10);
  nav.goTab('iptv');
  await sleep(10);
  vm.runInContext("openIptvBrowse('mock-pl')", sandbox);
  await sleep(20);
  nav.state.iptv.openGroup = '__all__';
  assert.equal(F.renderIptvBrowse(), true, 'group change renders');
  await sleep(20);
  const kids = [...byId.iptvBrowseBody.children];
  assert.ok(kids.length > 0, 'browse painted');
  assert.equal(F.renderIptvBrowse(), false, 'unchanged: render skipped');
  assert.deepEqual([...byId.iptvBrowseBody.children], kids,
    'same DOM nodes kept');
  nav.state.iptv.query = 'sports';
  assert.equal(F.renderIptvBrowse(), true, 'query change re-renders');
  await sleep(20);
  assert.equal(F.renderIptvBrowse(), false, 'settled again');
  assert.equal(F.renderIptvBrowse(true), true, 'force always renders');
});

test('snapshot index: null when empty, Set of keys otherwise', async () => {
  const { F } = loadApp();
  await sleep(10);
  assert.equal(F.customKeyIndexSnapshot(), null, 'no custom entries: skip');
  const made = F.createCustomPlaylist('La Liga');
  const pl = made.playlist || made;
  F.addChannelToCustomPlaylist(pl.id, {
    source: 'krira', channelId: 'c9', name: 'Nine', category: 'Sports',
  });
  const set = F.customKeyIndexSnapshot();
  assert.ok(set && set.has('krira:c9'));
  assert.match(appSrc, /const customKeys = customKeyIndexSnapshot\(\);/);
  assert.match(appSrc, /refreshCustomFromKrira\(ch, customKeys\);/);
});

test('latency scan roots: only the visible container', async () => {
  const { F, nav, byId } = loadApp();
  await sleep(10);
  nav.state.tab = 'home';
  assert.equal(F.latScanRoots().length, 0, 'home carries no badges');
  nav.state.tab = 'channels';
  assert.equal(F.latScanRoots()[0], byId.channelGrid);
  assert.equal(F.latScanRoots().length, 1);
  nav.state.tab = 'iptv';
  nav.state.iptv.sub = 'browse';
  assert.equal(F.latScanRoots()[0], byId.iptvBrowseBody);
  nav.state.iptv.sub = 'list';
  assert.equal(F.latScanRoots().length, 0, 'playlist list carries no badges');
  // No whole-document badge scans remain.
  assert.doesNotMatch(appSrc,
    /document\.querySelectorAll\('\[data-lat-badge\]'\)/);
  assert.match(appSrc, /const badges = latBadgesInRoots\(\);/);
});

test('row scores patch in place; vendor preload is hls only', () => {
  assert.match(appSrc, /function patchRowScores\(\)/);
  assert.match(appSrc, /if \(patchRowScores\(\)\) \{/);
  assert.match(appSrc, /row\.dataset\.eventId = String\(ev\.id\);/);
  assert.match(htmlSrc, /load\('hls'\)\.catch/);
  assert.doesNotMatch(htmlSrc, /\['hls', 'dash', 'mpegts'\]/);
  // dash/mpegts remain loadable on demand through the same loader.
  assert.match(htmlSrc, /dash: 'vendor\/dash\.all\.min\.js'/);
  assert.match(htmlSrc, /mpegts: 'vendor\/mpegts\.min\.js'/);
});

test('containment + crest dimensions, card B / colour I intact', () => {
  assert.match(cssSrc, /\.tournament-group \{ contain: layout paint; \}/);
  assert.match(cssSrc, /\.grid, \.score-group, \.hero-row \{ contain: layout; \}/);
  assert.match(appSrc, /width="40" height="40"/, 'score crest img dims');
  assert.match(cssSrc, /--brand: #40A4E8/, 'colour I kept');
  assert.match(appSrc, /mc-action is-watch/, 'card B kept');
});
