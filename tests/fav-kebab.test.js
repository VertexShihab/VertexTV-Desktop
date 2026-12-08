// VertexTV — favourite design C tests (user pick 2026-12-09):
// no "+ Team" chips on match cards; favourite-team actions live
// in the card kebab menu with per-team state labels, plus
// reminder (upcoming) and multi-view entries.
// Run: node --test tests/fav-kebab.test.js   (no deps)
'use strict';

const { test } = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const vm = require('node:vm');

const root = path.join(__dirname, '..');
const css = fs.readFileSync(path.join(root, 'src/styles.css'), 'utf8');
const app = fs.readFileSync(path.join(root, 'src/app.js'), 'utf8');

// Evaluate the real eventKebabItems with stubbed dependencies.
const start = app.indexOf('function eventKebabItems');
const end = app.indexOf('function eventCard');
assert.ok(start >= 0 && end > start, 'eventKebabItems present');

let followed = ['Real Madrid'];
let reminded = false;
const calls = [];
const sandbox = {
  state: { statusFilter: 'live' },
  eventTeamNames: (ev) => [ev.team1.name, ev.team2.name].filter(Boolean),
  normName: (n) => String(n || '').trim().toLowerCase(),
  isFollowedTeam: (n) => followed.includes(n),
  starSvg: (on) => (on ? 'star-filled' : 'star-outline'),
  BELL_SVG: 'bell',
  MV_SVG: 'mv',
  eventKickoffMs: (ev) => ev.kickoffMs,
  reminderOn: () => reminded,
  toggleFollowTeam: (t) => calls.push('follow:' + t),
  toggleReminder: (ev) => calls.push('remind:' + ev.id),
  addToMultiView: (item) => calls.push('mv:' + item),
  eventMultiViewItem: (ev) => 'item-' + ev.id,
  Date,
};
vm.createContext(sandbox);
vm.runInContext(app.slice(start, end), sandbox);
const { eventKebabItems } = sandbox;

const live = {
  id: 1, status: 'live', kickoffMs: Date.now() - 60000,
  team1: { name: 'Real Madrid' }, team2: { name: 'Barcelona' },
};
const upcoming = {
  id: 2, status: 'upcoming', kickoffMs: Date.now() + 3600000,
  team1: { name: 'Atletico Madrid' }, team2: { name: 'Sevilla' },
};

test('live card: per-team favourite labels reflect state, then multi-view', () => {
  const items = eventKebabItems(live);
  assert.deepEqual(Array.from(items, (i) => i.label), [
    'Remove Real Madrid from favourites',
    'Add Barcelona to favourites',
    'Add to multi-view',
  ]);
  assert.equal(items[0].icon, 'star-filled');
  assert.equal(items[1].icon, 'star-outline');
  items[1].onSelect();
  items[2].onSelect();
  assert.deepEqual(calls.splice(0), ['follow:Barcelona', 'mv:item-1']);
});

test('upcoming card: reminder entry between favourites and multi-view', () => {
  sandbox.state.statusFilter = 'upcoming';
  let items = eventKebabItems(upcoming);
  assert.deepEqual(Array.from(items, (i) => i.label), [
    'Add Atletico Madrid to favourites',
    'Add Sevilla to favourites',
    'Remind me',
    'Add to multi-view',
  ]);
  reminded = true;
  items = eventKebabItems(upcoming);
  assert.equal(items[2].label, 'Reminder on — turn off');
  items[2].onSelect();
  assert.deepEqual(calls.splice(0), ['remind:2']);
  reminded = false;
  sandbox.state.statusFilter = 'live';
});

test('no "+ Team" chips anywhere; kebab on hero + section cards', () => {
  assert.ok(!app.includes('followChip'), 'followChip removed');
  assert.ok(!css.includes('.hero-card .follow-chip'), 'hero chip CSS removed');
  const hero = app.slice(app.indexOf('function heroCard'), app.indexOf('function renderEvents'));
  const row = app.slice(app.indexOf('function eventCard'), app.indexOf('function heroCard'));
  for (const [name, body] of [['hero', hero], ['event row', row]]) {
    assert.ok(body.includes('card-kebab-slot'), name + ' has kebab slot');
    assert.ok(body.includes('kebabButton('), name + ' builds kebab');
    assert.ok(body.includes('eventKebabItems(ev)'), name + ' menu items');
    assert.ok(body.includes('teamNameHtml('), name + ' plain team names');
  }
  // Shared menu behaviour: outside click + Escape close it.
  assert.ok(app.includes("document.addEventListener('pointerdown'"), 'outside click closes');
  assert.ok(app.includes("e.key === 'Escape' && isCardMenuOpen()"), 'Escape closes');
  // Menu wide enough for long favourite labels.
  assert.ok(css.includes('max-width: min(340px'), 'menu width fits labels');
});

test('no star on card face; favourite notification toggle in Settings, default on', () => {
  assert.ok(!app.includes('data-star'), 'no match star on cards');
  assert.ok(!app.includes('team-fav-star'), 'no amber team star marker');
  const row = app.slice(app.indexOf('function eventCard'), app.indexOf('function heroCard'));
  const hero = app.slice(app.indexOf('function heroCard'), app.indexOf('function renderEvents'));
  for (const [name, body] of [['event row', row], ['hero', hero]]) {
    assert.ok(!body.includes('starSvg'), name + ' renders no star');
    assert.ok(body.includes('card-kebab-slot'), name + ' keeps kebab');
  }
  // Menu still shows favourite state (star icon inside menu only).
  assert.ok(app.includes('icon: starSvg(on, 17)'), 'menu state icon kept');
  const html = fs.readFileSync(path.join(root, 'src/index.html'), 'utf8');
  assert.ok(html.includes('id="favTeamNotify"'), 'settings toggle present');
  assert.ok(/id="favTeamNotify"[^>]*checked/.test(html), 'toggle checked in markup');
  assert.ok(app.includes("localStorage.getItem('vertex.favTeamNotify') !== '0'"),
    'default on unless explicitly off');
  // Native Windows toast path + goes-live check wired into feed sync.
  assert.ok(app.includes("invoke('send_notification'"), 'native notification invoke');
  assert.ok(app.includes('checkLiveFavouriteNotifications(now)'), 'live check on sync');
});
