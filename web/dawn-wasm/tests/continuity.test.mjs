import assert from 'node:assert/strict';
import test from 'node:test';
import {recoveryGroup} from '../site/continuity.mjs';
import {workspaceGroup} from '../site/workspace-continuity.mjs';
import {initial,validate} from '../site/workspace.mjs';

const member = id=>({id,version:'1',validate:Number.isSafeInteger});
const sample = {storage:{id:1,revision:0},display:validate({...initial(),note:'い🌅'}),
  editor:{start:1,end:3,direction:'backward'}};
const json = x=>JSON.parse(JSON.stringify(x));

test('binding includes group, identities, ordered versions, writer and position',async()=>{
  const a=member('a'),b=member('b');
  assert.throws(()=>recoveryGroup('x',[a,a]));
  assert.throws(()=>recoveryGroup('x',[]));
  const group=recoveryGroup('x',[a,b]);
  const row=await group.seal(1,{a:1,b:2},'origin');
  for (const target of [recoveryGroup('y',[a,b]),recoveryGroup('x',[a,{...b,version:'2'}]),
    recoveryGroup('x',[b,a]),recoveryGroup('x',[a]),recoveryGroup('x',[a,member('c')])])
    await assert.rejects(target.open(row));
  for (const i of [1,2,3]) {
    const parts=JSON.parse(row.body);
    parts[i]=[null,2,{a:2,b:1},'next'][i];
    await assert.rejects(group.open({...row,body:JSON.stringify(parts)}));
  }
  for (const n of [0,-1,1.1,Number.MAX_SAFE_INTEGER+1]) await assert.rejects(group.seal(n,null));
  const clear=await group.open(await group.seal(Number.MAX_SAFE_INTEGER,null));
  assert.equal(clear.states,null);
  assert.equal(clear.sequence,Number.MAX_SAFE_INTEGER);
});

test('a draft with a lossy value, a bad selection or a wrong relationship is never sealed',async ()=>{
  const untyped={id:'x',version:'1',validate:()=>true};
  const record=recoveryGroup('plain',[untyped]);
  const shared={}, cycle={};
  cycle.self=cycle;
  const sparse=Array(1);
  sparse.custom=1;
  const trap={get unsafe(){throw Error('accessed getter');}};
  for (const bad of [NaN,Infinity,-0,undefined,1n,()=>42,new Map(),new Uint8Array(2),new Date(),
    [shared,shared],cycle,sparse,trap,JSON.parse('{"__proto__":{}}'),Array(2),'あ'.repeat(350000)])
    await assert.rejects(record.seal(1,{x:bad}),/復旧記録/);
  const asyncCheck=recoveryGroup('async',[{...untyped,validate:async()=>false}]);
  await assert.rejects(asyncCheck.seal(1,{x:0}));
  const state=json(sample);
  const saving=workspaceGroup.seal(1,state);
  state.display.note='後から変更';
  const head=await workspaceGroup.open(await saving);
  assert.deepEqual(head.states,sample);
  assert.throws(()=>{head.states.display.note='変更';});
  for (const fields of [{editor:{...sample.editor,end:4}},{editor:{...sample.editor,start:3,end:2}},
    {editor:{...sample.editor,direction:'arbitrary'}},{storage:{id:0,revision:0}},
    {storage:{id:1,revision:-1}},{display:{...sample.display,token:'no'}},
    {display:{...sample.display,note:'あ'.repeat(2049)}}])
    await assert.rejects(workspaceGroup.seal(2,{...sample,...fields}));
});
