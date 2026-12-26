import test from 'node:test';
import assert from 'node:assert/strict';
import { bindRuntime } from '../site/runtime-pair.mjs';

function fixture(pages = 1, max = 4) {
  const part = () => ({ memory:new WebAssembly.Memory({initial:pages,maximum:max}) });
  const kernel = part(), supervisor = part();
  const units_live = () => new Uint8Array(kernel.memory.buffer)[100];
  const launcher_unit = () => new Uint8Array(supervisor.memory.buffer)[101];
  new Uint8Array(kernel.memory.buffer)[100] = 8;
  new Uint8Array(supervisor.memory.buffer)[101] = 17;
  return {kernel:{...kernel,units_live},supervisor:{...supervisor,launcher_unit,
    boot_operable:() => true, boot_failed:() => false}};
}

test('only one exchange can publish, including while the target is preparing', async () => {
  const start = fixture(), next = fixture();
  let active = start.kernel, ready;
  const prepare = () => new Promise(resolve => { ready=resolve; });
  const {handoff,supervisor} = bindRuntime(start,prepare,k => { active=k; });
  const launcher = supervisor.launcher_unit;
  await assert.rejects(handoff('restore',0));
  await assert.rejects(handoff('replace',false));
  const switching = handoff('replace',0);
  await assert.rejects(handoff('replace',0));
  new Uint8Array(supervisor.memory.buffer)[101]=18;
  ready(next);
  assert.equal((await switching).generation,1);
  assert.equal(launcher(),18);
  assert.equal(active,next.kernel);
  assert.equal(start.kernel.units_live(),0);
  assert.equal(start.supervisor.launcher_unit(),0);
  await assert.rejects(handoff('restore',0));
  await assert.rejects(handoff('replace',1));
  next.kernel.memory.grow(1);
  new Uint8Array(next.kernel.memory.buffer)[100]=9;
  new Uint8Array(supervisor.memory.buffer)[101]=19;
  assert.equal((await handoff('restore',1)).generation,2);
  assert.equal(active,start.kernel);
  assert.equal(active.memory.buffer.byteLength,2*65536);
  assert.equal(active.units_live(),9);
  assert.equal(launcher(),19);
  assert.equal(next.kernel.units_live(),0);
  await assert.rejects(handoff('restore',2));
});

test('unavailable, aliased or incompatible destinations leave both owners intact', async () => {
  const start = fixture(2), small = fixture(1,1), bad = fixture(2);
  bad.supervisor.boot_operable = () => false;
  const candidates = [null,start,small,bad,fixture(2)];
  let publications=0;
  const {handoff,supervisor} = bindRuntime(start,async () => {
    const next = candidates.shift();
    if (!next) throw Error('failed preparation');
    return next;
  }, () => publications++);
  for (let n=0;n<4;n++) {
    await assert.rejects(handoff('replace',0));
    assert.equal(publications,0);
    assert.equal(supervisor.memory,start.supervisor.memory);
    assert.equal(supervisor.launcher_unit(),17);
    assert.equal(start.kernel.units_live(),8);
  }
  assert.equal(bad.kernel.units_live(),0);
  assert.equal(bad.supervisor.launcher_unit(),0);
  await handoff('replace',0);
  assert.equal(publications,1);
});

import { checkCodeChange } from '../site/runtime-variant.mjs';

// (module (func (result i32) i32.const 1))
const original = Uint8Array.of(0,97,115,109,1,0,0,0, 1,5,1,96,0,1,127, 3,2,1,0, 10,6,1,4,0,65,1,11);

test('a second code section is required and the other sections are immutable', () => {
  const candidate = original.slice();
  candidate[candidate.length-2] = 2;
  assert(WebAssembly.validate(original) && WebAssembly.validate(candidate));
  checkCodeChange(original,candidate);
  assert.throws(() => checkCodeChange(original,original));
  for (let i=0; i<19; i++) {
    const altered = candidate.slice();
    altered[i] ^= 1;
    assert.throws(() => checkCodeChange(original,altered));
  }
  for (const invalid of [candidate.slice(0,-1), [...candidate,0,0], [...candidate,1,128],
    [...candidate, ...candidate.slice(19)], [...candidate.slice(0,19),8,1,0,...candidate.slice(19)]])
    assert.throws(() => checkCodeChange(original,new Uint8Array(invalid)));
});

function replicas() {
  const original = fixture(), candidate = fixture(), spare = fixture();
  let active = original.kernel;
  const attempts = [];
  for (const [i,pair] of [original,candidate,spare].entries()) {
    const view = () => new Uint8Array(pair.supervisor.memory.buffer);
    pair.supervisor.app_name_input = () => 200;
    pair.supervisor.app_launch = () => view()[200];
    pair.supervisor.ipc_page_input = () => 256;
    pair.supervisor.ipc_page_size = () => 64;
    pair.supervisor.ipc_adopted_reply = () => 3;
    pair.supervisor.consume_reply = (pid,id) => {
      attempts.push([i,pid,id]);
      if (view()[1000] >= id) return false;
      view()[1000] = id;
      return true;
    };
    pair.kernel.take = () => ++new Uint8Array(pair.kernel.memory.buffer)[400];
  }
  const runtime = bindRuntime(original, async () => candidate, api => {active = api;},
    { kernel:{from:'initial',to:'candidate'} }, {boot:'one',prepare:async () => spare});
  return {original,candidate,spare,active:()=>active,attempts,...runtime};
}

test('a trap, a wrong result or a failed probe promotes the standby once, and an unhealthy standby stops dispatch',async ()=>{
  const run = replicas();
  const consume = run.supervisor.consume_reply;
  const saved = run.candidate.supervisor.consume_reply;
  run.candidate.supervisor.consume_reply = (pid,id) => {
    const accepted = saved(pid,id);
    if (id === 2) {
      new Uint8Array(run.candidate.supervisor.memory.buffer)[101] = 0;
      throw new WebAssembly.RuntimeError('fault after commit');
    }
    return accepted;
  };
  const first = await run.handoff('replace',0);
  assert(first.continuity.mirrored && !first.continuity.blocked);
  assert.equal(run.original.kernel.units_live(),0);
  assert.equal(run.original.supervisor.launcher_unit(),0);
  assert.equal(run.active().take(),1);
  assert(consume(8,1));
  assert(consume(8,2));
  assert.deepEqual(run.attempts, [[2,8,1],[1,8,1],[2,8,2],[1,8,2]]);
  const state = run.continuity();
  assert.equal(state.generation,2);
  assert(!state.mirrored && !state.blocked && !state.acceptance_eligible && !state.release_proof);
  assert.equal(state.lastRecovery.reason,'execution_failed');
  assert.equal(state.lastRecovery.operation,'consume_reply');
  assert.equal(state.sequence,3);
  assert.equal(state.sequence,state.matched + state.recovered);
  assert.equal(run.active(),run.spare.kernel);
  assert.equal(run.active().take(),2);
  assert.equal(run.candidate.kernel.units_live(),0);
  assert.equal(run.supervisor.launcher_unit(),17);
  assert(!consume(8,2));
  assert(consume(8,3));
  await assert.rejects(run.handoff('restore',1));
  state.lastRecovery.reason = 'changed elsewhere';
  assert.equal(run.continuity().lastRecovery.reason,'execution_failed');
  for (const reason of ['result_mismatch','state_mismatch']) {
    const run = replicas();
    await run.handoff('replace',0);
    assert.equal(run.active().take(),1);
    if (reason === 'result_mismatch') run.candidate.kernel.take = () => 33;
    else new Uint8Array(run.candidate.kernel.memory.buffer)[100] = 50;
    assert.equal(run.active().take(),2);
    assert.equal(run.continuity().lastRecovery.reason,reason);
    assert.equal(run.active().units_live(),8);
    assert.equal(run.active().take(),3);
  }
  {
    const run = replicas();
    await run.handoff('replace',0);
    run.spare.supervisor.boot_failed = () => true;
    assert.throws(() => run.supervisor.consume_reply(8,1));
    assert.deepEqual(run.attempts,[[2,8,1]]);
    assert(run.continuity().blocked);
    assert.equal(run.continuity().recovered,0);
    assert.throws(() => run.active().take());
    await assert.rejects(run.handoff('restore',1));
    assert.equal(run.spare.kernel.units_live(),0);
  }
});

test('normal restore reads the synchronized state and retires both old copies', async () => {
  const run = replicas();
  await run.handoff('replace',0);
  assert(run.supervisor.consume_reply(8,1));
  assert.equal(run.active().take(),1);
  new Uint8Array(run.candidate.supervisor.memory.buffer)[1000] = 0;
  const back = await run.handoff('restore',1);
  assert.equal(back.generation,2);
  assert.equal(back.continuity.matched,2);
  assert.equal(back.continuity.recovered,0);
  assert.equal(run.active(),run.original.kernel);
  assert.equal(run.active().take(),2);
  assert(!run.supervisor.consume_reply(8,1));
  assert.equal(run.candidate.kernel.units_live(),0);
  assert.equal(run.spare.kernel.units_live(),0);
  assert.equal(run.spare.supervisor.launcher_unit(),0);
});

test('a failed selection keeps both owners and does not publish or count provisional calls',async()=>{
  const start=fixture(),current=fixture(),standby=fixture(),ids={from:'a',to:'b',standby:'a'};
  let kernel;
  const runtime=bindRuntime(start,null,k=>{kernel=k;},null,{research:true,boot:'a'});
  const actions=[];
  runtime.observe(({detail})=>actions.push(detail.generation));
  await runtime.advance(0,current,standby,ids);
  const active=runtime.supervisor.memory;
  const before=runtime.continuity();
  const candidate=fixture(),backup=fixture();
  await assert.rejects(runtime.advance(1,candidate,backup,ids,receipt=>{
    assert.equal(receipt.generation,2);
    throw Error('quota');
  }),/quota/);
  assert.deepEqual(runtime.continuity(),before);
  assert.equal(runtime.supervisor.memory,active);
  assert.equal(candidate.kernel.units_live(),0);
  assert.equal(backup.supervisor.launcher_unit(),0);
  assert.equal(kernel.units_live(),8);
  const broken=fixture();
  let calls=0;
  broken.supervisor.boot_operable=()=>{if(++calls===2)throw Error('staged');return true;};
  let selected=false;
  await assert.rejects(runtime.advance(1,broken,fixture(),ids,()=>{selected=true;}),/staged/);
  assert(!selected);
  assert.deepEqual(actions,[1]);
  assert.equal(runtime.supervisor.memory,active);
  assert.equal(runtime.continuity().generation,1);
  current.supervisor.launcher_unit=()=>0;
  assert.equal(runtime.supervisor.launcher_unit(),17);
  assert.equal(runtime.supervisor.memory,standby.supervisor.memory);
  assert.equal(runtime.continuity().recovered,1);
  await Promise.resolve();
  assert.deepEqual(actions,[1,2]);
});
