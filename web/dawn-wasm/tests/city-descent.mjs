// Exercise three independent storage profiles on one computer. A single
// engine or three comma-separated engines run the same checks in order. No private
// key, provider identity, executable bytes or stored proposal crosses cities.
// Every run must reach the end, whether or not this machine measured a saving.
// KAGIROI_CITY_STILL_CLOCK=1 takes the paths without one: both trials then read
// a clock that does not move, as with a browser that rounds its time coarsely.
// In Firefox it stops only the drawing trial. The updater runs its own in a worker
// whose imports Playwright cannot replace there.
import assert from 'node:assert/strict';
import { chromium, firefox, webkit } from 'playwright';
import { mkdir, mkdtemp } from 'node:fs/promises';
import { resolve } from 'node:path';
import { bindLetterBundle } from '../local/letter-bundle.mjs';
import { checkExchange } from '../local/check-exchange.mjs';

const [entry,engine='chromium',directory]=process.argv.slice(2);
const url=new URL(entry);
assert.equal(url.hostname,'127.0.0.1');
assert.match(url.pathname,/\/[a-f0-9]{64}\/$/);
assert.equal(url.search+url.hash+url.username+url.password,'');
const still=process.env.KAGIROI_CITY_STILL_CLOCK==='1';
const result={role:'diagnostic_fallback',acceptance_eligible:false,release_proof:false,
  build:url.pathname.split('/').at(-2),origin:url.origin,engine,still,cities:[],errors:[],blocked:0,passed:false};
if(directory)await mkdir(directory,{recursive:true});
const engines=engine.split(',');
const types={chromium,webkit,firefox};
assert([1,3].includes(engines.length) && engines.every(name=>Object.hasOwn(types,name)));
const browsers=new Map();
// Firefox can stall before opening the first page on macOS. Optional
// private test homes belong to the caller: macOS protects some of their
// subdirectories from deletion. Never change the homes of other engines.
async function launch(name) {
  const root=process.env.KAGIROI_CITY_FIREFOX_HOMES;
  if (name!=='firefox' || process.platform!=='darwin' || !root) return types[name].launch();
  const firefoxHome=await mkdtemp(resolve(root,'firefox-'));
  const env={HOME:firefoxHome,CFFIXED_USER_HOME:firefoxHome,TMPDIR:firefoxHome+'/'};
  for (const key of ['PATH','USER','LOGNAME','LANG','LC_ALL','TZ']) {
    if (process.env[key]) env[key]=process.env[key];
  }
  return firefox.launch({env});
}
async function city(index,route) {
  const name=engines.length===1 ? engines[0] : engines[index-1];
  if(!browsers.has(name)) browsers.set(name,await launch(name));
  const browser=browsers.get(name);
  const report={index,engine:name,version:browser.version(),boots:[],steps:[],evaluated:[],training:[]};
  result.cities.push(report);
  const context=await browser.newContext({locale:'ja-JP',viewport:{width:index===2?390:1320,height:840},
    serviceWorkers:'block',reducedMotion:'reduce'});
  if (still) await context.route(/\/city\/(laboratory|updater-trials)\.mjs$/,async route=>{
    const source=await (await route.fetch()).text();
    await route.fulfill({contentType:'text/javascript',body:source+'\nconst performance={now:()=>0};\n'});
  });
  const p=await context.newPage();
  p.setDefaultTimeout(80000);
  p.on('pageerror',e=>result.errors.push(e.message));
  p.on('request',req=>{
    if(new URL(req.url()).origin!==url.origin || !['GET','HEAD'].includes(req.method()))result.blocked++;
  });
  const button=key=>p.locator((key.startsWith('to-')?'#city-tabs ':'')+'[data-do="'+key+'"]:visible');
  const act=async(key,negative=false)=>{
    result.current=[index,key];
    await button(key).click();
    await p.waitForFunction(()=>!document.querySelector('#city-side[aria-busy]'));
    const message=p.locator('#city-status');
    assert.equal(await message.evaluate(e=>e.classList.contains('city-error')),negative,await message.textContent());
    report.steps.push((negative?'refused ':'')+key);
  };
  async function boot() {
    await p.locator('#city-flight[data-ink-source]').waitFor();
    await p.waitForFunction(()=>document.querySelector('#city-name').textContent.includes('・'));
    const record=await p.evaluate(()=>JSON.parse(document.querySelector('#boot-record').textContent));
    assert(record.operable && record.page.generation===result.build);
    assert(!report.boots.includes(record.page.kernel_boot));
    report.boots.push(record.page.kernel_boot);
  }
  const read=()=>p.evaluate(async()=>(await import('./city/updater.mjs')).updateState());
  const atlas=()=>p.evaluate(async build=>(await (await import('./city/letters.mjs')).openAtlas(build)).snapshot(),result.build);
  const outgoing=()=>p.locator('#city-outgoing').inputValue();
  const incoming=async (link,refuse=false)=>{
    await act('to-roads');
    await p.locator('#city-incoming').fill(link);
    await act('visit',refuse);
  };
  const snap=async key=>{
    if (directory)await p.screenshot({path:directory+'/'+index+'-'+key+'.png'});
  };
  const used=new Set();
  async function generate(source,ancestor=null) {
    await act(source==='peer'?'hint':'train');
    let {training,proposal}=await read();
    const timing=row=>({orders:row.rounds.map(r=>[r.before,r.after]),
      requests:[row.before.requests,row.after.requests],bytes:[row.before.bytes,row.after.bytes],
      recovery:[row.before.recoveryMs,row.after.recoveryMs],same:[row.before.reused,row.after.reused],
      compiled:[row.before.builds,row.after.builds],compileHits:[row.before.compileHits,row.after.compileHits]});
    report.training.push({source,reason:training.reason,selected:training.selected,
      candidates:training.candidates.map(c=>({hash:c.hash,source:c.source,improved:c.improved,...timing(c)}))});
    if(source==='peer') {
      report.competition=training.candidates.map(r=>({source:r.source,approved:r.improved,
        solved:r.after.solved,ms:r.after.totalMs,hash:r.hash}));
      assert.equal(training.from.digest,ancestor.digest);
      assert.deepEqual(report.competition.map(c=>c.source),['peer','local']);
    }
    assert(proposal,'no candidate solved every problem');
    const recommended=proposal.source;
    assert(training.candidates.every(c=>!c.improved || (proposal.improved && c.after.totalMs>=proposal.after.totalMs)));
    // Whichever version the trial recommends, the owner can take the other.
    if (source==='peer') do {
      await act('choose');
      ({training,proposal}=await read());
    } while (proposal.source!==source);
    assert.equal(proposal.source,source);
    if (source==='peer') {
      assert.equal(proposal.from.id,ancestor.id);
      assert.equal(proposal.from.digest,ancestor.digest);
      assert.deepEqual(proposal.plan,ancestor.hint);
    }
    const page=p.locator('#city-evolve');
    assert.equal((await page.innerText()).includes('短縮は確認できませんでした'),!proposal.improved);
    await snap('proposal-'+(report.evaluated.length+1));
    await act('approve');
    assert((await read()).needsRestart);
    await Promise.all([p.waitForEvent('domcontentloaded'),button('restart').click()]);
    await boot();
    await button('evaluate').waitFor();
    const pending=await read();
    assert(pending.canCompare && pending.hint===null);
    await act('evaluate');
    let current=await read();
    const row=current.comparison, undecided=current.undecided;
    assert.equal(row.faster,row.before.solved===4 && row.rounds.every(r=>r.after<r.before));
    if (undecided) {
      assert(!row.faster && row.before.solved===4 && current.hint===null);
      assert((await page.innerText()).includes('両方の順序での短縮は確認できませんでした'));
      await snap('undecided-'+row.generation);
      await act('keep');
      current=await read();
    }
    assert(row && row.hash===proposal.hash && row.parent===proposal.parent);
    if (ancestor) {
      assert.equal(row.from.digest,ancestor.digest);
      assert.equal(current.from.digest,ancestor.digest);
    }
    for(const item of row.cases) {
      assert(!used.has(item.digest));
      used.add(item.digest);
    }
    report.evaluated.push({generation:row.generation,source:row.source,letter:row.from?.digest??null,hash:row.hash,
      parent:row.parent,solved:row.after.solved,delivery:row.delivery.after.solved,ms:row.after.totalMs,
      plan:proposal.plan,width:proposal.width,...timing(row),deliveryTiming:timing(row.delivery),
      attemptsByFault:row.cases.map(c=>[c.fault,c.before.totalMs,c.after.totalMs]),
      recommended,undecided,faster:row.faster,rolledBack:row.rolledBack,apps:row.cases.map(c=>c.digest),evolution:row.evolution});
    assert(!row.rolledBack && row.after.solved===4 && row.delivery.after.solved===4);
    assert.deepEqual(current.hint,proposal.plan);
    await snap('verified-'+row.generation);
    return row;
  }
  // The page states the verdict of this trial and the letter repeats it.
  async function adopt() {
    await act('compare');
    const confirmed=(await p.locator('#city-status').innerText()).includes('短縮を確認しました');
    if (still) assert(!confirmed);
    await snap('compared');
    await act('adopt');
    await act('to-roads');
    const {trial}=(await atlas()).active;
    assert.equal(trial.faster,confirmed?undefined:false);
    if (confirmed) assert(trial.before>trial.after);
    report.trial=trial;
  }
  async function offer() {
    await act('to-people');
    await p.getByRole('button',{name:'シオとコハクを招く',exact:true}).click();
    for(const key of ['to-quest','survey','consult']) await act(key);
    await adopt();
    const {active,id,signed}=await atlas();
    assert(signed && id===active.id && /^[0-9a-f]{64}$/.test(id));
    report.id=id;
    assert(active.kind==='offer' && active.hint && active.trial.samples===132 && active.trial.pixels);
    assert.deepEqual(active.hint,(await read()).hint);
    report.letter=active.digest;
    report.origin=active.origin;
    return {card:active,link:await outgoing()};
  }
  await p.goto(route);
  await boot();
  const unsigned=await atlas();
  assert(!unsigned.signed && unsigned.id.startsWith('guest-'));
  report.id=report.guestId=unsigned.id;
  return {p,act,button,read,atlas,incoming,outgoing,generate,offer,adopt,snap,report};
}

try {
  // Fail before starting a browser when the offline proof cannot be checked.
  const {displaySHA256}=await bindLetterBundle(result.build);
  const a=await city(1,entry+'#city/roads');
  await a.p.locator('#city-tabs [data-do="to-roads"][aria-current]').waitFor();
  await a.act('to-evolve');
  await a.generate('local');
  await a.generate('local');
  const upstream=await a.offer();
  assert.equal(upstream.card.origin,null);
  const b=await city(2,upstream.link);
  await b.act('visit');
  await b.act('use-hint');
  const first=await b.generate('peer',upstream.card);
  const second=await b.generate('local',upstream.card);
  assert.equal(second.parent,first.hash);
  assert(second.evolution && second.evolution.hash[1]===first.hash);
  assert.equal((await b.read()).inheritedAt,1);
  const branch=await b.offer();
  const trace={letter:upstream.card.digest,parent:first.hash,child:second.hash};
  assert.deepEqual(branch.card.origin,trace);
  const c=await city(3,branch.link);
  assert.equal(new Set(result.cities.map(r=>r.guestId)).size,3);
  assert.equal(new Set(result.cities.map(r=>r.id)).size,3);
  await c.act('visit');
  const received=(await c.atlas()).visits[0];
  assert.equal(received.id,b.report.id);
  assert.deepEqual(received.origin,trace);
  assert.deepEqual(received.hint,branch.card.hint);
  assert.equal((await c.read()).generation,0);
  assert.equal((await c.atlas()).active,null);
  assert.equal((await c.atlas()).signed,false);
  assert.equal((await c.p.locator('#city-roads').innerText()).includes('両方の順序での短縮は確認できていません'),
    received.trial.faster===false);
  await c.snap('arrival');
  const originalBook=await c.atlas(), originalUpdater=await c.read();
  const ancestor=c.p.locator('#city-ancestor');
  await ancestor.fill(branch.link);
  await c.act('check-lineage',true);
  await ancestor.fill(upstream.link);
  await c.act('check-lineage');
  const lineage=c.p.locator('#city-lineage');
  assert((await lineage.innerText()).includes(upstream.card.name));
  assert((await lineage.innerText()).includes(first.width+' 件 → '+second.width+' 件'));
  assert((await lineage.innerText()).includes('2通の署名を確認しました'));
  assert.equal(await lineage.locator('textarea').count(),0);
  assert.deepEqual(await c.atlas(),originalBook);
  assert.deepEqual(await c.read(),originalUpdater);
  c.report.verifiedPair={...trace,parentWidth:first.width,childWidth:second.width};
  await c.snap('verified-source');
  await c.p.setViewportSize({width:320,height:690});
  await lineage.scrollIntoViewIfNeeded();
  assert.equal(await c.p.locator('#city-roads').evaluate(el=>el.scrollWidth-el.clientWidth),0);
  await c.snap('verified-narrow');
  await c.p.setViewportSize({width:1320,height:840});
  await c.act('test-letter');
  await c.adopt();
  const response=await c.outgoing();
  assert.equal((await c.atlas()).peers[0].id,b.report.id);
  await b.incoming(response);
  assert.equal((await b.atlas()).peers[0].id,(await c.atlas()).id);
  await b.act('home');
  await c.act('withdraw');
  const closed=await c.outgoing();
  await b.incoming(closed);
  assert.equal((await b.atlas()).peers.length,0);
  assert.equal((await c.atlas()).peers.length,0);
  await c.act('peer-'+b.report.id);
  await c.act('use-hint');
  await c.act('hint');
  const decision=await c.read();
  assert.equal(decision.training.from.digest,branch.card.digest);
  assert.equal(decision.generation,0);
  assert(decision.training.candidates.some(x=>x.source==='peer'));
  c.report.winner=decision.proposal?.source;
  await a.act('withdraw');
  const retired=await a.outgoing();
  await b.incoming(retired);
  assert.equal((await b.atlas()).retired,true);
  assert.equal((await b.atlas()).outgoing,null);
  assert.equal((await b.read()).generation,2,'the original owner cannot revert a local adoption');
  await b.incoming(upstream.link,true);
  await b.act('withdraw');
  const cancelled=await b.outgoing();
  await c.incoming(cancelled);
  result.exchange=await checkExchange(result.build,[upstream.link,branch.link,response,retired,cancelled,closed]);
  assert.equal(result.exchange.displaySHA256,displaySHA256);
  const final=await c.read();
  if(c.report.winner==='peer') assert(final.training.retired && !final.proposal);
  else assert.deepEqual(final.proposal,decision.proposal);
  await c.incoming(branch.link,true);
  await b.act('to-evolve');
  for(const n of [1,0]) { await b.act('rollback'); assert.equal((await b.read()).generation,n); }
  assert.equal((await b.read()).from,null);
  assert.deepEqual(result.errors,[]);
  assert.equal(result.blocked,0);
  result.passed=true;
} catch (e) {
  result.error=e.message;
  process.exitCode=1;
} finally {
  for (const browser of browsers.values()) await browser.close();
  console.log(JSON.stringify(result));
}
