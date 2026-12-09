// VertexTV — W7 app features tests (IPTV favourites, team follow,
// match reminders, catch-up, zapping, highlight downloads).
// Run: node --test tests/app.features.test.js   (no deps)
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

const ev = (id, t1, t2, mins) => ({
  id, status: 'upcoming',
  start_timestamp: Math.floor(Date.now() / 1000) + mins * 60,
  tournament: { name: 'League' }, sport: { name: 'Football' },
  team1: { name: t1 }, team2: { name: t2 }, streams: [],
});

test('follow: persists, pins first (stable), auto-reminder, unfollow drops auto only', async () => {
  const { F, nav, storage } = loadApp();
  await sleep(10);
  const a = ev('a', 'PSG', 'Marseille', 200);
  const b = ev('b', 'Liverpool', 'Arsenal', 100);
  const c = ev('c', 'Chelsea', 'Everton', 300);
  nav.state.events.upcoming = [a, c, b];
  nav.state.statusFilter = 'upcoming';
  assert.equal(F.toggleFollowTeam('Liverpool'), true);
  assert.deepEqual(JSON.parse(storage.get('vertex.followedTeams')), ['Liverpool']);
  assert.ok(F.isFollowedTeam('liverpool'), 'normalised match');
  // Pinned first; the rest keep feed order.
  assert.deepEqual([...F.filteredEvents()].map((e) => e.id), ['b', 'a', 'c']);
  // Auto-reminder materialised for the followed match.
  assert.equal(F.reminderOn('b'), true);
  assert.equal(F.reminders().find((r) => r.eventId === 'b').source, 'follow');
  // A manual reminder survives unfollowing; the auto one does not.
  assert.equal(F.toggleReminder(a), true);
  assert.equal(F.toggleFollowTeam('Liverpool'), false);
  assert.equal(F.reminderOn('b'), false);
  assert.equal(F.reminderOn('a'), true);
  assert.deepEqual([...F.filteredEvents()].map((e) => e.id), ['a', 'c', 'b']);
});

test('reminders: early fire, kickoff fallback, prune, mute beats auto-sync', async () => {
  const now = Date.now();
  // Pure timing decisions.
  const { F, nav, byId } = loadApp({
    'vertex.reminders': JSON.stringify([{
      eventId: 'seed1', title: 'Seed vs Town', kickoffUtc: now + 4 * 60000,
      source: 'manual', muted: false, firedEarly: false, firedKickoff: false,
    }]),
  });
  // Restart inside the 5-minute window fires immediately.
  assert.equal(F.lastReminderFired().action, 'early');
  assert.match(byId.toast.textContent, /Seed vs Town starts in \d+ minutes?\./);
  const rec = (kickoffUtc, extra) => ({
    eventId: 'x', title: 'X', kickoffUtc, source: 'manual',
    muted: false, firedEarly: false, firedKickoff: false, ...extra,
  });
  assert.equal(F.reminderAction(rec(now + 6 * 60000), now), null);
  assert.equal(F.reminderAction(rec(now + 5 * 60000), now), 'early');
  assert.equal(F.reminderAction(rec(now - 60000), now), 'kickoff');
  assert.equal(F.reminderAction(rec(now - 11 * 60000), now), 'prune');
  assert.equal(F.reminderAction(rec(now + 60000, { muted: true }), now), null);
  assert.equal(F.reminderAction(rec(now - 60000, { firedEarly: true }), now), null,
    'early fire means no second kickoff fire');
  // Missed early window: kickoff fallback fires, then prunes.
  F.reminders().push(rec(now - 2 * 60000));
  const fired = F.checkReminders(now);
  assert.equal(fired.length, 1);
  assert.equal(fired[0].action, 'kickoff');
  F.checkReminders(now + 15 * 60000); // seed (+4m) and fallback (-2m) both past +10m
  assert.equal(F.reminders().length, 0, 'past reminders pruned');
  // Bell off on a followed match mutes; sync does not resurrect it.
  await sleep(10);
  const match = ev('m9', 'Liverpool', 'Arsenal', 120);
  nav.state.events.upcoming = [match];
  F.toggleFollowTeam('Liverpool');
  assert.equal(F.reminderOn('m9'), true);
  assert.equal(F.toggleReminder(match), false);
  assert.equal(F.reminderOn('m9'), false);
  F.syncAutoReminders();
  assert.equal(F.reminderOn('m9'), false, 'muted auto-reminder stays off');
  assert.equal(F.toggleReminder(match), true, 'bell back on');
});

test('IPTV favourites: snapshot persists, list + global search, toggle off', async () => {
  const { F, nav, storage, sandbox } = loadApp();
  await sleep(10);
  nav.goTab('iptv');
  await sleep(10);
  vm.runInContext("openIptvBrowse('mock-pl')", sandbox);
  await sleep(10);
  const chans = nav.state.iptv.browse.channels;
  const sports = chans.find((ch) => ch.id === 'ch-2');
  assert.equal(F.hasArchive(sports), true);
  assert.equal(F.archiveDaysOf(sports), 7);
  assert.equal(F.toggleIptvFav(sports, 'mock-pl', 'Sample IPTV'), true);
  assert.equal(F.isIptvFav('mock-pl', 'ch-2'), true);
  const stored = JSON.parse(storage.get('vertex.iptvFavs'));
  const snap = Object.values(stored)[0];
  assert.equal(snap.name, 'Sample Sports 1');
  assert.equal(snap.group, 'Sports');
  assert.equal(snap.hasArchive, true);
  assert.equal(F.iptvFavList('mock-pl').length, 1);
  assert.equal(F.iptvFavList('other-pl').length, 0);
  // Global search lists the favourite from the local store.
  const groups = F.gsLocalGroups('sample sports');
  const favGroup = groups.find((g) => g.title === 'Favourites');
  assert.ok(favGroup, 'Favourites group in global search');
  assert.equal(favGroup.items[0].name, 'Sample Sports 1');
  assert.equal(F.toggleIptvFav(sports, 'mock-pl', 'Sample IPTV'), false);
  assert.equal(F.iptvFavList('mock-pl').length, 0);
});

test('zap provider: skips unplayable, bounds, goto, label', () => {
  const { F } = loadApp();
  const played = [];
  const ctx = {
    index: 0,
    items: [
      { title: 'One' }, { title: 'Dead' }, { title: 'Three' },
    ],
  };
  const zap = F.createZapProvider(ctx, (item, i) => {
    if (item.title === 'Dead') return false;
    played.push(i);
    return true;
  });
  assert.equal(zap.label(), '1 — One');
  assert.equal(zap.prev(), null);
  assert.equal(zap.next(), 'Three', 'unplayable entry skipped');
  assert.equal(zap.label(), '3 — Three');
  assert.equal(zap.next(), null, 'no wrap at the end');
  assert.equal(zap.goto(3), 'Three', 'goto current: no reload');
  assert.deepEqual(played, [2]);
  assert.equal(zap.goto(99), null);
  assert.equal(zap.goto(0), null);
  assert.equal(zap.goto(1), 'One');
  assert.equal(zap.label(), '1 — One');
});

test('zap integration: Krira list in place, no history stacking, cleared by highlight/close', async () => {
  const { F, nav, player, sandbox } = loadApp();
  await sleep(10);
  nav.goTab('channels');
  await sleep(10);
  const chans = nav.state.channels;
  assert.equal(chans.length, 3);
  F.openChannelStreams(chans[0], F.channelZapContext(chans, 0));
  assert.ok(sandbox.__zap, 'zap provided for channel list');
  assert.equal(sandbox.__zap.label(), '1 — Star Sports 1 HD');
  const stackLen = nav.stack().length;
  const idx = nav.index();
  assert.equal(sandbox.__zap.next(), 'Sky Sports Football');
  assert.equal(player.ctx.key, 'ch:c2');
  assert.equal(nav.stack().length, stackLen, 'zap does not stack history');
  assert.equal(nav.index(), idx);
  assert.equal(sandbox.__zap.label(), '2 — Sky Sports Football');
  assert.equal(sandbox.__zap.next(), 'Willow TV');
  assert.equal(sandbox.__zap.next(), null);
  assert.equal(sandbox.__zap.prev(), 'Sky Sports Football');
  assert.equal(sandbox.__zap.goto(1), 'Star Sports 1 HD');
  // Highlight playback clears zap.
  vm.runInContext("playHighlight({ id: 'hl1', title: 'H' })", sandbox);
  assert.equal(sandbox.__zap, null);
  // Closing the player clears zap too.
  F.openChannelStreams(chans[1], F.channelZapContext(chans, 1));
  assert.ok(sandbox.__zap);
  player.close();
  assert.equal(sandbox.__zap, null);
  assert.equal(nav.state.tab, 'channels');
  // Forward re-open restores zap at the same position.
  nav.goForward();
  assert.ok(sandbox.__zap, 'zap restored on Forward');
  assert.equal(sandbox.__zap.label(), '2 — Sky Sports Football');
});

test('zap integration: IPTV live list, mini preserved', async () => {
  const { F, nav, player, sandbox } = loadApp();
  await sleep(10);
  nav.goTab('iptv');
  await sleep(10);
  vm.runInContext("openIptvBrowse('mock-pl')", sandbox);
  await sleep(10);
  const chans = nav.state.iptv.browse.channels;
  F.playIptvItem(chans[0], 'live', 'Sample IPTV', 'mock-pl',
    F.iptvZapContext(chans, 'Sample IPTV', 'mock-pl', 0));
  assert.equal(sandbox.__zap.label(), '1 — Sample News 1');
  assert.equal(sandbox.__zap.next(), 'Sample News 2');
  assert.equal(player.ctx.key, 'iptv:mock-pl:live:ch-1');
  player._enterMini();
  assert.equal(sandbox.__zap.next(), 'Sample Sports 1');
  assert.equal(player.mini, true, 'zap in mini stays mini');
  assert.equal(nav.stack()[nav.index()].mode, 'mini');
  // Movies never zap.
  F.playIptvItem({ id: 'mv1', name: 'A Movie', group: '' }, 'movie', 'Sample IPTV', 'mock-pl',
    F.iptvZapContext(chans, 'Sample IPTV', 'mock-pl', 0));
  assert.equal(sandbox.__zap, null);
});

test('catch-up: normalise (seconds/ms/ISO, past only), panel, play isLive=false', async () => {
  const { F, player, sandbox } = loadApp();
  await sleep(10);
  const now = Date.now();
  const progs = F.normalizeCatchupPrograms([
    { title: 'Old', startUtc: Math.floor(now / 1000) - 7200, endUtc: Math.floor(now / 1000) - 3600 },
    { title: 'Newer', startUtc: now - 1800000, endUtc: now - 600000 },
    { title: 'Future', startUtc: Math.floor(now / 1000) + 3600, endUtc: Math.floor(now / 1000) + 7200 },
    { title: 'NoEnd', startUtc: new Date(now - 4 * 3600000).toISOString() },
    { title: 'Garbage', startUtc: 'not-a-date' },
  ], now);
  assert.deepEqual([...progs].map((p) => p.title), ['Newer', 'Old', 'NoEnd']);
  assert.equal(progs[0].durationMins, 20);
  assert.equal(progs[1].durationMins, 60);
  assert.equal(progs[2].durationMins, 60, 'missing end defaults to 60');
  // Panel opens against the mock programmes and closes.
  const item = { id: 'ch-2', name: 'Sample Sports 1', group: 'Sports', hasArchive: true, archiveDays: 7 };
  await F.openCatchup(item, 'mock-pl', 'Sample IPTV');
  assert.equal(F.isCatchupOpen(), true);
  F.closeCatchup();
  assert.equal(F.isCatchupOpen(), false);
  // Playing a programme: not live, no zap.
  F.playCatchupProgram(item, 'mock-pl', progs[0]);
  assert.equal(player.ctx.isLive, false);
  assert.match(player.ctx.key, /^catchup:mock-pl:ch-2:\d+$/);
  assert.equal(sandbox.__zap, null);
});

test('highlight downloads: batched check, download, cached, progress pct', async () => {
  const { F } = loadApp();
  await sleep(10);
  assert.equal(F.hlProgressPct(50, 200), 25);
  assert.equal(F.hlProgressPct(300, 200), 100);
  assert.equal(F.hlProgressPct(10, 0), null);
  F.scheduleHlCacheChecks(['hl1', 'hl2']);
  await sleep(20);
  assert.equal(F.hlCacheState.get('hl1'), 'none');
  const [ok] = await Promise.all([F.downloadHighlight({ id: 'hl1' }), sleep(120)]);
  assert.equal(ok, true);
  assert.equal(F.hlCacheState.get('hl1'), 'cached');
  assert.equal(await F.downloadHighlight({ id: 'hl1' }), true, 'already cached: no re-download');
  assert.equal(await F.downloadHighlight({}), false, 'no id: honest failure');
  // A fresh check of a downloaded highlight reports cached.
  F.hlCacheState.delete('hl1');
  F.scheduleHlCacheChecks(['hl1']);
  await sleep(20);
  assert.equal(F.hlCacheState.get('hl1'), 'cached');
});

test('channels header count follows category filter; player open blurs card focus', async () => {
  const { F, nav, byId, sandbox } = loadApp();
  await sleep(10);
  nav.goTab('channels');
  await sleep(10);
  assert.equal(nav.state.channels.length, 3);
  assert.match(byId.channelStatus.textContent, /^3 channels/);
  nav.state.channelCategory = 'Cricket';
  F.renderChannels();
  assert.match(byId.channelStatus.textContent, /^2 of 3 channels/,
    'filtered count, not the feed total');
  nav.state.channelCategory = 'Football';
  F.renderChannels();
  assert.match(byId.channelStatus.textContent, /^1 of 3 channels/);
  nav.state.channelCategory = 'all';
  F.renderChannels();
  assert.match(byId.channelStatus.textContent, /^3 channels/);
  // Space-after-open fix: the clicked card button must not keep
  // focus into the player (player leaves Space to focused buttons).
  const btn = { tagName: 'BUTTON', blurred: false, blur() { this.blurred = true; } };
  sandbox.document.activeElement = btn;
  const chans = nav.state.channels;
  F.openChannelStreams(chans[0], F.channelZapContext(chans, 0));
  assert.equal(btn.blurred, true, 'active element blurred on player open');
  // A text field is never blurred out from under the user.
  const input = { tagName: 'INPUT', blurred: false, blur() { this.blurred = true; } };
  sandbox.document.activeElement = input;
  F.blurActiveForPlayer();
  assert.equal(input.blurred, false);
});

test('card multi-view button queues (does not open) and toasts the count', async () => {
  const { F, byId, sandbox } = loadApp();
  await sleep(10);
  const calls = [];
  sandbox.MultiView = {
    add(item, options) { calls.push({ item, options }); return true; },
    isOpen: () => false,
    close() {},
    pendingCount: () => 2,
  };
  const item = { title: 'Match', sub: 'League', resolve: () => Promise.resolve({}) };
  F.addToMultiView(item);
  assert.equal(calls.length, 1);
  assert.equal(calls[0].item, item);
  assert.equal(calls[0].options.queue, true, 'cards queue, never open directly');
  assert.match(byId.toast.textContent, /Queued for multi-view \(2\)/);
  // Cap refusal: multiview.js already toasted the reason; app stays quiet.
  sandbox.MultiView.add = () => false;
  byId.toast.textContent = 'full toast from multiview';
  F.addToMultiView(item);
  assert.equal(byId.toast.textContent, 'full toast from multiview');
});

test('Design B channel card: clean face, kebab menu holds the actions', async () => {
  const { F, nav, byId, sandbox } = loadApp();
  await sleep(10);
  nav.goTab('channels');
  await sleep(10);
  const grid = byId.channelGrid;
  assert.ok(grid.children.length >= 3, 'mock channels rendered');
  const card = grid.children[0];
  assert.match(card.className, /card-b/);
  assert.match(card.innerHTML, /play-pill/, 'Play pill on the card face');
  assert.match(card.innerHTML, /badge-slot/, 'fixed latency badge slot');
  assert.match(card.innerHTML, /card-kebab-slot/, 'kebab slot top-right');
  assert.doesNotMatch(card.innerHTML, /data-star|card-pl|card-mv/,
    'no scattered star / add / multi-view icons on the face');
  // Open the kebab: playlist, multi-view, favourite — in that order.
  const kebab = card.querySelector('.card-kebab-slot').children[0];
  assert.ok(kebab, 'kebab control built');
  kebab.dispatch('click', { stopPropagation() {}, preventDefault() {} });
  assert.equal(F.isCardMenuOpen(), true);
  const menu = sandbox.document.body.children.find(
    (el) => (el.className || '').includes('card-menu'));
  assert.ok(menu, 'shared menu popover exists');
  const labels = menu.children.map((b) => b.innerHTML.replace(/<[^>]+>/g, ''));
  assert.deepEqual(labels, ['Add to playlist', 'Add to multi-view', 'Favourite']);
  // Activating Favourite toggles and closes; reopening flips the label.
  menu.children[2].dispatch('click', { stopPropagation() {} });
  assert.equal(F.isCardMenuOpen(), false, 'menu closes on select');
  kebab.dispatch('click', { stopPropagation() {}, preventDefault() {} });
  const labels2 = menu.children.map((b) => b.innerHTML.replace(/<[^>]+>/g, ''));
  assert.equal(labels2[2], 'Unfavourite');
  F.closeCardMenu(false);
});

test('Design B IPTV card: catch-up only with archive, badge slot aligned', async () => {
  const { F, sandbox } = loadApp();
  await sleep(10);
  const withArchive = F.iptvChannelCard(
    { id: 'ch-2', name: 'Sample Sports 1', logo: '', group: 'Sports', hasArchive: true, archiveDays: 7 },
    'live', 'Sample IPTV', 'mock-pl', null);
  assert.match(withArchive.className, /card-b has-epg/);
  assert.match(withArchive.innerHTML, /badge-slot/);
  assert.doesNotMatch(withArchive.innerHTML, /card-star|card-catchup|card-pl|card-mv/);
  const kebab = withArchive.querySelector('.card-kebab-slot').children[0];
  kebab.dispatch('click', { stopPropagation() {}, preventDefault() {} });
  const menu = sandbox.document.body.children.find(
    (el) => (el.className || '').includes('card-menu'));
  const labels = menu.children.map((b) => b.innerHTML.replace(/<[^>]+>/g, ''));
  assert.deepEqual(labels,
    ['Add to playlist', 'Add to multi-view', 'Favourite', 'Catch-up (7 days)']);
  F.closeCardMenu(false);
  // No archive -> no catch-up item; movies get multi-view only.
  const plain = F.iptvChannelCard(
    { id: 'ch-0', name: 'Sample News 1', logo: '', group: 'News' },
    'live', 'Sample IPTV', 'mock-pl', null);
  plain.querySelector('.card-kebab-slot').children[0]
    .dispatch('click', { stopPropagation() {}, preventDefault() {} });
  assert.deepEqual(
    menu.children.map((b) => b.innerHTML.replace(/<[^>]+>/g, '')),
    ['Add to playlist', 'Add to multi-view', 'Favourite']);
  F.closeCardMenu(false);
  const movie = F.iptvChannelCard(
    { id: 'mv-1', name: 'A Movie', logo: '', group: 'Drama' },
    'movie', 'Sample IPTV', 'mock-pl', null);
  movie.querySelector('.card-kebab-slot').children[0]
    .dispatch('click', { stopPropagation() {}, preventDefault() {} });
  assert.deepEqual(
    menu.children.map((b) => b.innerHTML.replace(/<[^>]+>/g, '')),
    ['Add to multi-view']);
  F.closeCardMenu(false);
});

test('favourite notifications: goes-live once, settings toggle gates follow reminders', async () => {
  const now = Date.now();
  const { F, nav, byId, storage } = loadApp({
    'vertex.followedTeams': JSON.stringify(['Liverpool']),
  });
  await sleep(10);
  // Default ON, and the Settings switch reflects it.
  assert.equal(nav.state.favTeamNotify, true, 'default on');
  assert.equal(byId.favTeamNotify.checked, true, 'switch on');

  const live = { ...ev('lv1', 'Liverpool', 'Arsenal', -30), status: 'live' };
  const other = { ...ev('lv2', 'Chelsea', 'Everton', -20), status: 'live' };
  nav.state.events.live = [live, other];
  const fired = F.checkLiveFavouriteNotifications(now);
  assert.equal(fired.length, 1, 'only the favourite team match');
  assert.equal(fired[0].action, 'live');
  assert.match(fired[0].body, /Liverpool vs Arsenal is live now\./);
  assert.match(byId.toast.textContent, /is live now/);
  // No duplicate on the next feed load / restart (persisted).
  assert.equal(F.checkLiveFavouriteNotifications(now + 60000).length, 0);
  assert.ok(JSON.parse(storage.get('vertex.favLiveNotified')).lv1, 'persisted dedupe');

  // Kickoff reminder already fired for a match: no second live ping.
  const live2 = { ...ev('lv3', 'Liverpool', 'Man City', -2), status: 'live' };
  nav.state.events.live = [live2];
  F.reminders().push({
    eventId: 'lv3', title: 'Liverpool vs Man City', kickoffUtc: now - 2 * 60000,
    source: 'follow', muted: false, firedEarly: false, firedKickoff: true,
  });
  assert.equal(F.checkLiveFavouriteNotifications(now).length, 0, 'no duplicate after kickoff ping');

  // Toggle off in Settings: persists, follow reminders + live pings
  // go silent, manual reminders still fire.
  byId.favTeamNotify.checked = false;
  byId.favTeamNotify.dispatch('change');
  assert.equal(nav.state.favTeamNotify, false);
  assert.equal(storage.get('vertex.favTeamNotify'), '0');
  const live3 = { ...ev('lv4', 'Liverpool', 'Spurs', -5), status: 'live' };
  nav.state.events.live = [live3];
  assert.equal(F.checkLiveFavouriteNotifications(now).length, 0, 'live ping off');
  F.reminders().push({
    eventId: 'up1', title: 'Liverpool vs Spurs', kickoffUtc: now + 4 * 60000,
    source: 'follow', muted: false, firedEarly: false, firedKickoff: false,
  }, {
    eventId: 'up2', title: 'Manual vs Town', kickoffUtc: now + 4 * 60000,
    source: 'manual', muted: false, firedEarly: false, firedKickoff: false,
  });
  const fired2 = F.checkReminders(now);
  assert.deepEqual([...fired2].map((f) => f.eventId), ['up2'], 'manual only while toggle off');
  // Back on: the held follow reminder fires inside its window.
  byId.favTeamNotify.checked = true;
  byId.favTeamNotify.dispatch('change');
  assert.equal(storage.get('vertex.favTeamNotify'), '1');
  assert.ok(F.reminders().find((r) => r.eventId === 'up1').firedEarly, 'held reminder fires when re-enabled');
});

test('multi-view items carry key/servers/serverIndex/isLive; picker source lists live', async () => {
  const { F, nav, sandbox } = loadApp();
  await sleep(10);
  const liveEv = {
    ...ev('mv1', 'Arsenal', 'Chelsea', -10), status: 'live',
    streams: [
      { id: 's1', title: 'Server One', stream_type: 'hls', url: 'x' },
      { id: 's2', title: 'Server Two', stream_type: 'hls', url: 'y' },
    ],
  };
  const item = F.eventMultiViewItem(liveEv);
  assert.equal(item.key, 'ev:mv1');
  assert.equal(item.isLive, true);
  assert.equal(item.servers.length, 2);
  assert.deepEqual([...item.servers].map((s) => s.label), ['Server One', 'Server Two']);
  assert.equal(typeof item.servers[0].resolve, 'function');
  assert.equal(item.serverIndex, 0);
  assert.equal(typeof item.resolve, 'function');

  const chItem = F.channelMultiViewItem({
    id: 'ch9', name: 'Sports HD', category: 'Sports',
    streams: [{ title: 'Main', stream_type: 'hls', url: 'z' }],
  });
  assert.equal(chItem.key, 'ch:ch9');
  assert.equal(chItem.isLive, true);
  assert.equal(chItem.servers.length, 1);
  assert.equal(chItem.serverIndex, 0);

  nav.state.events.live = [liveEv, { ...ev('mv2', 'A', 'B', -5), status: 'live', streams: [] }];
  const pickerItems = sandbox.__mvLiveItems();
  assert.equal(pickerItems.length, 1, 'only live matches with streams listed');
  assert.equal(pickerItems[0].key, 'ev:mv1');
  assert.equal(typeof sandbox.__mvPlaySingle, 'function');
});
