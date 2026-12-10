// Design B match rows (user pick 2026-12-10): compact row list,
// league-group panels, stacked teams/scores, action pill, kebab
// preserved; hero A unchanged.
const test = require('node:test');
const assert = require('node:assert/strict');
const fs = require('node:fs');
const path = require('node:path');
const app = fs.readFileSync(path.join(__dirname, '..', 'src', 'app.js'), 'utf8');
const css = fs.readFileSync(path.join(__dirname, '..', 'src', 'styles.css'), 'utf8');

test('event rows are Design B stacked rows with action pills', () => {
  assert.match(app, /class="mc-time"/);
  assert.match(app, /mc-action is-watch/);
  assert.match(app, /mc-action is-remind/);
  assert.match(app, /mc-action is-highlights/);
  assert.match(app, /mc-live-pill/);
  assert.match(app, /class="mc-scores"/);
  // kebab + favourite/reminder/multi-view preserved
  assert.match(app, /kebabButton\(\s*\n?\s*line2 \? `\$\{line1\} vs \$\{line2\}` : line1, \(\) => eventKebabItems\(ev\)\)/);
  assert.match(app, /function eventKebabItems\(ev\)/);
  assert.match(app, /Add to multi-view/);
  // Remind pill toggles without playing the row
  assert.match(app, /remindBtn\.addEventListener\('click', toggle\)/);
  assert.match(app, /e\.stopPropagation\(\);\s*\n\s*e\.preventDefault\(\);\s*\n\s*toggleReminder\(ev\);/);
});

test('league groups are panels, rows single-column with dividers', () => {
  assert.match(css, /\.tournament-group \{[^}]*border-radius: 20px;/s);
  assert.match(css, /\.event-rows \{ display: flex; flex-direction: column; \}/);
  assert.match(css, /\.event-row \{[^}]*border-top: 1px solid var\(--line\);/s);
  assert.match(css, /\.mc-time \{[^}]*border-right: 1px solid var\(--line\);/s);
});

test('hero A stays and light clock is readable', () => {
  assert.match(css, /\.hero-card \{[^}]*linear-gradient\(140deg, #0a54a0/s);
  assert.match(css, /:root\[data-theme="light"\] \.mc-clock \{ color: #8a5f00; \}/);
  assert.match(css, /:root\[data-theme="light"\] \.mc-action\.is-remind \{ color: #fff; \}/);
});
