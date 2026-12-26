import assert from 'node:assert/strict';
import test from 'node:test';
import {bundledPlan,readPlan} from '../site/city/recovery-plan.mjs';
import {assemble,encode} from '../site/city/recovery-machine.mjs';
import {evolve,epochLimit} from '../site/city/recovery-method.mjs';
import {study,verifiedMachine} from '../site/city/recovery-study.mjs';
import {checkCircuit} from '../site/city/recovery-search.mjs';
import * as adopted from '../site/city/recovery-adopted.mjs';

const {plan,allocation}=await bundledPlan();
const build='a'.repeat(64);
const made=await study({epochs:3,allocation});
const [one,two,three]=made.result.history;
const receipt=(n,hash)=>JSON.stringify(['search-v1',build,n,hash]);

test('a method is bound to its build and parent, and no forged state, program or device score is used',async ()=>{
  const choice=await readPlan(receipt(2,three.parentHash),build);
  assert.equal(choice.machine.xors,30);
  assert.equal(choice.machine.peak,27);
  assert.equal(choice.method.method,two.method);
  assert.deepEqual(choice.method.history,[one,two]);
  await assert.rejects(readPlan(receipt(3,made.hash),'b'.repeat(64)));
  for(const s of [receipt(1,made.hash),receipt(0,made.hash),receipt(epochLimit+1,made.hash),
    receipt(1.5,made.hash),receipt(2,'x'),JSON.stringify(['search-v1',build,3,made.hash,[]])])
    await assert.rejects(readPlan(s,build));
  await assert.rejects(evolve({epochs:1,allocation:'08010z'}));
  await assert.rejects(evolve({epochs:2,allocation,resume:{epochs:1,hash:made.hash}}));
  for(const bad of [[2,2],[1,3],[1,2,1,2],[1,2,3,4,7,8,15,16],[1,2]]) {
    assert.throws(()=>checkCircuit(plan.rows,bad));
  }
  assert.throws(()=>assemble(plan.code,allocation));
  assert.throws(()=>assemble(made.result.code,'080801'));
  assert.throws(()=>encode({},Array(8).fill(0n)));
  assert.throws(()=>verifiedMachine({...made.result,method:one.method}));
  assert.throws(()=>verifiedMachine({...made.result,code:made.result.code.slice(2)}));
  let calls=0;
  const ranker={rank(f,w) {
    calls++;
    const values=new Int32Array(f.length*w.length/64);
    let j=0;
    for(let p=0;p<w.length;p+=8) for(let t=0;t<f.length;t+=8) {
      for(let i=0;i<8;i++) values[j]+=w[p+i]*f[t+i];
      j++;
    }
    return values;
  }};
  const v=await evolve({epochs:2,allocation,resume:{epochs:1,hash:two.parentHash},ranker});
  assert.equal(v.hash,three.parentHash);
  assert(calls>0);
  assert.equal(v.stats.dispatches,calls);
  assert(v.stats.gpuScores>0 && v.stats.gpuScores<v.stats.scores);
  // Even the last discarded row must agree with regenerated Wasm.
  await assert.rejects(evolve({epochs:1,allocation,ranker:{rank(f,w) {
    const values=ranker.rank(f,w);
    values[values.length-1]^=1;
    return values;
  }}}));
});
