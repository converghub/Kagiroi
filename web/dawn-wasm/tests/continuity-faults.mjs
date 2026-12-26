// Real concurrent IDB transactions, a lost receipt and two competing tabs.
import assert from 'node:assert/strict';
import {mkdir,writeFile} from 'node:fs/promises';
import {chromium} from 'playwright';
const [url,dir]=process.argv.slice(2);
assert.match(url,/^http:\/\/127\.0\.0\.1:\d+\/[a-f0-9]{64}\/$/);
await mkdir(dir);
const result={role:'diagnostic_fallback',acceptance_eligible:false,release_proof:false,
  generation:url.split('/').at(-2),passed:[],outside:[],errors:[],completed:false};
const browser=await chromium.launch({channel:'chromium'});
const deadline=setTimeout(()=>browser.close(),120000);
const ctx=await browser.newContext({reducedMotion:'reduce',locale:'ja-JP',serviceWorkers:'block'});
await ctx.route('**/*',route=>{
  const req=route.request();
  if (req.url().startsWith(url) && ['GET','HEAD'].includes(req.method())) return route.continue();
  result.outside.push(req.method());
  return route.abort();
});
await ctx.routeWebSocket('**/*',s=>{result.outside.push('ws');s.close();});
async function boot() {
  const page=await ctx.newPage();
  page.setDefaultTimeout(15000);
  page.on('pageerror',e=>result.errors.push(e.message));
  await page.addInitScript(()=>{
    window.Worker=class extends Worker {
      constructor(src,opt) {
        super(src,opt);
        const path=new URL(src,location.href).pathname;
        if (path.endsWith('/storage.mjs')) window.storageWorker=this;
        if (path.endsWith('/display.mjs')) this.addEventListener('message',e=>{
          if (window.lostTicket && window.lostTicket===e.data.id && e.data.state) {
            e.stopImmediatePropagation();
            window.committed=true;
          }
        });
      }
      postMessage(data,...rest) {
        if (data.op==='checkpoint') window.checkpointSent=true;
        if (data.op==='save' && window.dropReceipt) window.lostTicket=data.id;
        return super.postMessage(data,...rest);
      }
    };
  });
  await page.goto(url+'#notes');
  await page.locator('#restart-services:enabled').waitFor({timeout:35000});
  return page;
}
async function edit(page,text) {
  await page.locator('#note').fill(text);
  await page.locator('#draft-status[data-phase=protected]').waitFor();
}
try {
  const old=await boot();
  const checks=await old.evaluate(async()=>{
    const {recoveryGroup,continuityStore}=await import('./continuity.mjs');
    const {resumeServices}=await import('./service-group.mjs');
    const db=await new Promise((ok,no)=>{
      const r=indexedDB.open('continuity-faults');
      r.onupgradeneeded=()=>r.result.createObjectStore('state');
      r.onerror=()=>no(r.error);r.onsuccess=()=>ok(r.result);
    });
    const checks=[];
    const ensure=(v,msg)=>{if(!v)throw Error(msg); checks.push(msg);};
    const fails=async p=>{try{await p;return false;}catch{return true;}};
    const member={id:'clock',version:'1',validate:Number.isSafeInteger,initial:0,
      execute(n,op){if(op!=='increment') throw Error('refused');return {state:n+1,output:n+1};}};
    const group=recoveryGroup('compare',[member]);
    const a=continuityStore(db,'state',group);
    const b=continuityStore(db,'state',group);
    const [x,y]=await Promise.all([a.read(),b.read()]);
    const votes=await Promise.allSettled([a.commit(x,{clock:1}),b.commit(y,{clock:2})]);
    ensure(votes.filter(v=>v.status==='fulfilled').length===1 && (await a.read()).sequence===1,'one concurrent winner');
    const first=await a.read();
    ensure(await fails(a.commit(first,{clock:3},[],store=>{
      store.put('orphan','companion');
      throw Error('fault after staged write');
    })),'aborted companion');
    const after=await a.read(['companion']);
    ensure(after.related[0]===undefined && after.fingerprint===first.fingerprint,'neither row partially published');
    const tomb=await a.commit(after,null);
    ensure(tomb.sequence===2 && await fails(a.commit(x,{clock:5})),'discard prevents ABA');
    await new Promise((ok,no)=>{
      const tx=db.transaction('state','readwrite');
      tx.objectStore('state').put(undefined,group.key);
      tx.oncomplete=ok;tx.onabort=no;
    });
    ensure(await fails(a.read()) && await fails(a.commit(tomb,{clock:1})),'corrupt undefined row rejected');
    const peer=()=>resumeServices(db,'state','queue',[member]);
    const active=await peer(),stale=await peer();
    const call={to:'clock',name:'increment',args:[]};
    ensure(await fails(active.dispatch([call,{...call,name:'unexpected'}])),'trapping batch rolled back');
    const receipt=await active.dispatch([call]);
    ensure(receipt.outputs[0]===1 && receipt.sequence===2,'no half-batch');
    ensure(await fails(stale.dispatch([call])),'stale service group fenced');
    ensure(await fails(resumeServices(db,'state','queue',[{...member,version:'2'}])),'incompatible member rejected');
    ensure((await (await peer()).dispatch([call])).outputs[0]===2,'fresh group continues');
    db.close();
    return checks;
  });
  result.passed.push(...checks);
  // Lose StorageOS while a draft is waiting. A surviving display should
  // still be able to rebind, and issue a fresh snapshot after recovery.
  const silent=old.workers().find(w=>w.url().endsWith('/storage.mjs'));
  await Promise.all([silent.waitForEvent('close'),old.evaluate(()=>storageWorker.terminate())]);
  await old.locator('#note').fill('応答を待っている下書き');
  await old.waitForFunction(()=>window.checkpointSent);
  await old.locator('#restart-services').click();
  await old.locator('#service-choice input[value="1"]').check();
  await old.locator('#service-choice button[type=submit]').click();
  const recovery=await old.waitForFunction(()=>{
    const page=JSON.parse(document.querySelector('#boot-record').textContent).page;
    return page.halted || (page.service_recovery?.phase==='ready' && page.service_recovery.mask);
  },null,{timeout:22000});
  assert.equal(await recovery.jsonValue(),1);
  await old.locator('#draft-status[data-phase=protected]').waitFor();
  assert.equal(await old.locator('#note').inputValue(),'応答を待っている下書き');
  result.passed.push('silent storage exit with a pending draft, storage-only rebind');
  await edit(old,'同じ版の古い下書き');
  const worker=old.workers().find(w=>w.url().endsWith('/storage.mjs'));
  await Promise.all([worker.waitForEvent('close'),old.evaluate(()=>storageWorker.terminate())]);
  const other=await boot();
  assert.equal(await other.locator('#note').inputValue(),'同じ版の古い下書き');
  const newer='別のタブで確定した新しい下書き';
  await edit(other,newer);
  await other.close();
  await old.locator('#restart-services').click();
  await old.locator('#service-choice input[value="1"]').check();
  await old.locator('#service-choice button[type=submit]').click();
  await old.locator('#stop').filter({hasText:'開き直す'}).waitFor();
  assert.equal(await old.locator('#note').inputValue(),'同じ版の古い下書き');
  assert(!await old.locator('#note').isEditable());
  await old.close();
  const current=await boot();
  assert.equal(await current.locator('#note').inputValue(),newer);
  result.passed.push('lost writer never overwrites another tab on the same saved revision');
  await current.evaluate(()=>{window.dropReceipt=true;});
  await current.locator('#save').click();
  await current.waitForFunction(()=>window.committed);
  assert(await current.locator('#save').isDisabled());
  await current.close();
  const reboot=await boot();
  assert.equal(await reboot.locator('#note').inputValue(),newer);
  assert(await reboot.locator('#save').isDisabled());
  assert.match(await reboot.locator('#status').innerText(),/第 1 版/);
  result.passed.push('commit without receipt reopened once');
  await edit(reboot,'壊した下書き');
  await reboot.evaluate(async()=>{
    const db=await new Promise((ok,no)=>{
      const r=indexedDB.open('kagiroi-dawn-notes-v1');r.onsuccess=()=>ok(r.result);r.onerror=no;
    });
    await new Promise((ok,no)=>{
      const tx=db.transaction('workspace','readwrite');
      const store=tx.objectStore('workspace'),key='continuity.v1.workspace',r=store.get(key);
      r.onsuccess=()=>store.put({...r.result,body:r.result.body+' '},key);
      tx.oncomplete=ok;tx.onabort=no;
    });
    db.close();
  });
  await reboot.close();
  const damaged=await boot();
  assert.equal(await damaged.locator('#note').inputValue(),newer);
  assert(!await damaged.locator('#note').isEditable());
  assert.match(await damaged.locator('#status').innerText(),/復旧記録を確認できません/);
  result.passed.push('damaged draft blocked, saved version readable');
  assert.deepEqual(result.outside,[]);
  assert.deepEqual(result.errors,[]);
  result.completed=true;
} finally {
  clearTimeout(deadline);
  await writeFile(dir+'/faults.json',JSON.stringify(result,null,2)+'\n');
  await browser.close();
}
