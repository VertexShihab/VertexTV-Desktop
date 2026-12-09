const test=require('node:test'); const assert=require('node:assert');
const fs=require('fs');
const css=fs.readFileSync('src/styles.css','utf8');
const player=fs.readFileSync('src/player.js','utf8');
test('RVX aspect list complete, Fit Screen default',()=>{
 assert.match(player,/ASPECTS = \['Fit Screen', 'Stretch', 'Crop', '4:3', '16:9', '16:10', '21:9', '32:9', '1:1', '2\.35:1', '2\.39:1'\]/);
 assert.match(player,/aspectRatio: normAspect\(prefs\(\)\.aspectRatio\)/);
 assert.match(player,/ASPECTS\.includes\(v\) \? v : 'Fit Screen'/);
});
test('presets are contain boxes, Crop is only cover',()=>{
 for(const r of ['4:3','16:9','16:10','21:9','32:9','1:1','2.35:1','2.39:1']){
  const re=new RegExp('data-aspect="'+r.replace('.','\\.')+'"\\] #video \\{[^}]*min\\(100vw[^}]*object-fit: contain');
  assert.match(css,re,r);
 }
 assert.equal((css.match(/#video \{[^}]*object-fit: cover/g)||[]).length,1,'only Crop covers video');
 assert.match(css,/data-aspect="Crop"\] #video \{[^}]*object-fit: cover/);
 assert.match(css,/data-aspect="Fit Screen"\] #video \{[^}]*object-fit: contain/);
 assert.match(css,/data-aspect="Stretch"\] #video \{[^}]*object-fit: fill/);
});
test('button cycles with toast, settings row stays',()=>{
 assert.match(player,/els\.aspectBtn\.onclick = \(\) => P\._cycleAspect\(\)/);
 assert.match(player,/P\._toast\(next\)/);
 assert.match(player,/'Aspect ratio', normAspect\(P\.aspectRatio\), 'aspect'/);
});
