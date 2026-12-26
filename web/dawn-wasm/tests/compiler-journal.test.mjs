import test from 'node:test';
import assert from 'node:assert/strict';
import {activeRows,checksum,initial,keyFor,lastId,openJournal,skipped,validate}
  from '../site/compiler/journal.mjs';

// Journal mechanics use deterministic cost observations.
const digest=n=>n.toString(16).padStart(64,'0');
const root=digest(0), build=digest(101);
const trial=(i)=>{
  const score=(id,n)=>{
    const t={boot:1,work:4};
    return {id,bytes:n+50,steps:n+50,totals:{kernel:n,orchestrator:50},reasons:[],
      times:[Array(5).fill(t),Array(5).fill(t)],samples:[t,t]};
  };
  const base=score(i?digest(3*i):root,50-i*3);
  const candidates=['calls','size','mixed'].map((mode,num)=>({
    ...score(digest(3*i+num+1),base.totals.kernel-num-1),parent:base.id,mode,delta:num+1,
    profile:[{calls:1,total:20,gain:num+1}],patch:[{name:'kernel'}],changes:[[]]}));
  return {base,candidates,winner:candidates[2].id,skipped:[],workload:768,started:6,replies:1,
    memory:[1,1],schema:'kagiroi.dawn.optimizer.v1',role:'diagnostic_fallback',
    acceptance_eligible:false,release_proof:false,direct_merge:false};
};
async function entry(n) {
  const evidence=trial(n);
  return {at:1+n,evidence,digest:await checksum(evidence)};
}
const boot='00000000-0000-4000-8000-000000000000';
const receipt=(index)=>({boot,from:digest(index*3),to:digest(index*3+3),standby:digest(index*3),
  generation:index+1,sequence:(index+1)*2,matched:(index+1)*2,units:8,launcher:1,pauseMs:.25});
function store() {
  let raw=null;
  return {getItem(k){assert.equal(k,keyFor(root,build));return raw;},
    setItem(k,v){assert.equal(k,keyFor(root,build));assert(v.length<=this.limit);raw=v;},limit:Infinity,
    read(){return JSON.parse(raw);},write(v){raw=JSON.stringify(v);}};
}
async function fixture(count=1) {
  const storage=store(),log=await openJournal(storage,root,build);
  for(let i=0;i<count;i++) {
    log.prepare('test',await entry(i));
    log.finish(receipt(i));
  }
  return {storage,log};
}

test('reject malformed boot and inventory digests before reading storage',async()=>{
  const key=keyFor(root,build);
  assert.notEqual(key,keyFor(build,root));
  assert.notEqual(key,keyFor(root,digest(102)));
  assert.notEqual(key,keyFor(digest(1),build));
  let reads=0;
  const storage={getItem(){reads++;return null;}};
  for(const bad of [undefined,null,'',build.slice(1),build+'0',build+'\n','A'.repeat(64),[build]]) {
    for(const pair of [[root,bad],[bad,build]]) {
      assert.throws(()=>keyFor(...pair));
      assert.throws(()=>initial(...pair));
      await assert.rejects(openJournal(storage,...pair));
      await assert.rejects(validate(initial(root,build),...pair));
    }
  }
  assert.equal(reads,0);
});

test('same boot pair in a new build starts independently and leaves every older slot intact',async()=>{
  const previous=digest(99), key=keyFor(root,build), old=keyFor(root,previous);
  const legacy='kagiroi.dawn.compiler.v1.'+root;
  // Even rejected visits are part of the replay. No old invitation may be
  // parsed while opening a different distribution.
  const prior=(version,signature)=>JSON.stringify({
    schema:'kagiroi.dawn.compiler_journal.'+version,root,pending:null,
    rows:[{state:'rejected',evidence:{visiting:{token:'opaque.'+'x'.repeat(signature)}}}]});
  const legacyValue=prior('v1',86), oldValue=prior('v2',6170);
  const values=new Map([[legacy,legacyValue],[old,oldValue]]);
  const storage={
    getItem(k){assert.equal(k,key);return values.get(k)??null;},
    setItem(k,v){assert.equal(k,key);values.set(k,v);}
  };
  const current=await openJournal(storage,root,build);
  assert.deepEqual(current.snapshot,initial(root,build));
  assert(!values.has(key));
  current.prepare('test',await entry(0));
  current.finish(receipt(0));
  const again=await openJournal(storage,root,build);
  assert.equal(lastId(again.snapshot),digest(3));
  assert.equal(again.snapshot.build,build);
  assert.equal(values.get(legacy),legacyValue);
  assert.equal(values.get(old),oldValue);
});

test('an unreadable or transplanted current record never resets or falls back',async()=>{
  const {storage}=await fixture();
  const good=storage.read(), prior=digest(102);
  for(const raw of ['','{',JSON.stringify({...good,build:prior}),JSON.stringify({...good,build:undefined}),
    JSON.stringify({...good,schema:'kagiroi.dawn.compiler_journal.v1',build:undefined}),
    JSON.stringify({...good,root:digest(1)})]) {
    const reads=[];
    let writes=0;
    const values={getItem(key){reads.push(key);return key===keyFor(root,build)?raw:JSON.stringify(good);},
      setItem(){writes++;}};
    await assert.rejects(openJournal(values,root,build));
    assert.deepEqual(reads,[keyFor(root,build)]);
    assert.equal(writes,0);
  }
});

test('an intervening change while a journal digest is checked cancels the open',async()=>{
  const {storage}=await fixture();
  const opening=openJournal(storage,root,build);
  storage.write(initial(root,build));
  await assert.rejects(opening);
  assert.deepEqual(storage.read(),initial(root,build));
});

test('the selector is immutable and keeps room for a return at the storage limit',async()=>{
  const {storage,log}=await fixture(2);
  const prior=log.snapshot;
  assert.throws(()=>prior.rows[0].evidence.candidates.reverse());
  storage.limit=storage.getItem(keyFor(root,build)).length;
  assert.throws(()=>log.prepare('withdraw'));
  assert.equal(log.snapshot,prior);
  log.recover({boot,from:digest(6),to:digest(3),generation:3,sequence:5,
    reason:'execution_failed',operation:'consume_reply',part:'supervisor',pauseMs:1,compareMs:.3});
  const reopened=await openJournal(storage,root,build);
  assert.equal(lastId(reopened.snapshot),digest(3));
  assert.deepEqual(skipped(reopened.snapshot),[1,2,4,5,6].map(digest));
  assert.equal(prior.rows[1].state,'selected');
  assert.equal(reopened.snapshot.rows[1].returned.reason,'automatic');
});

test('an interruption or another writer never replaces the last committed ancestor',async ()=>{
  for (const action of ['test','start','withdraw']) {
    const {log,storage}=await fixture(2);
    log.prepare(action,action==='test'?await entry(2):undefined);
    const recovered=await openJournal(storage,root,build);
    assert.equal(lastId(recovered.snapshot),digest(action==='start'?3:6));
    assert.equal(recovered.snapshot.pending,null);
    if (action==='test') {
      assert.equal(recovered.snapshot.rows[2].state,'interrupted');
      assert(skipped(recovered.snapshot).includes(digest(9)));
    }
    assert.deepEqual((await openJournal(storage,root,build)).snapshot,recovered.snapshot);
  }
  const {storage,log}=await fixture();
  storage.write(initial(root,build));
  assert.throws(()=>log.prepare('start'));
  assert.deepEqual(storage.read(),initial(root,build));
  const copy=await fixture();
  copy.log.prepare('withdraw');
  copy.storage.write(initial(root,build));
  assert.throws(()=>copy.log.finish(receipt(0)));
  assert.equal(copy.storage.read().pending,null);
  assert.equal(activeRows(copy.log.snapshot).length,1);
});

test('a failed handoff retains the previous selection across restarts',async()=>{
  for(const action of ['test','start','withdraw']) {
    const {log,storage}=await fixture(2);
    log.prepare(action,action==='test'?await entry(2):undefined);
    log.fail();
    const {snapshot}=await openJournal(storage,root,build);
    assert.equal(snapshot.pending,null);
    assert.equal(lastId(snapshot),digest(action==='start'?3:6));
    assert.equal(snapshot.rows.at(-1).state,{test:'failed',start:'returned',withdraw:'selected'}[action]);
    if(action==='start') assert.equal(snapshot.rows.at(-1).returned.reason,'startup');
    if(action==='test') assert(skipped(snapshot).includes(digest(9)));
  }
});

test('receipt swaps, forked parents, altered histories and hidden extra fields are refused',async()=>{
  const {storage}=await fixture(3);
  await validate(storage.read(),root,build);
  for(const change of [
    r=>{r.receipt.from=digest(1);},
    r=>{r.receipt.standby=digest(5);},
    r=>{r.receipt.matched=1;},
    r=>{r.receipt.units=0;},
    r=>{r.receipt.note='private';},
    r=>{r.receipt.sequence=1;},
    r=>{r.evidence.base.id=digest(1);},
    r=>{r.evidence.skipped=[digest(3)];},
    r=>{r.evidence.candidates[1].id=digest(2);},
    r=>{r.evidence.base.times[0][2].text='draft';},
    r=>{r.evidence.candidates[0].samples[0].work=9000;},
    r=>{r.state='pending';},
    r=>{r.state='returned';}
  ]) {
    const state=storage.read();
    const r=state.rows[1];
    change(r);
    r.digest=await checksum(r.evidence);
    await assert.rejects(validate(state,root,build));
  }
  const broken=storage.read();
  broken.rows[1].digest=broken.rows[0].digest;
  await assert.rejects(validate(broken,root,build));
  const repeated=storage.read();
  const row=structuredClone(repeated.rows.at(-1));
  repeated.rows.push(row);
  await assert.rejects(validate(repeated,root,build));
});
