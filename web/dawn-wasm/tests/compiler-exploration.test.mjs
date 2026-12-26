import assert from 'node:assert/strict';
import {test} from 'node:test';
import {runHeader,replay,sha256} from '../local/exploration.mjs';
import {nearby,verified} from '../local/frontier.mjs';

const key='a'.repeat(64);
const pack={build:key,root:'c'.repeat(64)};
const header=runHeader(pack,'space-5',3,2);
test('recomputed IDs, foreign builds and self-granted roles are refused, and nothing outside the store is read',async ()=>{
  const report={...header,events:[{}],head:key,card:null};
  // Only a report whose own claims all hold gets as far as the program it starts from.
  let started=0;
  Object.defineProperty(pack,'founder',{get() { started++; }});
  const honest=JSON.stringify(report);
  await assert.rejects(replay(pack,sha256(honest),()=>({text:honest,card:null})));
  assert.equal(started,1);
  for (const patch of [{root:key},{build:'d'.repeat(64)},{role:'approval'},{direct_merge:true},
    {acceptance_eligible:true},{owner:'local'},{rounds:17},{events:[]},{card:key},{base:'../parent'}]) {
    const text=JSON.stringify({...report,...patch});
    await assert.rejects(replay(pack,sha256(text),()=>({text,card:null})));
  }
  await assert.rejects(replay(pack,key,()=>({text:JSON.stringify(report),card:null})));
  let calls=0;
  await assert.rejects(replay(pack,'../escape',()=>{ calls++; }));
  assert.deepEqual([calls,started],[0,1]);
  // A sibling's report is a hint only while its bytes match its ID, and only for the same root.
  const other=JSON.stringify({build:key,root:'elsewhere',events:[]}),known=[{build:key,id:sha256(other)}];
  assert.equal((await verified(pack,known,()=>({text:other}))).stats.reports,0);
  await assert.rejects(verified(pack,known,()=>({text:other+' '})));
  await assert.rejects(nearby(pack,{},known,()=>({text:other+' '}),{},[]),{name:'AssertionError'});
  const from='d'.repeat(64);
  // A fork names both builds and the report it leaves unchanged.
  const fork=runHeader(pack,'genetic',6,2,key,from);
  assert.equal(fork.from,from);
  for (const bad of [pack.build,'latest',1,{},[from],'F'.repeat(64),'../'+from])
    assert.throws(()=>runHeader(pack,'genetic',6,1,key,bad));
  assert.throws(()=>runHeader(pack,'genetic',6,1,null,from));
  let reads=[];
  const corrupt={...fork,events:[{}],head:key,card:null};
  const text=JSON.stringify(corrupt),id=sha256(text);
  await assert.rejects(replay(pack,id,(name,build)=>{
    reads.push([name,build]);
    return {text,card:null};
  }));
  assert.deepEqual(reads,[[id,pack.build],[key,from]]);
  for (const invalid of ['latest','../'+from,pack.build]) {
    reads=[];
    const text=JSON.stringify({...corrupt,from:invalid});
    await assert.rejects(replay(pack,sha256(text),(name,build)=>{
      reads.push([name,build]);
      return {text,card:null};
    }));
    assert.equal(reads.length,1);
  }
});
