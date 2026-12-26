import test from 'node:test';
import assert from 'node:assert/strict';
import {decode,join,readModule,rewrite,same,sized,u32} from '../site/compiler/code.mjs';
import {emit,survey} from '../site/compiler/discover.mjs';
import {inspect} from '../site/compiler/proof.mjs';
import {counter,meters,operations} from '../site/compiler/profile.mjs';
import {difference,identity,replayStep} from '../site/compiler/race.mjs';
import {decide,reproduce} from '../site/compiler/evidence.mjs';

const constant = [0x41,0xf9,0xc0,0x80,0xb4,0x07];
const expression = [0x20,0,...constant,0x6a];
const section = (id,bytes) => join([id],sized(bytes));

function program(sequence,params=1) {
  return join([0,97,115,109,1,0,0,0],
    section(1,[1,0x60,...u32(params),...Array(params).fill(0x7f),1,0x7f]),
    section(3,[1,0]),section(6,[1,0x7f,1,0x41,0,0x0b]),
    section(7,[1,3,114,117,110,0,0]),section(10,[1,...sized([0,...sequence,0x0b])]));
}

const repeated = expr=>[...expr,0x1a,...expr,0x1a,...expr,0x1a,...expr];
const start = program(repeated(expression));
const instance = bytes=>new WebAssembly.Instance(
  bytes instanceof WebAssembly.Module ? bytes : new WebAssembly.Module(bytes)).exports;

function exactOffer(source,kind='entry',width=expression.length) {
  const mod=readModule(source);
  return survey(mod).offers.find(o=>o.kind===kind && o.width===width);
}

test('two independent readers agree on the replacement and on the cost at a real Wasm call',()=>{
  const original=readModule(start);
  const counters=meters(original,survey(original).offers);
  const trace=instance(counters.module);
  const root=instance(counter(original));
  for(const value of [0,1,-1,0x7fffffff,0x80000000]) assert.equal(trace.run(value),root.run(value));
  assert.equal(operations(root),5*(3*4+3));
  for(const pick of counters.sample(trace)) {
    const {gain,calls,total,...offer}=pick;
    assert.equal(calls,5);
    assert.equal(total,20);
    const candidate=emit(original,[offer]);
    assert.deepEqual(inspect(start,candidate),[offer]);
    const timed=instance(counter(readModule(candidate)));
    const stock=instance(start);
    for(const value of [0,1,-1,0x7fffffff,0x80000000]) assert.equal(stock.run(value),timed.run(value));
    assert.equal(operations(root)-operations(timed),gain);
  }
  const large=program(repeated(expression),129);
  const row=exactOffer(large);
  assert(row && row.saved>0);
  const next=emit(readModule(large),[row]);
  assert.deepEqual(inspect(large,next),[row]);
  assert.equal(instance(large).run(42),instance(next).run(42));
});

test('an unsound capture is not offered, and the second reader refuses it when forged',()=>{
  for(const middle of [[0x02,0x40,0x0b],[0x41,7,0x21,0],[0x41,5,0x22,0,0x1a]]) {
    const input=program([...expression,0x1a,...middle,...expression]);
    assert.equal(exactOffer(input,'block'),undefined);
    const fake=exactOffer(start,'block');
    fake.at=[1,2+expression.length+middle.length];
    fake.saved=expression.length-6;
    const altered=emit(readModule(input),[fake]);
    assert(WebAssembly.validate(altered));
    assert.throws(()=>inspect(input,altered));
  }
  // An assignment outside a captured block is fine, but any assignment
  // anywhere in the function rules out lifting its reads to the entry.
  const mutable=program([0x41,9,0x21,0,...repeated(expression)]);
  assert.equal(exactOffer(mutable),undefined);
  assert(exactOffer(mutable,'block'));
  const fake=exactOffer(start);
  fake.at=fake.at.map(n=>n+4);
  assert.throws(()=>inspect(mutable,emit(readModule(mutable),[fake])));
  for (const op of [0x6d,0x6e,0x6f,0x70]) {
    const expr=[...expression.slice(0,-1),op];
    const input=program(repeated(expr));
    assert.equal(exactOffer(input),undefined);
    const changed=emit(readModule(input),[exactOffer(start)]);
    assert.throws(()=>inspect(input,changed));
  }
  // A typed select after valid expressions invalidates the whole body.
  const variant=program([...repeated(expression),0x41,1,0x41,0,0x1c,1,0x7f]);
  assert.equal(survey(readModule(variant)).scanned,0);
  for(const invalid of [start.slice(0,-1),join(start,[0x0a,0]),new Uint8Array(524289)])
    assert.throws(()=>readModule(invalid));
  const e=expression,drop=[...e,0x1a],write=[0x41,7,0x21,0];
  for (const body of [
    [0x20,0,0x04,0x7f,...e,0x05,...e,0x0b],
    [0x02,0x40,0x20,0,0x0d,0,...drop,0x0b,...e],
    [0x20,0,0x04,0x40,...drop,0x0b,...e],
    [...drop,0x20,0,0x04,0x40,...write,0x0b,...e],
    [...drop,0x03,0x40,...drop,...write,0x20,0,0x0d,0,0x0b,0x20,0],
    [...drop,0x02,0x40,0x41,1,0x22,0,0x1a,0x0b,...e],
  ]) {
    const input=program(body),module=readModule(input),fn=decode(module.bodies[0]);
    assert(!survey(module,true).offers.some(o=>o.kind==='branch' && o.width===e.length));
    const at=fn.ops.map(x=>x.start).filter(i=>same(fn.bytes.subarray(i,i+e.length),e));
    assert.equal(at.length,2);
    const forged=emit(module,[{...exactOffer(start,'block'),kind:'branch',at,saved:e.length-6}]);
    assert(WebAssembly.validate(forged));
    assert.throws(()=>inspect(input,forged,true));
  }
  {
    const e=[0x20,1,...constant,0x6a],init=[0x20,0,0x21,1];
    for (const [before,after] of [
      [[...init], [0x41,0,0x21,1]],
      [[0x20,0,0x04,0x40,...init], [0x0b]],
      [[0x03,0x40,...init], [0x0b]]
    ]) {
      const body=program([...before,...repeated(e),0x1a,...after,0x20,0],2);
      const original=readModule(body);
      assert(!survey(original,'lift').offers.some(o=>o.kind==='lift' && o.width===e.length));
      const pick=survey(original).offers.find(o=>o.kind==='block' && o.width===e.length);
      const bad=emit(original,[{...pick,kind:'lift',point:before.length+1,saved:pick.saved-2}]);
      assert(WebAssembly.validate(bad));
      assert.throws(()=>inspect(body,bad,'lift'));
    }
  }
});

test('reconstruction rejects an equivalent-looking edit to an immediate, a layout edit and a repeated edit',async()=>{
  const original=readModule(start), offer=exactOffer(start);
  const next=emit(original,[offer]);
  assert(same(start,rewrite(original,new Map())));
  assert.throws(()=>emit(original,[offer,offer]));
  const immediate=next.slice();
  immediate[immediate.indexOf(0xf9)]^=1;
  assert(WebAssembly.validate(immediate));
  assert.throws(()=>inspect(start,immediate));
  const different=join(next,[0,2,1,97]);
  assert(WebAssembly.validate(different));
  assert.throws(()=>inspect(start,different));
  const before={kernel:start,orchestrator:start}, after={...before,kernel:next};
  const record={parent:await identity(before),id:await identity(after),
    changes:[['kernel',offer.index,offer.kind,offer.width,offer.at]]};
  assert.deepEqual(await replayStep(before,record),after);
  await assert.rejects(replayStep(before,{...record,id:record.parent}));
  await assert.rejects(replayStep(after,record));
  const shifted=structuredClone(record);
  shifted.changes[0][4][0]++;
  await assert.rejects(replayStep(before,shifted));
  assert.equal(decode(original.bodies[0]).locals.length,1);
  assert.equal(difference(before,after)[0].local,1);
});

test('both timing orders veto the larger saving, and replay checks the losing programs too',async()=>{
  const source={kernel:start,orchestrator:start};
  const row=(id,bytes,totals,bad=false)=> {
    const samples=[{boot:1,work:10},{boot:1,work:bad?11.51:11.5}];
    return {id,bytes,totals,steps:totals.kernel+totals.orchestrator,
      samples,times:samples.map(s=>Array.from({length:5},()=>({...s}))),reasons:bad?['work-1']:[]};
  };
  const base=row(await identity(source),start.length*2,{kernel:100,orchestrator:100});
  base.samples[1].work=10;
  base.times[1].forEach(t=>t.work=10);
  const block=emit(readModule(start),[exactOffer(start,'block')]);
  const cases=[{...source,kernel:block},{kernel:block,orchestrator:block},{...source,orchestrator:block}];
  const candidates=await Promise.all(cases.map(async(pair,i)=>{
    const patch=difference(source,pair);
    const totals={kernel:100,orchestrator:100};
    const profile=patch.map(p=>{totals[p.name]-=5;return {gain:5,calls:1,total:4};});
    const changes=patch.map(p=>[p.name,p.index,p.kind,p.width,p.at]);
    return {...row(await identity(pair),pair.kernel.length+pair.orchestrator.length,totals,i===1),
      parent:base.id,patch,profile,changes,delta:5*patch.length,mode:['calls','size','mixed'][i]};
  }));
  const report={base,candidates,winner:candidates[0].id,workload:768,started:6,replies:14,
    memory:[1,2],schema:'kagiroi.dawn.optimizer.v1',role:'diagnostic_fallback',
    acceptance_eligible:false,release_proof:false,direct_merge:false};
  assert.equal(decide(report),candidates[0]);
  assert.deepEqual(await reproduce(source,report),cases[0]);
  const cross=structuredClone(report);
  // A net saving of ten instructions hides a cost of two in the supervisor.
  const bigger=cross.candidates[1];
  bigger.profile[0].gain=12;
  bigger.profile[1].gain=-2;
  bigger.totals={kernel:88,orchestrator:102};
  assert.throws(()=>decide(cross));
  bigger.reasons=['orchestrator','expression','work-1'];
  assert.equal(decide(cross),cross.candidates[0]);
  for (const mutate of [
    r=>r.winner=r.candidates[1].id, r=>r.candidates.pop(),r=>r.candidates.reverse(),
    r=>r.candidates[1].reasons=[],r=>r.candidates[1].times[1].pop(),r=>r.base.steps--,
    r=>r.candidates[2].changes[0][4].pop(),r=>r.candidates[2].patch[0].expression='00',
    r=>r.candidates[0].profile[0].gain++,r=>r.base.samples[0].work=NaN,r=>r.direct_merge=true
  ]) {
    const changed=structuredClone(report);
    mutate(changed);
    await assert.rejects(reproduce(source,changed),mutate.toString());
  }
});
