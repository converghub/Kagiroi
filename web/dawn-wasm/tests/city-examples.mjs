// Produce public data from the actual city UI. The only public file is
// visits.json. Retain the two private, local profiles to permit withdrawal.
import assert from 'node:assert/strict';
import { chromium } from 'playwright';
import { mkdir, realpath, writeFile } from 'node:fs/promises';
import { resolve } from 'node:path';
import { readVisits } from '../site/city/visitors.mjs';
import { readToken } from '../site/city/letters-wire.mjs';

const [entry,name]=process.argv.slice(2);
const root=new URL(entry);
assert(root.origin==='http://127.0.0.1:'+root.port && /^[a-z0-9-]{1,36}$/.test(name));
assert.match(root.pathname,/^\/[0-9a-f]{64}\/$/);
const build=root.pathname.split('/')[1];
const folder=resolve('out/review/city-examples-'+name);
await mkdir(folder,{mode:0o700});
assert.equal(await realpath(folder),folder);
const report={role:'diagnostic_fallback',acceptance_eligible:false,release_proof:false,build,
  outside:0,errors:[],profiles:[],passed:false};
async function offer(mode,amount) {
  const record={mode,boots:[],updates:[],requests:[],answers:[]};
  report.profiles.push(record);
  const ctx=await chromium.launchPersistentContext(folder+'/'+mode,{locale:'ja-JP',
    serviceWorkers:'block',reducedMotion:'reduce',viewport:{width:1380,height:874}});
  try {
    const p=ctx.pages()[0] ?? await ctx.newPage();
    p.setDefaultTimeout(132000);
    p.on('pageerror',e=>report.errors.push(e.message));
    p.on('request',req=>{
      const url=new URL(req.url());
      if(url.origin!==root.origin)report.outside++;
      if(req.method()==='POST')record.requests.push({url:url.pathname,keys:Object.keys(req.postDataJSON()).sort()});
    });
    p.on('response',async res=>{
      if(res.request().method()!=='POST')return;
      try{
        const {finding,received,designer,plan}=await res.json();
        record.answers.push({finding,received,designer,plan});
      }catch{report.errors.push('unavailable answer');}
    });
    const button=id=>p.locator((id.startsWith('to-')?'#city-tabs ':'')+'[data-do="'+id+'"]:visible');
    async function act(id) {
      record.current=id;
      await button(id).click();
      await p.waitForFunction(()=>!document.querySelector('#city-side[aria-busy]'));
      assert.equal(await p.locator('#city-status.city-error').count(),0,await p.locator('#city-status').textContent());
    }
    const read=()=>p.evaluate(async()=>(await import('./city/updater.mjs')).updateState());
    async function boot() {
      await p.locator('#city-flight[data-ink-source]').waitFor();
      await p.waitForFunction(()=>document.querySelector('#city-name').textContent.includes('・'));
      const s=await p.evaluate(()=>JSON.parse(document.querySelector('#boot-record').textContent));
      assert(s.operable && s.page.generation===build && !record.boots.includes(s.page.kernel_boot));
      record.boots.push(s.page.kernel_boot);
    }
    await p.goto(entry+'#city');
    await boot();
    await act('to-evolve');
    for(let i=1;i<=amount;i++) {
      await act('train');
      const proposed=(await read()).proposal;
      assert(proposed?.source==='local');
      await act('approve');
      await Promise.all([p.waitForEvent('domcontentloaded'),button('restart').click()]);
      await boot();
      await button('evaluate').waitFor();
      await act('evaluate');
      const {generation,comparison:r}=await read();
      record.updates.push({generation,hash:r.hash,parent:r.parent,solved:r.after.solved,
        delivered:r.delivery.after.solved,rolledBack:r.rolledBack,ms:r.after.totalMs,faster:r.faster});
      assert(!r.rolledBack && r.after.solved===4 && r.delivery.after.solved===4 && r.hash===proposed.hash);
      assert.equal(generation,i);
    }
    await act('to-people');
    await p.getByRole('button',{name:'シオとコハクを招く',exact:true}).click();
    await p.getByLabel('相談の方法').selectOption(mode);
    for(const key of ['to-quest','survey','consult','compare','adopt','to-roads'])await act(key);
    const state=await p.evaluate(async build=>(await (await import('./city/letters.mjs')).openAtlas(build)).snapshot(),build);
    record.trial=state.active.trial;
    record.id=state.id;record.name=state.name;
    record.hint=state.active.hint;
    assert.equal(record.trial.samples,132);
    assert(record.trial.pixels && record.trial.after>0 && record.trial.before>record.trial.after);
    assert.equal(record.trial.author,'local-model');
    assert.deepEqual(record.hint,(await read()).hint);
    assert.equal(record.requests.length,1);
    assert.deepEqual(record.requests[0].keys,['before','bytes','learned','region','samples','unchanged']);
    assert.equal(record.requests[0].url,'/__kagiroi_local__/residents'+(mode==='pair'?'/pair':''));
    assert.equal(record.answers.length,1);
    const answer=record.answers[0];
    assert.equal(answer.finding,answer.received);
    assert.equal(answer.plan,record.trial.plan);
    if(mode==='pair')assert.equal(answer.designer,'llama.cpp');
    const token=readToken(await p.locator('#city-outgoing').inputValue());
    assert.equal(token,state.outgoing);
    await p.screenshot({path:folder+'/'+mode+'.png'});
    return token;
  } finally {await ctx.close();}
}
try {
  const tokens=[await offer('apple',1),await offer('pair',2)];
  const raw=JSON.stringify(tokens)+'\n';
  const visits=await readVisits(raw,build);
  assert.deepEqual(visits.map(c=>c.id),report.profiles.map(p=>p.id));
  assert.deepEqual(report.errors,[]);
  assert.equal(report.outside,0);
  await writeFile(folder+'/visits.json',raw,{mode:0o600,flag:'wx'});
  report.passed=true;
} finally {
  await writeFile(folder+'/report.json',JSON.stringify(report,null,2),{mode:0o600,flag:'wx'});
  console.log(JSON.stringify(report));
}
