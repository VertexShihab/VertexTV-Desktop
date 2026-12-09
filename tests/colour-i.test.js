const test=require('node:test'); const assert=require('node:assert');
const fs=require('fs');
const css=fs.readFileSync('src/styles.css','utf8');
const app=fs.readFileSync('src/app.js','utf8');
const html=fs.readFileSync('src/index.html','utf8');
test('colour I: Android v1.0.8 values',()=>{
 assert.match(css,/--brand: #40A4E8/); assert.match(css,/--brand: #0B78C2/);
 assert.match(css,/linear-gradient\(140deg, #0a54a0 0%, #123a6b 55%, #0c1c33 100%\)/);
 assert.match(css,/\.hero-league \{ color: #bfe0f7;[^}]*text-transform: uppercase/);
 assert.match(css,/\.hero-clock \{ color: #ffd60a/);
 assert.match(css,/\.hero-top \.mc-live \{ background: var\(--live\); color: #fff/);
 assert.match(app,/hsl\(\$\{crestHue\(name\)\},55%,38%\)/);
 assert.match(app,/hsl\(\$\{crestHue\(name\)\},45%,30%\)/);
 assert.match(html,/Vertex<span class="brand-tv">TV<\/span>/);
});
test('colour I: light hero keeps dark gradient + white text (readable)',()=>{
 assert.match(css,/:root\[data-theme="light"\] \.hero-card \{[^}]*#0c1c33[^}]*color: #fff/s);
 assert.match(css,/\.source-btn \{[^}]*background: #0B78C2;[^}]*color: #FFFFFF/s);
});
