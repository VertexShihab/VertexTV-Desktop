// VertexTV — offline-server badges tests (Part 1).
// Run: node --test tests/health.test.js   (no deps)
//
// Loads the REAL src/app.js and src/player.js in vms with stub DOMs
// (same harness shape as app.features / player.features) and drives
// the health aggregation, chip, cache/TTL, race and picker logic
// through the same entry points the UI uses. Backend classification
// + probing are covered by the Rust tests in net.rs / iptv.rs.
'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
// Objects built inside the vm realm fail deepStrictEqual on
// prototype identity alone; compare their JSON shape instead.
function eq(actual, expected, msg) {
  assert.equal(JSON.stringify(actual), JSON.stringify(expected), msg);
}

// --- app.js harness ---------------------------------------------------------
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

function loadApp() {
  const byId = {};
  const mainScroll = new El('div');
  const storage = new Map();
  const unrefTimeout = (fn, ms, ...a) => { const t = setTimeout(fn, ms, ...a); t.unref(); return t; };
  const unrefInterval = (fn, ms, ...a) => { const t = setInterval(fn, ms, ...a); t.unref(); return t; };
  const player = {
    ctx: null, mini: false, menuOpen: false, openCount: 0, _open: false,
    open(ctx) { this.ctx = { ...ctx }; this._open = true; this.mini = false; this.openCount++; },
    close() { if (this._open) { this._open = false; if (this.onClose) this.onClose(); } },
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
    // Manifest fetch stub for the race: ok unless the URL says 403.
    fetch: (url) => Promise.resolve(String(url).includes('blocked')
      ? { ok: false, status: 403, body: { cancel() {} } }
      : String(url).includes('gone451')
        ? { ok: false, status: 451, body: { cancel() {} } }
        : { ok: true, status: 200, body: { cancel() {} } }),
    AbortController,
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
  if (byId.globalSearchResults) byId.globalSearchResults.classList.add('hidden');
  return { sandbox, F: sandbox.VertexFeatures, nav: sandbox.VertexNav, player, byId };
}

const st = (health, ms) => ({ health, ms: ms == null ? null : ms });

test('aggregateHealth: offline only when every stream offline', () => {
  const { F } = loadApp();
  eq(F.aggregateHealth([st('offline'), st('offline')]),
    { health: 'offline', online: 0, offline: 2, unknown: 0, total: 2, ms: null });
  // Mixed: online wins, ms is the fastest online stream.
  eq(F.aggregateHealth([st('offline'), st('online', 90), st('online', 40)]),
    { health: 'online', online: 2, offline: 1, unknown: 0, total: 3, ms: 40 });
  // Offline + unknown is not offline (the unknown may play).
  assert.equal(F.aggregateHealth([st('offline'), st('unknown')]).health, 'unknown');
  assert.equal(F.aggregateHealth([]).health, 'unknown');
  assert.equal(F.aggregateHealth(null).health, 'unknown');
  // Garbage health values normalise to unknown, never offline.
  assert.equal(F.aggregateHealth([st('dead'), st('')]).health, 'unknown');
  // Online without ms (proxy path) stays online.
  eq(F.aggregateHealth([st('online')]),
    { health: 'online', online: 1, offline: 0, unknown: 0, total: 1, ms: null });
});

test('healthChipState: Offline / mixed / latency / last-known, never Unknown', () => {
  const { F } = loadApp();
  const entry = (streams, extra) => ({ streams, ...(extra || {}) });
  // All offline: clear badge + muted card.
  let chip = F.healthChipState(entry([st('offline'), st('offline')]));
  assert.equal(chip.text, 'Offline');
  assert.equal(chip.cls, 'offline');
  assert.equal(chip.cardOffline, true);
  // Mixed known: concise count, card not muted.
  chip = F.healthChipState(entry([st('online', 80), st('online', 90), st('offline')]));
  assert.equal(chip.text, '2/3 online');
  assert.equal(chip.cls, 'mixed');
  assert.equal(chip.cardOffline, false);
  // Mixed with an unknown: denominator is the known count, title
  // carries the full breakdown.
  chip = F.healthChipState(entry([st('online', 80), st('offline'), st('unknown')]));
  assert.equal(chip.text, '1/2 online');
  assert.match(chip.title, /1 of 3 streams online, 1 offline, 1 unknown/);
  // Healthy: latency chip as before (fast/slow classes).
  chip = F.healthChipState(entry([st('online', 82)]));
  assert.equal(chip.text, '82ms');
  assert.equal(chip.cls, 'fast');
  chip = F.healthChipState(entry([st('online', 900)]));
  assert.equal(chip.text, '900ms');
  assert.equal(chip.cls, 'slow');
  // Online but unmeasured (proxy): plain Online, no fake number.
  chip = F.healthChipState(entry([st('online')]));
  assert.equal(chip.text, 'Online');
  // Some offline, rest unknown: honest partial, card not muted.
  chip = F.healthChipState(entry([st('offline'), st('unknown')]));
  assert.equal(chip.text, '1 offline');
  assert.equal(chip.cardOffline, false);
  // Checked but inconclusive with nothing known before: the dash,
  // never an "Unknown" chip. Card does not mute.
  chip = F.healthChipState(entry([st('unknown')]));
  assert.equal(chip.text, '—');
  assert.equal(chip.cardOffline, false);
  // Inconclusive over a last-known ms: the last ms stays.
  chip = F.healthChipState(entry([st('unknown')], { ms: 123, health: 'online' }));
  assert.equal(chip.text, '123ms');
  // Still unchecked (probe not landed): dash only while probing.
  chip = F.healthChipState(entry([
    { health: 'unknown', ms: null, checked: false },
  ]));
  assert.equal(chip.text, '—');
  chip = F.healthChipState(null);
  assert.equal(chip.text, '—');
  // Feed seed with a token: unchecked until probed, dash.
  chip = F.healthChipState(null, [{ has_token: true }]);
  assert.equal(chip.text, '—');
  // Host-level (IPTV) entries.
  chip = F.healthChipState({ health: 'offline', ms: null, streams: [] });
  assert.equal(chip.text, 'Offline');
  assert.equal(chip.cardOffline, true);
  chip = F.healthChipState({ health: 'online', ms: 64, streams: [] });
  assert.equal(chip.text, '64ms');
  // Host-level inconclusive: dash when nothing known, last-known
  // ms when carried — never "Unknown".
  chip = F.healthChipState(
    { health: 'unknown', ms: null, streams: [], complete: true });
  assert.equal(chip.text, '—');
  assert.equal(chip.cardOffline, false);
  chip = F.healthChipState(
    { health: 'unknown', ms: 64, streams: [], complete: true });
  assert.equal(chip.text, '64ms');
  // Feed seed: tokenless streams are offline before any probe.
  chip = F.healthChipState(null, [{ has_token: false }, { has_token: false }]);
  assert.equal(chip.text, 'Offline');
  assert.equal(chip.cardOffline, true);
  chip = F.healthChipState(null, [{ has_token: false }, { has_token: true }]);
  assert.equal(chip.text, '1 offline');
  assert.equal(chip.cardOffline, false);
});

test('latEntryStale: TTL for complete, short retry for partial, force', () => {
  const { F } = loadApp();
  const now = 10000000;
  assert.equal(F.latEntryStale(null, now, false), true);
  const complete = { at: now, complete: true };
  assert.equal(F.latEntryStale(complete, now + 60000, false), false);
  assert.equal(F.latEntryStale(complete, now + 5 * 60 * 1000, false), true);
  assert.equal(F.latEntryStale(complete, now, true), true, 'periodic refresh forces');
  const partial = { at: now, complete: false };
  assert.equal(F.latEntryStale(partial, now + 10000, false), false);
  assert.equal(F.latEntryStale(partial, now + 15000, false), true,
    'unchecked streams retry after 15 s, not the full TTL');
  // Complete-but-unknown retries after 60 s (transient resolve
  // failure recovery), not the 5-minute TTL.
  const unknown = { at: now, complete: true, health: 'unknown' };
  assert.equal(F.latEntryStale(unknown, now + 30000, false), false);
  assert.equal(F.latEntryStale(unknown, now + 60000, false), true,
    'unknown verdict retries after 60 s');
  const online = { at: now, complete: true, health: 'online' };
  assert.equal(F.latEntryStale(online, now + 60000, false), false,
    'online verdict keeps the full TTL');
});

test('ingest + noteStreamHealth: cache drives card verdicts', () => {
  const { F, nav } = loadApp();
  F.ingestLatResult('krira', '', {
    id: 'cX', ms: 82, health: 'online',
    streams: [
      { index: 0, ms: 82, health: 'online', checked: true },
      { index: 1, ms: null, health: 'offline', checked: true },
    ],
  });
  assert.equal(F.cardOfflineFor('krira', '', 'cX'), false, 'mixed card not muted');
  assert.equal(F.healthEntryFor('krira', '', 'cX').complete, true);
  // Race proves stream 0 dead too: card flips offline in place.
  F.noteStreamHealth('cX', 0, 2, 'offline', null);
  assert.equal(F.cardOfflineFor('krira', '', 'cX'), true);
  assert.equal(F.healthEntryFor('krira', '', 'cX').health, 'offline');
  // And recovery flips it back, keeping the probed ms.
  F.noteStreamHealth('cX', 0, 2, 'online', null);
  const entry = F.healthEntryFor('krira', '', 'cX');
  assert.equal(entry.health, 'online');
  assert.equal(entry.streams[0].ms, 82, 'race note keeps probed connect ms');
  // Unchecked stream: entry incomplete (short retry).
  F.ingestLatResult('krira', '', {
    id: 'cY', ms: null, health: 'unknown',
    streams: [{ index: 0, ms: null, health: 'unknown', checked: false }],
  });
  assert.equal(F.healthEntryFor('krira', '', 'cY').complete, false);
  // Race note seeds tokenless siblings as feed-known offline:
  // noting stream 0 offline on a channel whose stream 1 is
  // tokenless aggregates to fully offline, not partial.
  nav.state.channels = [{
    id: 'cT', name: 'Tokenless Sibling',
    streams: [{ title: 'HD', has_token: true }, { title: 'SD', has_token: false }],
  }];
  F.noteStreamHealth('cT', 0, 2, 'offline', null);
  assert.equal(F.healthEntryFor('krira', '', 'cT').health, 'offline');
  assert.equal(F.cardOfflineFor('krira', '', 'cT'), true);
  // IPTV host result: complete, offline mutes.
  F.ingestLatResult('iptv', 'pl1', { id: 'ch-9', ms: null, health: 'offline', streams: [] });
  assert.equal(F.healthEntryFor('iptv', 'pl1', 'ch-9').complete, true);
  assert.equal(F.cardOfflineFor('iptv', 'pl1', 'ch-9'), true);
  assert.equal(F.cardOfflineFor('iptv', 'other-pl', 'ch-9'), false,
    'health is per-playlist');
});

test('streamed partial ingest: merges, never downgrades, late partial ignored', () => {
  const { F } = loadApp();
  // First stream lands while the second is still probing: chip can
  // already show the ms; entry stays incomplete (short retry).
  F.ingestLatResult('krira', '', {
    id: 'cP', ms: 90, health: 'online', partial: true,
    streams: [
      { index: 0, ms: 90, health: 'online', checked: true },
      { index: 1, ms: null, health: 'unknown', checked: false },
    ],
  });
  let entry = F.healthEntryFor('krira', '', 'cP');
  assert.equal(entry.ms, 90);
  assert.equal(entry.health, 'online');
  assert.equal(entry.complete, false);
  assert.equal(F.healthChipState(entry).text, '90ms');
  // A partial snapshot must not downgrade the checked stream back
  // to unchecked (out-of-order snapshots / race verdicts survive).
  F.ingestLatResult('krira', '', {
    id: 'cP', ms: null, health: 'unknown', partial: true,
    streams: [
      { index: 0, ms: null, health: 'unknown', checked: false },
      { index: 1, ms: null, health: 'offline', checked: true },
    ],
  });
  entry = F.healthEntryFor('krira', '', 'cP');
  assert.equal(entry.streams[0].health, 'online', 'checked verdict kept');
  assert.equal(entry.ms, 90);
  // Final result completes it; a late partial after the final is
  // ignored instead of overwriting the fresh verdict.
  F.ingestLatResult('krira', '', {
    id: 'cP', ms: 90, health: 'online', partial: false,
    streams: [
      { index: 0, ms: 90, health: 'online', checked: true },
      { index: 1, ms: null, health: 'offline', checked: true },
    ],
  });
  assert.equal(F.healthEntryFor('krira', '', 'cP').complete, true);
  F.ingestLatResult('krira', '', {
    id: 'cP', ms: null, health: 'unknown', partial: true,
    streams: [{ index: 0, ms: null, health: 'unknown', checked: false }],
  });
  entry = F.healthEntryFor('krira', '', 'cP');
  assert.equal(entry.complete, true, 'late partial ignored');
  assert.equal(entry.ms, 90);
  // Partial with one offline + one pending is NOT card-offline:
  // the pending stream may still play (no false offline).
  F.ingestLatResult('krira', '', {
    id: 'cQ', ms: null, health: 'unknown', partial: true,
    streams: [
      { index: 0, ms: null, health: 'offline', checked: true },
      { index: 1, ms: null, health: 'unknown', checked: false },
    ],
  });
  assert.equal(F.cardOfflineFor('krira', '', 'cQ'), false);
  assert.equal(F.healthChipState(F.healthEntryFor('krira', '', 'cQ')).text, '1 offline');
});

test('latencyProbeOrder: visible first, prefetch behind, deduped + capped', () => {
  const { F } = loadApp();
  eq(F.latencyProbeOrder(['a', 'b'], ['b', 'c', 'd'], 160), ['a', 'b', 'c', 'd']);
  eq(F.latencyProbeOrder(['a', 'b', 'c'], ['d', 'e'], 3), ['a', 'b', 'c'],
    'cap keeps visible, drops prefetch first');
  eq(F.latencyProbeOrder([], ['x', 'x', 'y'], 160), ['x', 'y']);
  eq(F.latencyProbeOrder([], [], 160), []);
});

test('sortOptionsByLatency + pickPlayableIndex: offline deprioritised, not removed', () => {
  const { F } = loadApp();
  const opts = [
    { label: 'tokenless', available: false, health: 'offline', latencyMs: null },
    { label: 'offline', available: true, health: 'offline', latencyMs: 50 },
    { label: 'unmeasured', available: true, health: 'unknown', latencyMs: null },
    { label: 'slow', available: true, health: 'online', latencyMs: 800 },
    { label: 'fast', available: true, health: 'online', latencyMs: 90 },
  ];
  F.sortOptionsByLatency(opts);
  eq(opts.map((o) => o.label), ['fast', 'slow', 'unmeasured', 'offline', 'tokenless']);
  assert.equal(F.pickPlayableIndex(opts), 0);
  // All offline but available: still pick one to try.
  const allOffline = [
    { label: 'a', available: true, health: 'offline', latencyMs: null },
    { label: 'b', available: true, health: 'offline', latencyMs: null },
  ];
  assert.equal(F.pickPlayableIndex(allOffline), 0);
  // All tokenless: least-bad first listed; empty: -1.
  assert.equal(F.pickPlayableIndex([{ available: false, health: 'offline' }]), 0);
  assert.equal(F.pickPlayableIndex([]), -1);
});

test('channelOptions / buildEventOptions carry health into the picker', () => {
  const { F } = loadApp();
  F.ingestLatResult('krira', '', {
    id: 'c1', ms: 82, health: 'online',
    streams: [
      { index: 0, ms: 82, health: 'online', checked: true },
      { index: 1, ms: null, health: 'offline', checked: true },
    ],
  });
  const ch = {
    id: 'c1', name: 'Chan', category: 'Sports',
    streams: [{ title: 'HD', has_token: true }, { title: 'SD', has_token: true }],
  };
  const opts = F.channelOptions(ch);
  assert.equal(opts[0].health, 'online');
  assert.equal(opts[0].latencyMs, 82);
  assert.equal(opts[1].health, 'offline');
  assert.equal(opts[1].available, true, 'offline stays selectable');
  // Tokenless channel stream: feed-known offline, unavailable.
  const dead = F.channelOptions({
    id: 'c9', name: 'Dead', streams: [{ title: 'HD', has_token: false }],
  });
  assert.equal(dead[0].health, 'offline');
  assert.equal(dead[0].available, false);
  // Match options: tokenless offline, token-bearing unknown.
  const evOpts = F.buildEventOptions({
    id: 'm1',
    streams: [
      { id: 's1', title: 'A', has_token: true },
      { id: 's2', title: 'B', has_token: false },
    ],
  });
  assert.equal(evOpts[0].health, 'unknown');
  assert.equal(evOpts[1].health, 'offline');
});

test('raceStreams: success online, 403 offline, inconclusive keeps verdict', async () => {
  const { F } = loadApp();
  const mk = (label, resolve, health) => ({
    label, available: true, health: health || 'unknown',
    latencyMs: null, fastest: false, failReason: null, _resolved: null, resolve,
  });
  // Success proves online and notes the channel cache.
  const good = mk('good', async () => ({ proxy_url: 'http://fixture.invalid/ok.m3u8' }));
  good._healthKey = { channelId: 'cR', index: 0, total: 2 };
  const race = await F.raceStreams([good]);
  assert.equal(race.winner, good);
  assert.equal(good.health, 'online');
  assert.equal(F.healthEntryFor('krira', '', 'cR').streams[0].health, 'online');
  // 403 manifest: offline + unavailable (existing race rule).
  const blocked = mk('blocked', async () => ({ proxy_url: 'http://fixture.invalid/blocked.m3u8' }));
  F.raceStreams([blocked]); // winner never settles; attempts still run
  await sleep(50);
  assert.equal(blocked.health, 'offline');
  assert.equal(blocked.available, false);
  // Inconclusive failure keeps the prior verdict both ways.
  const flakyOnline = mk('flaky', async () => { throw new Error('timed out'); }, 'online');
  const flakyOffline = mk('flaky2', async () => { throw new Error('timed out'); }, 'offline');
  F.raceStreams([flakyOnline, flakyOffline]);
  await sleep(50);
  assert.equal(flakyOnline.health, 'online');
  assert.equal(flakyOffline.health, 'offline');
  assert.equal(flakyOffline.available, true, 'inconclusive keeps it selectable');
});

test('raceStreams: quality-scored winner in grace window; 451 offline', async () => {
  const { F } = loadApp();
  const mk = (label, ms, url) => ({
    label, sub: '', available: true, health: 'unknown',
    latencyMs: null, fastest: false, failReason: null, _resolved: null,
    resolve: () => new Promise((r) => setTimeout(
      () => r({ proxy_url: url || 'http://fixture.invalid/ok.m3u8' }), ms)),
  });
  // SD lands first (~300 ms); FHD (~320 ms) is inside the grace
  // window and wins on quality-adjusted score (320*0.88 < 300).
  // Scaled up from 150/155/160: the ~9 ms score margin there was
  // inside VM timer jitter and flaked under load.
  const sd = mk('Server SD 480p', 300);
  const hd = mk('Server HD 720p', 310);
  const fhd = mk('Server FHD 1080p', 320);
  const race = await F.raceStreams([sd, hd, fhd]);
  assert.equal(race.winner, fhd, 'near-as-fast higher quality wins');
  assert.equal(sd.health, 'online');
  await race.done;
  // Raw latency stays truthful; fastest badge is raw-fastest.
  assert.ok(sd.latencyMs <= hd.latencyMs);
  assert.equal(sd.fastest, true);
  // Score: preference for quality at near-equal latency.
  assert.ok(F.optionScore({ label: '1080p', latencyMs: 300 })
    < F.optionScore({ label: '480p', latencyMs: 300 }));
  assert.equal(F.optionQualityHeight({ label: 'FHD' }), 1080);
  // 451 upstream-unavailable: hard offline, no winner, honest.
  const gone = mk('gone', 1, 'http://fixture.invalid/gone451.m3u8');
  gone._healthKey = { channelId: 'c451', index: 0, total: 1 };
  const race2 = await F.raceStreams([gone]);
  assert.equal(race2.winner, null);
  assert.equal(gone.health, 'offline');
  assert.equal(gone.available, false);
  assert.equal(gone.failReason, 'unavailable (451)');
  assert.equal(F.healthEntryFor('krira', '', 'c451').streams[0].health, 'offline');
});

test('mock fixture: mixed / offline / healthy channels + IPTV host offline', async () => {
  const { sandbox, F } = loadApp();
  const chans = await vm.runInContext(
    "invoke('channel_latency', { channelIds: ['c1', 'c2', 'c3'] })", sandbox);
  eq(chans.map((c) => [c.id, c.health]), [['c1', 'online'], ['c2', 'offline'], ['c3', 'online']]);
  assert.equal(F.healthChipState({ streams: chans[0].streams }).text, '1/2 online');
  assert.equal(F.healthChipState({ streams: chans[1].streams }).text, 'Offline');
  const iptv = await vm.runInContext(
    "invoke('iptv_ping', { playlistId: 'mock-pl', itemIds: ['ch-0', 'ch-1', 'ch-2'] })", sandbox);
  eq(iptv.map((c) => [c.id, c.health]),
    [['ch-0', 'online'], ['ch-1', 'offline'], ['ch-2', 'online']]);
});

test('global search items carry health keys / offline flag', async () => {
  const { F, nav } = loadApp();
  await sleep(10);
  nav.state.channels = [{
    id: 'c2', name: 'Sky Sports Football', category: 'Football',
    streams: [{ title: 'HD', has_token: true }],
  }];
  nav.state.events.ended = [{
    id: 'm5', status: 'ended', start_timestamp: Math.floor(Date.now() / 1000) - 3600,
    tournament: { name: 'Premier League' }, sport: { name: 'Football' },
    team1: { name: 'Man City' }, team2: { name: 'Chelsea' },
    streams: [{ id: 's1', title: 'SKY', has_token: false }],
  }];
  const groups = F.gsLocalGroups('sky');
  const chanGroup = groups.find((g) => g.title === 'Channels');
  assert.ok(chanGroup, 'channels group');
  eq(chanGroup.items[0].healthKey.kind, 'krira');
  assert.equal(chanGroup.items[0].healthKey.id, 'c2');
  const matchGroups = F.gsLocalGroups('man city');
  const matchGroup = matchGroups.find((g) => g.title === 'Matches');
  assert.ok(matchGroup, 'matches group');
  assert.equal(matchGroup.items[0].offline, true, 'all-tokenless match flagged offline');
});

// --- player.js harness --------------------------------------------------------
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
  const video = makeEl('video');
  video.currentTime = 100; video.duration = NaN; video.readyState = 4;
  video.paused = true; video.ended = false; video.playbackRate = 1;
  video.muted = false; video.volume = 0.5; video.videoWidth = 0; video.videoHeight = 0;
  const els = {};
  const shell = makeEl();
  const root = makeEl(); root.hidden = true;
  root.querySelector = () => shell;
  const store = new Map();
  const unrefTimeout = (fn, ms, ...a) => { const t = setTimeout(fn, ms, ...a); t.unref(); return t; };
  const unrefInterval = (fn, ms, ...a) => { const t = setInterval(fn, ms, ...a); t.unref(); return t; };
  const sandbox = {
    console, setTimeout: unrefTimeout, clearTimeout, setInterval: unrefInterval, clearInterval,
    addEventListener() {}, removeEventListener() {},
    performance: { now: () => Date.now() },
    requestAnimationFrame: (fn) => unrefTimeout(fn, 0),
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
      addEventListener() {},
      removeEventListener() {},
      querySelector() { return makeEl(); }, exitFullscreen: undefined,
    },
  };
  sandbox.window = sandbox;
  sandbox.globalThis = sandbox;
  vm.createContext(sandbox);
  vm.runInContext(
    fs.readFileSync(path.join(__dirname, '..', 'src', 'player.js'), 'utf8'),
    sandbox, { filename: 'player.js' });
  const P = sandbox.VertexPlayer;
  assert.ok(P, 'player.js must expose window.VertexPlayer');
  P._toast = () => {};
  return { P, els, sandbox };
}

test('player picker: offline labelled + muted, selectable; tokenless refused', () => {
  const { P, els } = loadPlayer();
  P.ctx = {
    title: 'Match', sub: 'League', isLive: true, streamIndex: 0,
    streams: [
      { label: 'HD', available: true, health: 'online', latencyMs: 82, fastest: true },
      { label: 'SD', available: true, health: 'offline', latencyMs: null },
      { label: 'Backup', available: false, health: 'offline', latencyMs: null },
    ],
  };
  P.menuOpen = true;
  P._openPop('server', makeEl('button'));
  const html = els.pSheetPop.innerHTML;
  assert.match(html, /HD/);
  assert.match(html, /Fastest/, 'fastest badge on the healthy server');
  assert.match(html, /is-offline/, 'offline rows muted');
  assert.match(html, />Offline</, 'Offline badge label');
  assert.match(html, /Offline — no stream URL in the feed/, 'tokenless reason');
  assert.match(html, /title="Offline — select to try anyway"/,
    'probe-offline row stays selectable with a hint');
  // The Offline badge must not reuse the accent Fastest styling
  // unmodified: is-offline class is what greys it in styles.css.
  const offlineRows = html.split('is-offline').length - 1;
  assert.equal(offlineRows, 2, 'both offline servers muted');
});

test('player failover + resort: offline deprioritised, never removed', () => {
  const { P } = loadPlayer();
  P.ctx = {
    title: 'Match', sub: '', isLive: true, streamIndex: 0,
    streams: [
      { label: 'A', available: true, health: 'online', latencyMs: 900 },
      { label: 'B', available: true, health: 'offline', latencyMs: 50 },
      { label: 'C', available: true, health: 'unknown', latencyMs: null },
      { label: 'D', available: false, health: 'offline', latencyMs: null },
    ],
  };
  P._failoverTried = new Set([0]);
  // From A: C (unknown) before B (offline); D never.
  assert.equal(P.ctx.streams[P._nextAvailableStream(0)].label, 'C');
  P._failoverTried = new Set([0, 2]);
  assert.equal(P.ctx.streams[P._nextAvailableStream(0)].label, 'B',
    'offline tried when nothing else is left');
  P._failoverTried = new Set([0, 1, 2]);
  assert.equal(P._nextAvailableStream(0), -1, 'tokenless never failover target');
  // Resort keeps the playing stream selected, offline above tokenless.
  P.ctx.streamIndex = 2;
  P._renderMenu = () => {};
  P.resortStreams();
  eq(P.ctx.streams.map((s) => s.label), ['A', 'C', 'B', 'D']);
  assert.equal(P.ctx.streams[P.ctx.streamIndex].label, 'C');
});

test('last-known latency: failed probe never overwrites known state, persists', async () => {
  const { F, sandbox } = loadApp();
  F.ingestLatResult('krira', '', {
    id: 'cL', ms: 82, health: 'online',
    streams: [{ index: 0, ms: 82, health: 'online', checked: true }],
  });
  assert.equal(F.healthChipState(F.healthEntryFor('krira', '', 'cL')).text, '82ms');
  // A later inconclusive probe keeps the last-known verdict + ms.
  F.ingestLatResult('krira', '', {
    id: 'cL', ms: null, health: 'unknown',
    streams: [{ index: 0, ms: null, health: 'unknown', checked: true }],
  });
  let entry = F.healthEntryFor('krira', '', 'cL');
  assert.equal(entry.health, 'online');
  assert.equal(entry.ms, 82);
  assert.equal(F.healthChipState(entry).text, '82ms');
  // Offline over a last-known online stream also keeps it.
  F.ingestLatResult('krira', '', {
    id: 'cL', ms: null, health: 'offline',
    streams: [{ index: 0, ms: null, health: 'offline', checked: true }],
  });
  entry = F.healthEntryFor('krira', '', 'cL');
  assert.equal(entry.health, 'online');
  assert.equal(F.cardOfflineFor('krira', '', 'cL'), false);
  // Host-level (IPTV) failure over a known state keeps it too.
  F.ingestLatResult('iptv', 'pl1', { id: 'ch-L', ms: 64, health: 'online', streams: [] });
  F.ingestLatResult('iptv', 'pl1', { id: 'ch-L', ms: null, health: 'unknown', streams: [] });
  entry = F.healthEntryFor('iptv', 'pl1', 'ch-L');
  assert.equal(entry.health, 'online');
  assert.equal(entry.ms, 64);
  // Known verdicts persist to localStorage for a cold start.
  await sleep(500);
  const raw = sandbox.localStorage.getItem('vertex.latencyLastKnown.v1');
  assert.ok(raw, 'last-known latency persisted');
  const stored = JSON.parse(raw);
  assert.equal(stored['krira::cL'].health, 'online');
  assert.equal(stored['krira::cL'].ms, 82);
  assert.equal(stored['iptv:pl1:ch-L'].ms, 64);
});
