// VertexTV — Durbar Sportz source switch (Design D3, user pick
// 2026-12-10) tests.
// Run: node --test tests/source-switch.test.js   (no deps)
//
// Static assertions over the D3 markup / CSS / wiring (sidebar
// bottom above Settings, swap SVG + active name + chevron, menu
// above with a dot on the active source, collapsed icon-only),
// the vertex.source persistence, source passed in every feed
// invoke (captured at build time for resolve closures), the
// Highlights/Scores-hidden-in-Durbar logic, cache clearing on
// switch, and the mock Durbar Sportz fixture evaluated for real.
'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const root = path.join(__dirname, '..');
const html = fs.readFileSync(path.join(root, 'src/index.html'), 'utf8');
const css = fs.readFileSync(path.join(root, 'src/styles.css'), 'utf8');
const app = fs.readFileSync(path.join(root, 'src/app.js'), 'utf8');

test('D3 markup: switch above Settings in the sidebar foot', () => {
  const foot = html.indexOf('class="side-foot"');
  const sw = html.indexOf('id="sourceSwitch"');
  const settings = html.indexOf('data-tab="settings"');
  assert.ok(foot >= 0 && sw > foot, 'source switch inside .side-foot');
  assert.ok(sw < settings, 'source switch above Settings');
  const block = html.slice(sw, settings);
  // Swap-arrows inline SVG (no emoji / text glyph), active name,
  // chevron.
  assert.match(block, /<svg[^>]*>[\s\S]*M4 7h13[\s\S]*M20 17H7/);
  assert.match(block, /id="sourceName">VertexTV</);
  assert.match(block, /class="source-chev"/);
  assert.ok(!/[⇄▾]/.test(block), 'no emoji/glyph icons');
  // Button + menu semantics.
  assert.match(block, /id="btnSource"[^>]*aria-haspopup="menu"[^>]*aria-expanded="false"/);
  assert.match(block, /id="sourceMenu"[^>]*role="menu"/);
  assert.match(block, /data-source="vertex"[^>]*role="menuitemradio"[^>]*aria-checked="true"/);
  assert.match(block, /data-source="durbar"[^>]*role="menuitemradio"[^>]*aria-checked="false"/);
  assert.match(block, /<span>VertexTV<\/span>/);
  assert.match(block, /<span>Durbar Sportz<\/span>/);
  assert.equal((block.match(/class="source-dot"/g) || []).length, 2, 'dot per source');
});

test('D3 CSS: menu above (fixed, unclippable), dot marks active, collapsed icon-only', () => {
  assert.match(css, /\.source-menu \{[^}]*position: fixed/);
  assert.match(css, /\.source-menu-item\.active \.source-dot \{[^}]*background: var\(--brand\)/);
  assert.match(css, /body\.sidebar-collapsed \.source-btn \.nav-lbl,\s*\nbody\.sidebar-collapsed \.source-chev \{ display: none; \}/);
  assert.match(css, /body\.sidebar-collapsed \.source-btn \{ justify-content: center/);
});

test('state.source persisted as vertex.source, default vertex', () => {
  assert.match(app, /source: localStorage\.getItem\('vertex\.source'\) === 'durbar' \? 'durbar' : 'vertex'/);
  assert.match(app, /localStorage\.setItem\('vertex\.source', next\)/);
  assert.match(app, /const SOURCE_NAMES = \{ vertex: 'VertexTV', durbar: 'Durbar Sportz' \}/);
});

test('menu behaviour: toggle, Esc/outside close, keyboard, anchored above', () => {
  const start = app.indexOf('function syncSourceUi()');
  const end = app.indexOf('/* --- page search boxes');
  assert.ok(start >= 0 && end > start);
  const block = app.slice(start, end);
  assert.match(block, /els\.btnSource\.addEventListener\('click'/);
  assert.match(block, /document\.addEventListener\('pointerdown'/);
  assert.match(block, /e\.key === 'Escape' && isSourceMenuOpen\(\)/);
  assert.match(block, /e\.key === 'ArrowDown' \|\| e\.key === 'ArrowUp'/);
  assert.match(block, /aria-expanded', 'true'/);
  // Menu bottom sits above the button top.
  assert.match(block, /style\.bottom = Math\.max\(8, window\.innerHeight - r\.top \+ 8\)/);
});

test('switch clears source caches, resets filters, reloads, toasts', () => {
  const start = app.indexOf('function clearSourceCaches()');
  const end = app.indexOf('function switchSource(next)');
  const clear = app.slice(start, end);
  for (const frag of [
    'state.events = { live: [], upcoming: [], ended: [] }',
    'state.channels = []',
    'state.highlights = []',
    'state.heroScores = {}',
    'state.loaded.home = false',
    'state.loaded.channels = false',
    'state.loaded.highlights = false',
    'delete prefetchCache[k]',
    "k.startsWith('krira:')",
    "state.sportFilter = 'all'",
    "state.channelCategory = 'all'",
    'gsLazyDone = false',
  ]) assert.ok(clear.includes(frag), 'clearSourceCaches: ' + frag);
  const sw = app.slice(end, app.indexOf("if (els.btnSource && els.sourceMenu)"));
  assert.match(sw, /toast\(`Source: \$\{sourceName\(\)\}`\)/);
  assert.match(sw, /loadEvents\(true\)/);
  assert.match(sw, /state\.tab === 'channels'\) loadChannels\(true\)/);
});

test('Highlights hidden in Durbar, Scores always VertexTV (Android parity)', () => {
  assert.match(app, /if \(b\.dataset\.tab === 'highlights'\) \{\s*\n\s*b\.classList\.toggle\('hidden', durbar\)/);
  assert.match(app, /next === 'durbar' && state\.tab === 'highlights'\) \{\s*\n\s*goTab\('home'\)/);
  assert.match(app, /async function loadHighlights\(force\) \{\s*\n\s*if \(state\.source === 'durbar'\) return;/);
  assert.doesNotMatch(app, /async function loadScores\(force\) \{\s*\n\s*if \(state\.source === 'durbar'\) return;/);
  // Search excludes highlights in Durbar, matches/channels are the
  // current source's state.
  assert.match(app, /state\.source === 'durbar' \? \[\] : state\.highlights/);
  assert.match(app, /state\.source !== 'durbar' && !state\.loaded\.highlights/);
});

test('source passed in every feed invoke', () => {
  for (const frag of [
    "invoke('get_live_events', { force: !!force, source: src })",
    "invoke('get_channels', { source: src })",
    "invoke('resolve_stream', { eventId: ev.id, streamId: s.id, source: src })",
    "invoke('resolve_channel', { channelId: chId, streamIndex: i, source: src })",
    "invoke('channel_latency', { channelIds: chunk, source: feedSource })",
    "invoke('refresh_feeds', { source: state.source })",
  ]) assert.ok(app.includes(frag), frag);
});

test('resolve closures capture source at build time', () => {
  for (const fn of ['function buildEventOptions(ev, srcOverride)', 'function channelOptions(ch, feedSource)']) {
    const start = app.indexOf(fn);
    assert.ok(start >= 0, fn);
    const body = app.slice(start, start + 1400);
    const capture = Math.max(body.indexOf('const src = state.source;'),
      body.indexOf('const src = feedSource || state.source;'),
      body.indexOf('const src = srcOverride || state.source;'));
    const resolve = body.indexOf('resolve:');
    assert.ok(capture >= 0 && resolve > capture, fn + ' captures src before resolve');
  }
  // Custom-playlist fallback resolves against the entry's source.
  assert.match(app, /const src = entry\.feedSource \|\| 'vertex';/);
  assert.match(app, /feedSource: state\.source,/);
});

test('error/status text names the source', () => {
  assert.match(app, /Could not load \$\{sourceName\(src\)\} matches — check your connection and retry\./);
  assert.match(app, /Could not load \$\{sourceName\(src\)\} channels — check your connection and retry\./);
  assert.match(app, /Loading \$\{sourceName\(src\)\} matches…/);
});

test('logo fallback covers team and channel logos', () => {
  // teamLogo + channel card + custom row all swap to a letter span.
  assert.ok((app.match(/onerror="this\.outerHTML='<span class=&quot;[^"]*logo-fallback/g) || []).length >= 4);
});

// Evaluate the real mock fixture (mockInvoke + health map) with
// only its two outside dependencies stubbed.
function loadMock(search) {
  const start = app.indexOf('let mockProxySettings');
  const end = app.indexOf('async function invoke(cmd, args)');
  assert.ok(start >= 0 && end > start, 'mock block present');
  const sandbox = {
    URLSearchParams,
    location: { search: search || '' },
    aggregateHealth: (streams) => {
      const online = streams.filter((s) => s.health === 'online');
      return {
        health: online.length ? 'online' : 'offline',
        ms: online.length ? Math.min(...online.map((s) => s.ms)) : null,
      };
    },
  };
  vm.createContext(sandbox);
  vm.runInContext(app.slice(start, end), sandbox);
  return sandbox.mockInvoke;
}

test('mock Durbar fixture: UCL/La Liga matches, Bangla/Sports channels, servers', async () => {
  const mockInvoke = loadMock('');
  const events = await mockInvoke('get_live_events', { force: false, source: 'durbar' });
  const tourns = [...events.live, ...events.upcoming].map((e) => e.tournament.name);
  assert.ok(tourns.includes('UEFA Champions League'));
  assert.ok(tourns.includes('La Liga'));
  assert.ok(events.live.every((e) => String(e.id).startsWith('durbar:')));
  const servers = events.live.flatMap((e) => e.streams.map((s) => s.title));
  assert.ok(servers.some((t) => t.includes('TNT SPORTS')));
  assert.ok(servers.some((t) => t.includes('T SPORTS')));

  const channels = await mockInvoke('get_channels', { source: 'durbar' });
  assert.deepEqual([...channels.data.categories], ['Bangla', 'Sports', 'News']);
  const list = channels.data.playlists[0].channels;
  assert.ok(list.some((c) => c.category === 'Bangla'));
  assert.ok(list.some((c) => c.category === 'Sports'));
  assert.ok(list.every((c) => String(c.id).startsWith('durbar:')));

  // Vertex fixture is untouched by the source arg's absence.
  const vertex = await mockInvoke('get_live_events', { force: false, source: 'vertex' });
  assert.ok(vertex.live.some((e) => e.id === 'm1'));
  const vertexCh = await mockInvoke('get_channels', { source: 'vertex' });
  assert.ok(vertexCh.data.playlists[0].channels.some((c) => c.id === 'c1'));
});

test('mock Durbar latency + resolve behave like vertex', async () => {
  const mockInvoke = loadMock('?mockStream=mock://stream');
  const lat = await mockInvoke('channel_latency', {
    channelIds: ['durbar:c1', 'durbar:c3'], source: 'durbar',
  });
  assert.equal(lat[0].health, 'online');
  assert.equal(lat[0].ms, 96);
  assert.equal(lat[1].health, 'offline');
  const ok = await mockInvoke('resolve_stream', {
    eventId: 'durbar:m1', streamId: 'st-durbar:m1-0', source: 'durbar',
  });
  assert.equal(ok.proxy_url, 'mock://stream');
  await assert.rejects(
    mockInvoke('resolve_channel', { channelId: 'durbar:c1', streamIndex: 1, source: 'durbar' }),
    /403/);
  const refreshed = await mockInvoke('refresh_feeds', { source: 'durbar' });
  assert.equal(refreshed.status, 'ok');
});


test('QA P1: .side-foot selector has no stray quote, pins to bottom', () => {
  assert.match(css, /^\.side-foot \{ margin-top: auto;/m);
  assert.ok(!css.includes('".side-foot'), 'no stray quote before .side-foot');
});

test('QA P1: zap captures list source; custom live check is source-scoped', () => {
  const zap = app.slice(app.indexOf('function channelZapContext'),
    app.indexOf('function iptvZapContext'));
  assert.match(zap, /const src = state\.source;/);
  assert.match(zap, /source: src,/);
  assert.match(zap, /channelPlayDescriptor\(ch, src\)/);
  assert.match(app, /channelPlayDescriptor\(ch, zapCtx && zapCtx\.source\)/);
  assert.match(app, /function channelOptions\(ch, feedSource\) \{\s*\n\s*const src = feedSource \|\| state\.source;/);
  const live = app.slice(app.indexOf('function liveKriraChannel'),
    app.indexOf('function customSourceMissing'));
  assert.match(live, /\(entry\.feedSource \|\| 'vertex'\) !== state\.source\) return null;/);
});

test('QA P1: in-flight guards (row scores, highlights, scores, search, resort)', () => {
  const row = app.slice(app.indexOf('async function ensureRowScores'),
    app.indexOf('function fmtKickoffTime'));
  assert.match(row, /rowScoresInFlight\.src === src/);
  assert.ok((row.match(/src !== state\.source/g) || []).length >= 1);
  // Highlights keeps the source guard; Scores is source-independent
  // (always VertexTV feed, Android parity) so it has none.
  const hl = app.slice(app.indexOf('async function loadHighlights'),
    app.indexOf('// --- scores'));
  assert.match(hl, /const src = state\.source;/);
  assert.ok((hl.match(/src !== state\.source\) return; \/\/ switched mid-load/g) || []).length >= 2);
  const sc = app.slice(app.indexOf('async function loadScores'),
    app.indexOf('// --- IPTV (v0.3.3)'));
  assert.doesNotMatch(sc, /src !== state\.source/);
  const clear = app.slice(app.indexOf('function clearSourceCaches()'),
    app.indexOf('function switchSource(next)'));
  assert.match(clear, /gsSeq\+\+;/);
  assert.match(clear, /els\.globalSearchInput\) els\.globalSearchInput\.value = '';/);
  const gs = app.slice(app.indexOf('async function gsRun'),
    app.indexOf('function wireGlobalSearch'));
  assert.match(gs, /seq !== gsSeq \|\| src !== state\.source/);
  // Late race re-sorts only the player still showing that stream.
  assert.match(app, /playerKeyNow\(\) === playCtx\.key/);
  assert.match(app, /playerKeyNow\(\) === key/);
  assert.ok(!/race\.done\.then\(\(\) => \{ if \(window\.VertexPlayer\) window\.VertexPlayer\.resortStreams\(\); \}\);/.test(app),
    'no unguarded resortStreams');
});

test('QA P1: reminders + live notify dedupe by normalized team pair', () => {
  assert.match(app, /function matchPairKey\(ev\) \{/);
  assert.match(app, /eventTeamNames\(ev\)\.map\(normName\)\.filter\(Boolean\)\.sort\(\)/);
  assert.match(app, /findReminder\(ev\.id\) \|\| findReminderByPair\(matchPairKey\(ev\), (kickoff|eventKickoffMs\(ev\))\)/);
  assert.match(app, /'pair:' \+ pair/);
  assert.match(app, /firedPairs\.has\(pair\)/);
  assert.match(app, /pair: matchPairKey\(ev\),/);
});

test('QA P1: switch resets scroll, status filter, nav history, filters', () => {
  const clear = app.slice(app.indexOf('function clearSourceCaches()'),
    app.indexOf('function switchSource(next)'));
  for (const frag of [
    "state.statusFilter = 'live'",
    "x.dataset.status === 'live'",
    'state.hlShown = 400',
    'els.mainScroll.scrollTop = 0',
    'delete tabScroll[k]',
    'navStack.length = 0',
    'navStack.push(viewEntry(landing))',
    'navSeq++',
    'syncNavButtons()',
  ]) assert.ok(clear.includes(frag), 'clearSourceCaches: ' + frag);
  // Scores is source-independent (ESPN): filter/date survive a switch.
  assert.ok(!clear.includes('state.scoreFilter ='), 'scores filter survives switch');
  assert.ok(!clear.includes('state.scoreDateOffset ='), 'scores date survives switch');
});

test('QA P1: Durbar latency first pass caps smaller; menu focus returns', () => {
  assert.match(app, /feedSource === 'durbar' && durbarLatFirstPass \? 48 : 160/);
  assert.match(app, /if \(state\.source === 'durbar'\) durbarLatFirstPass = true;/);
  const sw = app.slice(app.indexOf('function switchSource(next)'),
    app.indexOf('if (els.btnSource && els.sourceMenu)'));
  assert.match(sw, /closeSourceMenu\(true\); \/\/ focus returns/);
  assert.match(app, /if \(isSourceMenuOpen\(\)\) closeSourceMenu\(true\);/);
});
