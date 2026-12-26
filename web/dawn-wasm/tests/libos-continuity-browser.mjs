// Real boot and real IndexedDB. Only the browser started by this test with
// a unique disposable profile is killed. No previous page or live object is
// supplied to its replacement.
import assert from 'node:assert/strict';
import {execFileSync} from 'node:child_process';
import {mkdir,mkdtemp,readFile,writeFile} from 'node:fs/promises';
import {resolve} from 'node:path';
import {setTimeout as sleep} from 'node:timers/promises';
import {chromium,firefox,webkit} from 'playwright';

const [url,engine,dir] = process.argv.slice(2);
assert.match(url,/^http:\/\/127\.0\.0\.1:\d+\/[a-f0-9]{64}\/$/);
await mkdir(dir);
const profile = await mkdtemp(resolve(dir,'profile-'));
const launch = {locale:'ja-JP',reducedMotion:'reduce',serviceWorkers:'block',viewport:{width:1360,height:920}};
if (engine === 'chromium') launch.channel='chromium';
if (engine === 'firefox' && process.platform === 'darwin') {
  const home = await mkdtemp(resolve(dir,'fx-'));
  launch.env={HOME:home,CFFIXED_USER_HOME:home,TMPDIR:home+'/'};
  for (const key of ['PATH','USER','LOGNAME','LANG','LC_ALL','TZ'])
    if (process.env[key]) launch.env[key]=process.env[key];
}
const report = {role:'diagnostic_fallback',acceptance_eligible:false,release_proof:false,
  engine,generation:url.split('/').at(-2),boots:[],cuts:[],jobs:[],errors:[],outside:[],completed:false};
let context,page;
const get=id=>page.locator('#'+id);
const ready = p=>p.locator('#restart-services:enabled').waitFor({timeout:35000});
const saved = ()=>page.evaluate(async()=>{
  const req = q=>new Promise((ok,no)=>{q.onsuccess=()=>ok(q.result);q.onerror=()=>no(q.error);});
  const db=await req(indexedDB.open('kagiroi-dawn-notes-v1'));
  try {
    const store=db.transaction('workspace').objectStore('workspace');
    const [row,cut]=await Promise.all([req(store.get('active')),req(store.get('continuity.v1.workspace'))]);
    return {note:row?.current.note,revision:row?.revision,previous:row?.previous?.note,
      cut:cut ? JSON.parse(cut.body)[2] : null};
  } finally {db.close();}
});
async function start() {
  context=await ({chromium,firefox,webkit})[engine].launchPersistentContext(profile,launch);
  await context.route('**/*',route=>{
    const r=route.request();
    if (r.url().startsWith(url) && ['GET','HEAD'].includes(r.method())) return route.continue();
    report.outside.push(r.method());
    return route.abort();
  });
  await context.routeWebSocket('**/*',s=>{report.outside.push('ws');s.close();});
  page=context.pages()[0] || await context.newPage();
  page.on('pageerror',e=>report.errors.push(e.message));
  page.setDefaultTimeout(15000);
  await page.goto(url+'#notes');
  await ready(page);
  const boot=await get('boot-record').evaluate(el=>JSON.parse(el.textContent));
  assert(boot.operable && !boot.page.halted && boot.page.generation===report.generation);
  assert(!report.boots.includes(boot.page.kernel_boot));
  report.boots.push(boot.page.kernel_boot);
  console.log(engine,'boot',report.boots.length);
}
async function terminate() {
  if (engine !== 'chromium') {
    await context.close();
    report.cuts.push({mode:'close-context'});
    return;
  }
  // Verify both the CDP process identity and our exact private profile.
  const browser=context.browser();
  const cdp=await browser.newBrowserCDPSession();
  const {processInfo}=await cdp.send('SystemInfo.getProcessInfo');
  const main=processInfo.filter(p=>p.type==='browser');
  assert.equal(main.length,1);
  const pid=main[0].id;
  assert(Number.isInteger(pid) && pid>1);
  const command=execFileSync('ps',['-p',String(pid),'-o','command='],{encoding:'utf8'});
  assert(command.split(/\s+/).includes('--user-data-dir='+profile));
  const gone=new Promise(resolve=>browser.once('disconnected',resolve));
  process.kill(pid,'SIGKILL');
  await gone;
  const ids=processInfo.filter(p=>['browser','renderer'].includes(p.type)).map(p=>p.id);
  const alive=id=>{try {process.kill(id,0);return true;} catch(e) {if(e.code==='ESRCH')return false;throw e;}};
  for (let i=0;i<100 && ids.some(alive);i++) await sleep(50);
  assert.deepEqual(ids.filter(alive),[]);
  report.cuts.push({mode:'SIGKILL',pid,exited:ids});
}
async function durable() {
  await get('draft-status').evaluate(async el=>{
    for (let n=0;n<300;n++) {
      if (el.dataset.phase==='protected') return;
      await new Promise(r=>setTimeout(r,20));
    }
    throw Error(el.dataset.phase+' '+el.textContent);
  });
}
const view=()=>page.evaluate(()=>{
  const n=document.querySelector('#note');
  return {text:n.value,light:document.querySelector('#light').value,side:document.querySelector('#side').value,
    metrics:document.querySelector('#metrics').textContent,selection:[n.selectionStart,n.selectionEnd,n.selectionDirection],
    dirty:!document.querySelector('#save').disabled,sequence:document.querySelector('#draft-status').dataset.sequence};
});

// Independent of the notebook. The package's service API, three real
// unmodified modules in fresh instances, and two previously unknown peers.
// Only the requested next action crosses this call, never a prior snapshot.
async function job(action) {
  const result=await page.evaluate(async action=>{
    const {resumeServices}=await import('./service-group.mjs');
    const {wasmParticipant}=await import('./wasm-replay.mjs');
    const read=async path=>new Uint8Array(await (await fetch(path)).arrayBuffer());
    const sha=async b=>Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256',b)),v=>v.toString(16).padStart(2,'0')).join('');
    const manifest=await read('./assets.json');
    if (await sha(manifest)!==location.pathname.split('/').at(-2)) throw Error('manifest');
    const inventory=JSON.parse(new TextDecoder().decode(manifest));
    const wasm=async(id,file,names)=>{
      const bytes=await read(file);
      if (await sha(bytes)!==inventory[file]) throw Error(file);
      return wasmParticipant(id,bytes,names);
    };
    const db=await new Promise((ok,no)=>{
      const r=indexedDB.open('dawn-test-group');
      r.onupgradeneeded=()=>r.result.createObjectStore('states');
      r.onerror=()=>no(r.error); r.onsuccess=()=>ok(r.result);
    });
    const call=(to,name,...args)=>({to,name,args});
    const relay=(id,peer)=>({id,version:'1',initial:0,validate:Number.isSafeInteger,
      execute(state,op,[n,left]) {
        if (op!=='relay') throw Error('unknown');
        return {state:state+n,output:state+n,messages:left?[call(peer,op,n+1,left-1)]:[]};
      }});
    try {
      const members=await Promise.all([
        wasm('screen','display.wasm',['desktop_palette_key','desktop_palette_open']),
        wasm('audit','diagnostics.wasm',['app_transition','record_size']),
        wasm('policy','system/wasm_policy_sched.wasm',['push_input_event']),
        relay('north','south'),relay('south','north'),
      ]);
      const services=await resumeServices(db,'states','work',members);
      const before=[services.sequence,services.pending];
      const results=[];
      if (action==='begin') {
        results.push(await services.dispatch([call('screen','desktop_palette_key',0),
          call('audit','app_transition',56n,8,1),call('policy','push_input_event',2,100),
          call('north','relay',5,2)]));
      } else if (action==='continue') {
        results.push(await services.deliver());
        results.push(await services.dispatch([call('screen','desktop_palette_open'),
          call('audit','record_size'),call('policy','push_input_event',2,101)]));
      } else {
        results.push(await services.deliver());
        results.push(await services.dispatch([call('policy','push_input_event',2,102),
          call('screen','desktop_palette_key',27),call('screen','desktop_palette_open')]));
      }
      return {before,results,after:[services.sequence,services.pending]};
    } finally {db.close();}
  },action);
  report.jobs.push(result);
  return result;
}

// Halt after a real delivery has computed its next state and before it
// can publish. Only CDP pauses execution. No storage method is replaced.
async function interruptDelivery() {
  const path=new URL('../site/service-group.mjs',import.meta.url);
  const source=await readFile(path,'utf8');
  const lineNumber=source.split('\n').findIndex(line=>line.includes('head = await journal.commit(head,next)'));
  assert(lineNumber>0);
  const cdp=await context.newCDPSession(page);
  await cdp.send('Debugger.enable');
  const point=await cdp.send('Debugger.setBreakpointByUrl',{url:url+'service-group.mjs',lineNumber});
  assert.equal(point.locations.length,1);
  const paused=new Promise(resolve=>cdp.once('Debugger.paused',resolve));
  const jobResult=job('continue').then(()=>null,error=>error.message);
  let timer;
  try {
    const hit=await Promise.race([paused,jobResult,new Promise((_,no)=>{
      timer=setTimeout(()=>no(Error('delivery did not pause')),15000);
    })]);
    assert(hit?.hitBreakpoints?.includes(point.breakpointId),JSON.stringify(hit?.hitBreakpoints ?? hit));
    const frame=hit.callFrames[0];
    assert.equal(frame.location.lineNumber,lineNumber);
    assert.equal(frame.functionName,'advance');
    report.interrupted={operation:frame.functionName,line:lineNumber+1,point:'after dequeue, before commit'};
    await terminate();
    assert.match(await jobResult,/closed|destroyed|crashed|disconnect/i);
  } finally { clearTimeout(timer); }
}

const deadline=setTimeout(()=>context?.close(),180000);
try {
  await start();
  const base='第1版　仕上げ前';
  await get('note').fill(base);
  await get('save').click();
  await get('status').filter({hasText:'版を保存'}).waitFor();
  const text=base+'\n- [ ] か\u3099・𠮷野・👩‍💻・🌅\n風の向きに注意';
  await get('note').fill(text);
  await get('light').selectOption('aurora');
  await get('generate').click();
  await get('status').filter({hasText:'パネルを作成'}).waitFor();
  await get('side').selectOption('left');
  const i=text.indexOf('風');
  await get('note').evaluate((n,i)=>{n.focus();n.setSelectionRange(i,i+4,'backward');},i);
  await page.waitForFunction(async()=>{
    const db=await new Promise(r=>{const q=indexedDB.open('kagiroi-dawn-notes-v1');q.onsuccess=()=>r(q.result);});
    try {
      const req=db.transaction('workspace').objectStore('workspace').get('continuity.v1.workspace');
      const v=await new Promise(r=>{req.onsuccess=()=>r(req.result);});
      return v && JSON.parse(v.body)[2]?.editor.direction==='backward';
    } finally {db.close();}
  });
  await durable();
  const original=await view();
  assert.deepEqual(original.selection,[i,i+4,'backward']);
  assert(original.dirty && original.metrics && original.text===text && original.side==='left' && original.light==='aurora');
  const disk=await saved();
  assert.equal(disk.note,base);
  assert.equal(disk.revision,1);
  assert.equal(disk.cut.display.note,text);
  const reader=await context.newPage();
  await reader.goto(url+'#notes');
  await ready(reader);
  assert.equal(await reader.locator('#note').inputValue(),base);
  assert(!await reader.locator('#note').isEditable());
  await reader.close();
  const a=await job('begin');
  assert.deepEqual(a.before,[1,0]);
  assert.deepEqual(a.after,[2,1]);
  assert.equal(a.results[0].outputs[2],1);
  await page.screenshot({path:dir+'/before.png'});
  if (engine==='chromium') await interruptDelivery();
  else await terminate();
  await start();
  assert.equal(await get('draft-status').getAttribute('data-phase'),'restored');
  assert.deepEqual(await view(),original);
  assert.deepEqual(await saved(),disk);
  await page.screenshot({path:dir+'/restored.png'});
  const b=await job('continue');
  assert.deepEqual(b.before,a.after);
  assert.deepEqual(b.after,[4,1]);
  assert.equal(b.results[0].outputs[0],6);
  assert.deepEqual(b.results[1].outputs,[1,207,2]);
  assert(await get('note').evaluate(n=>document.activeElement===n));
  await page.keyboard.insertText('海沿いの灯り');
  await durable();
  const edited=await view();
  assert.equal(edited.text,text.replace('風の向き','海沿いの灯り'));
  await terminate();
  await start();
  assert.deepEqual(await view(),edited);
  const c=await job('finish');
  assert.deepEqual(c.before,b.after);
  assert.deepEqual(c.after,[6,0]);
  assert.deepEqual(c.results.map(r=>r.outputs),[[12],[3,1,0]]);
  await get('save').click();
  await get('status').filter({hasText:'版を保存'}).waitFor();
  const stored=await saved();
  assert.deepEqual(stored,{note:edited.text,revision:2,previous:base,cut:null});
  await terminate();
  await start();
  assert.equal(await get('note').inputValue(),edited.text);
  assert(await get('save').isDisabled());
  assert.deepEqual(await saved(),stored);
  await get('note').fill('明示停止時だけ破棄');
  await durable();
  await get('stop').click();
  await get('status').filter({hasText:'最後の保存版'}).waitFor();
  assert.deepEqual(await saved(),stored);
  report.document={original,edited,stored};
  assert.deepEqual(report.outside,[]);
  assert.deepEqual(report.errors,[]);
  report.completed=true;
} finally {
  clearTimeout(deadline);
  await writeFile(dir+'/result.json',JSON.stringify(report,null,2)+'\n');
  await context?.close().catch(()=>{});
}
