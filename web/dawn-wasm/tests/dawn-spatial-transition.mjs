// One packaged Dawn, one real keyboard owner and one depth-buffered world.
// node web/dawn-wasm/tests/dawn-spatial-transition.mjs entry [chromium|webkit] [screens]
import { readSource } from '../native/build-spatial.mjs';
import assert from 'node:assert/strict';
import { mkdir } from 'node:fs/promises';
import { chromium, webkit } from 'playwright';

const [entry,engine='chromium',screens]=process.argv.slice(2);
const origin=new URL(entry);
assert.equal(origin.hostname,'127.0.0.1');
assert(['chromium','webkit'].includes(engine));
const report={engine,role:'diagnostic_fallback',acceptance_eligible:false,release_proof:false,
  phases:[],meshes:[],errors:[],passed:false};
if(screens)await mkdir(screens,{recursive:true});
const browser=await ({chromium,webkit})[engine].launch(engine==='chromium'?
  {channel:'chromium',args:['--enable-gpu',...(process.platform==='darwin'?['--use-angle=metal']:[])]}:{});
try {
  const p=await browser.newPage({viewport:{width:1380,height:850},locale:'ja-JP',
    serviceWorkers:'block',reducedMotion:'no-preference'});
  p.on('pageerror',error=>report.errors.push(error.message));
  // Stop a real first load before it can paint. A cancelled entry must never
  // reclaim the desktop even if its data arrives after the user turned back.
  let resume;
  const hold=new Promise(resolve=>{resume=resolve;});
  await p.context().route('**/*',async route=>{
    const url=new URL(route.request().url());
    if(url.origin!==origin.origin) {
      report.errors.push('unexpected origin');
      return route.abort();
    }
    if(url.pathname.endsWith('.mesh.gz')) {
      report.meshes.push(url.pathname.split('/').at(-1));
      if(report.meshes.length===1)await hold;
    }
    await route.continue();
  });
  const line=p.locator('#desktop-line');
  const world=p.locator('#city-map .dawn-spatial-world');
  const key=k=>p.keyboard.press(k);
  async function motion(reducedMotion) {
    // WebKit may return from emulateMedia before existing MediaQueryLists update.
    const media=await p.evaluateHandle(()=>matchMedia('(prefers-reduced-motion: reduce)'));
    await p.emulateMedia({reducedMotion});
    await p.waitForFunction(([m,reduce])=>m.matches===reduce,[media,reducedMotion==='reduce']);
    await media.dispose();
  }
  const photo=async name=>{if(screens)await p.screenshot({path:screens+'/'+engine+'-'+name+'.png'});};
  const phase=name=>p.waitForFunction(name=>document.querySelector('#city-root').dataset.phase===name,name);
  const middle=name=>p.waitForFunction(name=>{
    const root=document.querySelector('#city-root'),a=Number(root.style.opacity);
    return root.dataset.phase===name && a>.25 && a<.75;
  },name);
  const draft=()=>line.evaluate(l=>[l.value,l.selectionStart,l.selectionEnd,l.selectionDirection]);
  const boot=()=>p.evaluate(()=>JSON.parse(document.querySelector('#boot-record').textContent).page.kernel_boot);
  await p.goto(entry);
  await p.locator('#city-link').waitFor();
  report.boot=await boot();
  assert(report.boot);
  const trace=await p.evaluateHandle(()=>{
    const desk=document.querySelector('#desktop-controls'),root=document.querySelector('#city-root');
    const frames=[];
    const observer=new MutationObserver(()=>{
      const name=root.dataset.phase;
      const a=Number(root.style.opacity||1);
      const last=frames.at(-1);
      if(last?.name===name && last.a===a)return;
      frames.push({name,a,hidden:root.hidden,cityInert:root.inert,deskInert:desk.inert,
        consoleInert:document.querySelector('#desktop-command').inert || desk.inert,
        transform:getComputedStyle(desk).transform,blending:root.style.willChange==='opacity'});
    });
    observer.observe(root,{attributeFilter:['data-phase','style']});
    return frames;
  });
  const sample=()=>trace.evaluate(list=>list.slice());
  const text='書きかけの 🌅 と選択範囲';
  await line.fill(text);
  await line.evaluate(l=>l.setSelectionRange(2,9,'backward'));
  const saved=await draft();
  assert.deepEqual(saved,[text,2,9,'backward']);
  async function settled(inCity) {
    await phase(inCity?'space':'desktop');
    const hash=inCity?'#city':'#dawn';
    assert.equal(new URL(p.url()).hash,hash);
    assert.equal(await boot(),report.boot);
    assert.deepEqual(await draft(),saved);
    assert.equal(await p.evaluate(()=>document.activeElement.id),inCity?'city-flight':'desktop-line');
    assert.equal(await world.count(),1);
    assert.equal((await sample()).at(-1).name,inCity?'space':'desktop');
  }
  await photo('desktop');
  try {
    await Promise.all([p.waitForRequest(/\.mesh\.gz$/),key('F4')]);
    await phase('preparing');
    assert.equal(await p.locator('#city-cancel').isVisible(),true);
    assert.equal((await sample()).at(-1).a,0);
    await photo('preparing');
    await key('F4');
    await settled(false);
  } finally {resume();}
  await p.locator('#city-flight[data-ink-source]:not([data-entering])').waitFor({state:'attached'});
  await settled(false);

  // Reverse a real moving camera. There must be no jump to either endpoint,
  // and the first motion frame must still be behind the stopped desktop.
  await key('F4');
  await middle('entering');
  await key('F4');
  await settled(false);
  const reversed=await sample();
  const end=reversed.findIndex(f=>f.name==='leaving');
  assert(end>0);
  assert.equal(reversed[end-1].name,'entering');
  assert.equal(reversed[end-1].a,reversed[end].a);
  assert(reversed[end].a>0 && reversed[end].a<1);

  await p.locator('#city-link').click();
  await settled(true);
  await p.locator('#city-flight[data-night-renderer=webgl2]').waitFor();
  const bounds=await p.locator('#city-root').boundingBox();
  const shell=await p.locator('#dawn-desktop').boundingBox();
  assert(bounds.x>shell.x && bounds.y>shell.y);
  assert(bounds.x+bounds.width<shell.x+shell.width && bounds.y+bounds.height<shell.y+shell.height);
  assert.deepEqual(await world.boundingBox(),bounds);
  assert.equal(await p.locator('#city-side').isVisible(),false);
  await photo('city');
  const gpu=await world.elementHandle();
  const ext=await gpu.evaluateHandle(canvas=>canvas.getContext('webgl2').getExtension('WEBGL_lose_context'));
  await ext.evaluate(driver=>driver.loseContext());
  await p.locator('#city-flight[data-night-renderer=canvas2d]').waitFor();
  await settled(true);
  assert(await world.evaluate(canvas=>Boolean(canvas.getContext('2d'))));
  await photo('fallback');
  await ext.evaluate(driver=>driver.restoreContext());
  await p.locator('#city-flight[data-night-renderer=webgl2]').waitFor();
  await settled(true);
  assert(await world.evaluate((canvas,first)=>canvas===first,gpu));
  await photo('restored');

  await key('h');
  assert.equal(await p.locator('#city-wide').getAttribute('aria-pressed'),'true');
  await p.locator('#city-wide').click();
  assert.equal(await p.locator('#city-wide').getAttribute('aria-pressed'),'false');
  await p.locator('#city-flight').focus();
  await key('h');
  await key('Escape');
  assert.equal(await p.locator('#city-wide').getAttribute('aria-pressed'),'false');
  await settled(true);
  await key('Escape');
  await settled(false);
  await photo('returned');

  await p.goBack();
  await settled(true);
  await p.goForward();
  await settled(false);
  const before=(await sample()).length;
  await motion('reduce');
  await key('F4');
  await settled(true);
  assert(await world.evaluate((canvas,first)=>canvas===first,gpu));
  await key('F4');
  await settled(false);
  const reduced=await sample();
  assert.deepEqual(reduced.slice(before).map(f=>f.name),['space','desktop']);
  await key('Control+p');
  await p.locator('#desktop-line[aria-label=コマンドパレット]').waitFor();
  await key('F4');
  await key('Escape');
  await p.locator('#desktop-line[aria-label=kagi-sh]').waitFor();
  await settled(false);
  assert.equal((await sample()).length,reduced.length);

  // The desktop is drawn while travelling back, but must not yet take keys.
  await motion('no-preference');
  await key('F4');
  await settled(true);
  await key('F4');
  await middle('leaving');
  await key('Control+p');
  await key('F2');
  assert.equal(await p.locator('#tools').evaluate(t=>t.open),false);
  await settled(false);
  report.paletteDuringExit=await line.getAttribute('aria-label');
  const frames=await sample();
  for(const f of frames) {
    assert.equal(f.hidden,f.name==='desktop');
    assert.equal(f.consoleInert,f.name!=='desktop');
    assert.equal(f.deskInert,!['desktop','space'].includes(f.name));
    assert.equal(f.cityInert,f.name!=='space');
    assert.equal(f.transform,'none');
    assert.equal(f.blending,f.a>0 && f.a<1);
    if(['space','desktop','preparing'].includes(f.name))assert.equal(f.a,Number(f.name==='space'));
    if(report.phases.at(-1)?.name!==f.name) report.phases.push({name:f.name,samples:0});
    report.phases.at(-1).samples++;
  }
  assert.deepEqual(report.meshes.toSorted(),['ink-native.mesh.gz','nexus.mesh.gz']);
  assert.equal(report.paletteDuringExit,'kagi-sh');
  await p.setViewportSize({width:500,height:200});
  await key('F4');
  await settled(true);
  assert((await world.boundingBox()).height>0);
  await photo('split');
  await key('F4');
  await settled(false);
  await p.setViewportSize({width:1380,height:850});
  await p.mouse.click(24,286);
  await settled(true);
  await key('F4');
  await settled(false);
  // A press *across* two layouts cannot activate either one. Both full
  // sizes have the city at this position, so a stray click would open it.
  await p.mouse.move(24,286);
  await p.mouse.down();
  await p.setViewportSize({width:1490,height:900});
  await p.mouse.up();
  await p.waitForFunction(()=>document.querySelector('#dawn-desktop').width===1490);
  await settled(false);
  await p.setViewportSize({width:1380,height:850});
  await key('Control+p');
  await p.locator('#desktop-line[aria-label=コマンドパレット]').waitFor();
  await p.keyboard.type('city');
  await key('Enter');
  await settled(true);
  // Clicking a district while the corridor is loading must win over the
  // original request, even when the complete mesh arrives afterwards.
  let proceed;
  const delayed=new Promise(resolve=>{proceed=resolve;});
  await p.context().route('**/corridor.mesh.gz',async route=>{
    await delayed;
    await route.fallback();
  },{times:1});
  const place=p.locator('#city-place');
  await p.locator('#city-menu').click();
  assert(await p.locator('#city-side').isVisible());
  try {
    await Promise.all([p.waitForRequest(/corridor\.mesh\.gz$/),
      p.locator('#city-worlds [data-scene=corridor]').click()]);
    await place.selectOption('2');
    assert.equal(await place.inputValue(),'2');
  } finally { proceed(); }
  await p.locator('#city-boarding').waitFor({state:'hidden'});
  assert.equal(await place.inputValue(),'2');
  assert.equal(await p.locator('#city-flight').getAttribute('data-scene'),'nexus');
  // Delay the first illumination upload. A second district choice while the
  // same file is in flight must win. Check the final eye uploaded to the GPU,
  // not just the label or the scene name.
  let illuminate;
  const waiting=new Promise(resolve=>{illuminate=resolve;});
  await p.context().route('**/spatial/ink.light.gz',async route=>{
    await waiting;
    await route.fallback();
  },{times:1});
  await world.evaluate(canvas=>{
    const gl=canvas.getContext('webgl2'),send=gl.uniform3fv;
    gl.uniform3fv=function(location,value,...rest) {
      if(value.length===3) window.uploadedEye=Array.from(value);
      return send.call(this,location,value,...rest);
    };
    window.detachCamera=()=>{gl.uniform3fv=send;};
  });
  try {
    await Promise.all([p.waitForRequest(/ink\.light\.gz$/),place.selectOption('11')]);
    await place.selectOption('15');
  } finally { illuminate(); }
  await p.locator('#city-flight[data-scene=ink]:not([data-entering])').waitFor();
  const target=Array.from(readSource('ink').stops[16].subarray(0,3));
  await p.waitForFunction(goal=>goal.every((v,i)=>Math.abs(v-window.uploadedEye?.[i])<.0002),
    target,{timeout:8000});
  await p.evaluate(()=>window.detachCamera());
  assert.equal(await place.inputValue(),'15');

  await p.locator('#city-flight').focus();
  for(const [number,scene] of [['2','corridor'],['3','ink'],['1','nexus']]) {
    await key(number);
    await p.locator('#city-flight[data-scene="'+scene+'"]:not([data-entering])').waitFor();
    assert.equal(await p.evaluate(()=>document.activeElement.id),'city-flight');
  }
  await key('Escape');
  await settled(false);

  // Cold start on a short split screen, including a failed context creation.
  await p.setViewportSize({width:500,height:200});
  await p.reload();
  await p.locator('#city-link').waitFor();
  await p.evaluate(()=>{
    const overlay=document.querySelector('#city-flight');
    overlay.getContext=()=>null;
  });
  await key('F4');
  await phase('desktop');
  assert.equal(await p.evaluate(()=>document.querySelector('#desktop-controls').inert),false);
  assert.equal(await p.evaluate(()=>document.activeElement.id),'desktop-line');
  await p.evaluate(()=>{delete document.querySelector('#city-flight').getContext;});
  await key('F4');
  await phase('space');
  await p.locator('#city-flight[data-night-renderer=webgl2]').waitFor();
  assert((await world.boundingBox()).height>0);
  await key('F4');
  await phase('desktop');
  // If the first night field fails integrity, only a verified alternative
  // may be published. A retry must still be able to reach the night scene.
  await p.context().route('**/spatial/night.light.gz',route=>route.fulfill({
    status:200,contentType:'application/octet-stream',body:Buffer.of(0)
  }),{times:1});
  await p.reload();
  await p.locator('#city-link').waitFor();
  await Promise.all([p.waitForRequest(/ink\.light\.gz$/),key('F4')]);
  await phase('space');
  await p.locator('#city-flight[data-scene=ink][data-ink-renderer=webgl2]').waitFor();
  await p.locator('#city-worlds [data-scene=nexus]').click();
  await p.locator('#city-flight[data-scene=nexus][data-night-renderer=webgl2]').waitFor();
  await key('F4');
  await phase('desktop');
  assert.deepEqual(report.errors,[]);
  report.passed=true;
} finally {
  await browser.close();
  console.log(JSON.stringify(report));
}
