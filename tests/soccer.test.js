// VertexTV — Soccer Streams tests.
// Run: node --test tests/soccer.test.js   (no deps)
//
// Loads the REAL src/app.js in a vm with a stub DOM (same harness
// as tests/nav.test.js); mock invoke answers get_soccer_streams
// with the demo list. Covers: live-first ordering, All/Live/
// Upcoming filter + search, clock-driven status flips, the embed
// watch view (sandbox without allow-popups, back clears it),
// embed-host pinning, reminder reuse, and the 5-minute
// auto-refresh constant. Parser coverage lives in soccer.rs.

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

function loadApp(search) {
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
    URL,
    location: { search: search || '' },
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

// Spread into a test-realm array (vm arrays fail deepStrictEqual).

const soccer = (sandbox) => sandbox.VertexSoccer;

test('soccer tab loads demo list, live first', async () => {
  const { sandbox, nav } = loadApp();
  await sleep(10);
  nav.goTab('soccer');
  await sleep(10);
  const S = soccer(sandbox);
  assert.ok(S, 'app.js must expose window.VertexSoccer');
  assert.equal(S.state.loaded.soccer, true);
  const visible = S.soccerVisible();
  assert.equal(visible.length, 6);
  assert.equal(visible[0].status, 'live');
  assert.equal(visible[1].status, 'live');
  assert.equal(visible[2].status, 'upcoming');
  // Upcoming ascending by kickoff.
  const kicks = [...visible.slice(2)].map((v) => v.m.kickoff_utc);
  assert.deepEqual(kicks, [...kicks].sort((a, b) => a - b));
});

test('filter + search narrow the list', async () => {
  const { sandbox, nav } = loadApp();
  await sleep(10);
  nav.goTab('soccer');
  await sleep(10);
  const S = soccer(sandbox);
  S.state.soccer.filter = 'live';
  assert.equal(S.soccerVisible().length, 2);
  S.state.soccer.filter = 'upcoming';
  assert.equal(S.soccerVisible().length, 4);
  S.state.soccer.filter = 'all';
  S.state.soccer.query = 'arsenal';
  const hits = S.soccerVisible();
  assert.equal(hits.length, 1);
  assert.match(hits[0].m.name, /Arsenal/);
  S.state.soccer.query = 'no such team';
  assert.equal(S.soccerVisible().length, 0);
});

test('status flips with the clock, ended drops out', async () => {
  const { sandbox } = loadApp();
  await sleep(10);
  const S = soccer(sandbox);
  const now = Math.floor(Date.now() / 1000);
  const m = {
    id: 'x', name: 'A vs B', status: 'upcoming',
    kickoff_utc: now + 3600, live_until_utc: now + 3600 + 9000,
    embed_url: 'https://beststreameast.xyz/match/a-vs-b/1/',
  };
  assert.equal(S.soccerStatusOf(m, now * 1000), 'upcoming');
  assert.equal(S.soccerStatusOf(m, (now + 3600) * 1000), 'live');
  assert.equal(S.soccerStatusOf(m, (now + 3600 + 9000) * 1000), 'ended');
  // Source badge live before listed kickoff still reads live.
  assert.equal(S.soccerStatusOf({ ...m, status: 'live' }, now * 1000), 'live');
});

test('match opens player window, bar shows, list stays usable', async () => {
  const { sandbox, nav, byId } = loadApp();
  await sleep(10);
  nav.goTab('soccer');
  await sleep(10);
  const S = soccer(sandbox);
  const first = S.soccerVisible()[0].m;
  assert.equal(await S.openSoccerWatch(first), true);
  assert.equal(S.state.soccer.watching.id, first.id);
  assert.equal(byId.soccerPlayerBar.classList.contains('hidden'), false);
  assert.equal(byId.soccerPlayerTitle.textContent, first.name);
  assert.match(byId.soccerPlayerSub.textContent, /Soccer player window/);
  // The list is never swapped out for a watch view.
  assert.equal(byId.soccerList.classList.contains('hidden'), false);
  // Clicking another match replaces the player window content.
  const second = S.soccerVisible()[1].m;
  assert.equal(await S.openSoccerWatch(second), true);
  assert.equal(S.state.soccer.watching.id, second.id);
  assert.equal(byId.soccerPlayerTitle.textContent, second.name);
  // Close player clears now-playing.
  await S.closeSoccerWatch();
  assert.equal(S.state.soccer.watching, null);
  assert.equal(byId.soccerPlayerBar.classList.contains('hidden'), true);
});

test('player window closed from its title bar clears now-playing', async () => {
  const { sandbox, nav, byId } = loadApp();
  await sleep(10);
  nav.goTab('soccer');
  await sleep(10);
  const S = soccer(sandbox);
  await S.openSoccerWatch(S.soccerVisible()[0].m);
  assert.ok(S.state.soccer.watching);
  S.onSoccerPlayerClosed();
  assert.equal(S.state.soccer.watching, null);
  assert.equal(byId.soccerPlayerBar.classList.contains('hidden'), true);
});

test('leaving the tab keeps the player window playing', async () => {
  const { sandbox, nav } = loadApp();
  await sleep(10);
  nav.goTab('soccer');
  await sleep(10);
  const S = soccer(sandbox);
  await S.openSoccerWatch(S.soccerVisible()[0].m);
  assert.ok(S.state.soccer.watching);
  nav.goTab('home');
  assert.ok(S.state.soccer.watching, 'separate window keeps playing');
  nav.goTab('soccer');
  assert.ok(S.state.soccer.watching);
});

test('player-open failure shows a clean error card with retry', async () => {
  const { sandbox, nav, byId } = loadApp();
  await sleep(10);
  nav.goTab('soccer');
  await sleep(10);
  const S = soccer(sandbox);
  const first = S.soccerVisible()[0].m;
  S.showSoccerPlayerError(first, 'The soccer player window did not open.');
  assert.equal(byId.soccerPlayerError.classList.contains('hidden'), false);
  assert.match(byId.soccerPlayerError.innerHTML, /player window could not be opened/);
  assert.match(byId.soccerPlayerError.innerHTML, /btnSoccerPlayerRetry/);
  assert.match(byId.soccerPlayerError.innerHTML, /btnSoccerPlayerDismiss/);
  assert.equal(S.state.soccer.watching, null);
});

test('embed host is pinned in the frontend too', async () => {
  const { sandbox } = loadApp();
  await sleep(10);
  const S = soccer(sandbox);
  assert.equal(S.soccerEmbedAllowed('https://beststreameast.xyz/match/a/1/'), true);
  assert.equal(S.soccerEmbedAllowed('https://www.beststreameast.xyz/match/a/1/'), true);
  assert.equal(S.soccerEmbedAllowed('http://beststreameast.xyz/match/a/1/'), false);
  assert.equal(S.soccerEmbedAllowed('https://beststreameast.xyz.evil.com/match/a/1/'), false);
  assert.equal(S.soccerEmbedAllowed('https://example.com/match/a/1/'), false);
  assert.equal(S.soccerEmbedAllowed('javascript:alert(1)'), false);
  // A refused embed never opens the player window.
  assert.equal(await S.openSoccerWatch({
    id: 'bad', name: 'Bad vs Host', status: 'live',
    kickoff_utc: 0, live_until_utc: 0,
    embed_url: 'https://example.com/match/bad/1/',
  }), false);
  assert.equal(S.state.soccer.watching, null);
});

test('reminder bell reuses the match reminder store', async () => {
  const { sandbox, nav } = loadApp();
  await sleep(10);
  nav.goTab('soccer');
  await sleep(10);
  const S = soccer(sandbox);
  const upcoming = S.soccerVisible().find((v) => v.status === 'upcoming').m;
  vm.runInContext(
    `toggleReminder(soccerReminderEvent(state.soccer.matches.find((m) => m.id === ${JSON.stringify(upcoming.id)})))`,
    sandbox);
  const reminders = sandbox.VertexFeatures.reminders();
  const rec = reminders.find((r) => String(r.eventId) === 'soccer:' + upcoming.id);
  assert.ok(rec, 'reminder record created');
  assert.equal(rec.kickoffUtc, upcoming.kickoff_utc * 1000);
  assert.equal(rec.title, upcoming.name);
});

test('auto-refresh cadence is five minutes', async () => {
  const { sandbox } = loadApp();
  await sleep(10);
  assert.equal(soccer(sandbox).SOCCER_REFRESH_MS, 5 * 60 * 1000);
});

test('direct playback opens the own player first', async () => {
  const { sandbox, nav, byId, player } = loadApp('?mockStream=https://example.net/live.m3u8');
  await sleep(10);
  nav.goTab('soccer');
  await sleep(10);
  const S = soccer(sandbox);
  const first = S.soccerVisible()[0].m;
  assert.equal(await S.openSoccerWatch(first), true);
  assert.equal(S.state.soccer.watchingMode, 'direct');
  assert.equal(player.ctx.key, 'soccer:' + first.id);
  assert.equal(player.ctx.title, first.name);
  assert.match(byId.soccerPlayerSub.textContent, /VertexTV player/);
  assert.equal(byId.btnSoccerFocus.classList.contains('hidden'), true);
  // The stream option hands the player the pre-resolved session,
  // then re-resolves fresh on the next ask.
  const opt = player.ctx.streams[0];
  assert.equal((await opt.resolve()).proxy_url, 'https://example.net/live.m3u8');
  assert.equal((await opt.resolve()).proxy_url, 'https://example.net/live.m3u8');
  // Closing from the bar stops direct playback and clears state.
  await S.closeSoccerWatch();
  assert.equal(S.state.soccer.watching, null);
  assert.equal(S.state.soccer.watchingMode, null);
});

test('direct playback failure falls back to the player window', async () => {
  const { sandbox, nav, byId, player } = loadApp('?mockStream=https://example.net/live.m3u8');
  await sleep(10);
  nav.goTab('soccer');
  await sleep(10);
  const S = soccer(sandbox);
  const first = S.soccerVisible()[0].m;
  await S.openSoccerWatch(first);
  assert.equal(S.state.soccer.watchingMode, 'direct');
  // Player exhausted recovery -> onError hook -> window fallback.
  S.onSoccerDirectFailed();
  await sleep(10);
  assert.equal(S.state.soccer.watchingMode, 'window');
  assert.equal(S.state.soccer.watching.id, first.id);
  assert.match(byId.soccerPlayerSub.textContent, /Soccer player window/);
  assert.equal(player._open, false);
});

test('resolve failure falls back to the player window with the bar accurate', async () => {
  const { sandbox, nav, byId } = loadApp(); // no mockStream: direct resolve rejects
  await sleep(10);
  nav.goTab('soccer');
  await sleep(10);
  const S = soccer(sandbox);
  const first = S.soccerVisible()[0].m;
  assert.equal(await S.openSoccerWatch(first), true);
  assert.equal(S.state.soccer.watchingMode, 'window');
  assert.match(byId.soccerPlayerSub.textContent, /Soccer player window/);
});

test('player diagnostics render in the now-playing bar', async () => {
  const { sandbox, nav, byId } = loadApp();
  await sleep(10);
  nav.goTab('soccer');
  await sleep(10);
  const S = soccer(sandbox);
  const first = S.soccerVisible()[0].m;
  assert.equal(await S.openSoccerWatch(first), true);
  assert.equal(S.state.soccer.watchingMode, 'window');
  S.onSoccerDiag({ kind: 'opening', host: 'beststreameast.xyz', detail: 'loading player window' });
  S.onSoccerDiag({ kind: 'loaded', host: 'beststreameast.xyz', detail: 'page loaded' });
  S.onSoccerDiag({ kind: 'player', host: '', detail: 'no-video videos=0 frames=1' });
  assert.equal(byId.soccerPlayerDiag.classList.contains('hidden'), false);
  assert.match(byId.soccerPlayerDiag.textContent, /no-video/);
  assert.equal(
    S.soccerDiagLabel({ kind: 'capture', host: 'cdn.example.net', detail: 'stream candidate found, checking it' }),
    'stream candidate found, checking it (cdn.example.net)');
  assert.match(byId.soccerPlayerDiag.textContent, /Open in browser/);
  // Playing state clears the browser hint.
  S.onSoccerDiag({ kind: 'player', host: '', detail: 'playing videos=1 frames=1' });
  assert.match(byId.soccerPlayerDiag.textContent, /playing/);
  assert.doesNotMatch(byId.soccerPlayerDiag.textContent, /use Open in browser/);
  // Trail is capped and junk payloads are ignored.
  S.onSoccerDiag(null);
  S.onSoccerDiag({ nope: true });
  for (let i = 0; i < 20; i++) S.onSoccerDiag({ kind: 'nav', host: 'h' + i + '.example.net', detail: 'navigating' });
  assert.ok(S.state.soccer.diag.length <= 12);
  await S.closeSoccerWatch();
  assert.equal(S.state.soccer.diag.length, 0);
});

test('open in browser fallback uses the watching match', async () => {
  const { sandbox, nav } = loadApp();
  await sleep(10);
  nav.goTab('soccer');
  await sleep(10);
  const S = soccer(sandbox);
  const first = S.soccerVisible()[0].m;
  assert.equal(await S.openSoccerWatch(first), true);
  // Demo embed is allowed in mock mode; the command resolves.
  assert.equal(await S.openSoccerInBrowser(), true);
  assert.equal(await S.openSoccerInBrowser(first), true);
  // A foreign embed is refused before any invoke.
  assert.equal(await S.openSoccerInBrowser({
    id: 'x', name: 'A vs B', embed_url: 'https://example.com/match/a/1/',
  }), false);
});

test('match list is default, website toggle swaps modes', async () => {
  const { sandbox, nav, byId } = loadApp();
  // index.html ships #player-root hidden; mirror that in the stub.
  sandbox.document.getElementById('player-root').hidden = true;
  await sleep(10);
  nav.goTab('soccer');
  await sleep(20);
  const S = soccer(sandbox);
  // Native match list is the default surface (v0.4.13); the raw
  // website is only the secondary toggle.
  assert.equal(S.state.soccer.mode, 'list');
  assert.equal(byId['view-soccer'].classList.contains('soccer-site-mode'), false);
  S.setSoccerMode('site');
  await sleep(20);
  assert.equal(byId['view-soccer'].classList.contains('soccer-site-mode'), true);
  assert.match(byId.soccerSiteStatus.textContent, /Demo data/);
  S.setSoccerMode('list');
  assert.equal(S.state.soccer.mode, 'list');
  assert.equal(byId['view-soccer'].classList.contains('soccer-site-mode'), false);
  S.setSoccerMode('site');
  await sleep(20);
  assert.equal(S.state.soccer.mode, 'site');
  assert.equal(byId['view-soccer'].classList.contains('soccer-site-mode'), true);
  // Leaving and returning the tab re-shows the site (mock invoke).
  nav.goTab('home');
  await sleep(10);
  nav.goTab('soccer');
  await sleep(20);
  assert.match(byId.soccerSiteStatus.textContent, /Demo data|Loading/);
});

test('site status shows host trail, browser hint only on embed', async () => {
  const { sandbox, nav, byId } = loadApp();
  sandbox.document.getElementById('player-root').hidden = true;
  await sleep(10);
  nav.goTab('soccer');
  await sleep(20);
  const S = soccer(sandbox);
  S.onSoccerDiag({ kind: 'loaded', host: 'streamking.cx', detail: 'page loaded' });
  S.onSoccerDiag({ kind: 'player', host: '', detail: 'no-video videos=0 frames=0' });
  assert.match(byId.soccerSiteStatus.textContent, /streamking\.cx/);
  assert.doesNotMatch(byId.soccerSiteStatus.textContent, /Open in browser/);
  S.onSoccerDiag({ kind: 'loaded', host: 'beststreameast.xyz', detail: 'page loaded' });
  S.onSoccerDiag({ kind: 'player', host: '', detail: 'no-video videos=0 frames=1' });
  assert.match(byId.soccerSiteStatus.textContent, /Open in browser/);
  assert.match(byId.soccerSiteStatus.textContent, /via streamking\.cx/);
  S.onSoccerDiag({ kind: 'popup-blocked', host: 'ads.example.net', detail: 'popup blocked' });
  assert.match(byId.soccerSiteStatus.textContent, /Popup blocked ads\.example\.net/);
});

test('finding-stream panel shows while resolving, cancel hides it', async () => {
  const { sandbox, nav, byId } = loadApp('?mockCapture=1');
  await sleep(10);
  nav.goTab('soccer');
  await sleep(10);
  const S = soccer(sandbox);
  const first = S.soccerVisible()[0].m;
  const pending = S.openSoccerWatch(first); // mock capture holds it open
  await sleep(20);
  assert.equal(S.state.soccer.watchingMode, 'resolving');
  assert.equal(byId.soccerCapturePanel.classList.contains('hidden'), false);
  // Capture diagnostics mirror into the panel status.
  S.onSoccerDiag({
    kind: 'capture', host: 'beststreameast.xyz',
    detail: 'finding stream: waiting for player (1 candidates, 1 rejected, last: manifest_http_403, 38s left; tap play if it shows)',
  });
  assert.match(byId.soccerCaptureStatus.textContent, /manifest_http_403/);
  assert.match(byId.soccerPlayerDiag.textContent, /manifest_http_403/);
  // Bounds measure from the host for the Rust child webview.
  byId.soccerCaptureHost.getBoundingClientRect = () => ({
    left: 300, top: 220, width: 760, height: 428,
  });
  assert.deepEqual({ ...S.soccerCaptureBounds() },
    { x: 300, y: 220, width: 760, height: 428 });
  // Cancel button closes the watch and hides the panel.
  byId.btnSoccerCaptureCancel.dispatch('click');
  await sleep(10);
  assert.equal(S.state.soccer.watching, null);
  assert.equal(byId.soccerCapturePanel.classList.contains('hidden'), true);
  pending.catch(() => {});
});

test('panel hides after fallback to the player window', async () => {
  const { sandbox, nav, byId } = loadApp();
  await sleep(10);
  nav.goTab('soccer');
  await sleep(10);
  const S = soccer(sandbox);
  await S.openSoccerWatch(S.soccerVisible()[0].m);
  assert.equal(S.state.soccer.watchingMode, 'window');
  assert.equal(byId.soccerCapturePanel.classList.contains('hidden'), true);
});
