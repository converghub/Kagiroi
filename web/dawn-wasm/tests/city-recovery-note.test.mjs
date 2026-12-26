import { signFixture } from './letters-test-key.mjs';
import assert from 'node:assert/strict';
import test from 'node:test';
import { createHash } from 'node:crypto';
import * as adopted from '../site/city/recovery-adopted.mjs';
import { noteCircuit } from '../site/city/morning-model.mjs';
import { circuitReceipt,protectNote,recoverNote,openRescue,maxRescueFile } from '../site/city/recovery-note.mjs';
import { bundledPlan,readPlan,readPlanFile } from '../site/city/recovery-plan.mjs';
import { openCircuit,issueCircuit,cadEnvelope,featureEnvelope,verifyLetter,localIdentity,newKey,tokenLimit }
  from '../site/city/letters-wire.mjs';

const maxPlan=tokenLimit+JSON.stringify(['signed','']).length;
const body='未保存の図面案\n赤い線を再検討して、図面の変更を確定する。\n🪭　か\u3099';
const digest=data=>createHash('sha256').update(data).digest('hex');
const rows=f=>f.content.trimEnd().split('\n');
const all=await protectNote(body,13);
const parts=rows(all);

test('the actual decoder repairs broken and missing lines but never merges versions or accepts conflicting data',async()=>{
  const bad=parts.map((s,i)=>i<4?s.slice(0,-2)+'?!':s);
  const restored=await openRescue(new File([bad.toReversed().join('\r\n')],'non-public.kgr'));
  assert.equal(restored.text,body);
  assert.equal(restored.damaged,4);
  const older=rows(await protectNote(body+'別の版',13));
  const next=rows(await protectNote(body,14));
  const forge=(line,edit)=>{
    const fields=line.split('.').slice(0,-1);
    edit(fields);
    const base=fields.join('.');
    return base+'.'+digest(base);
  };
  const fake=forge(parts[0],f=>{f[5]=(f[5].startsWith('1')?'0':'1')+f[5].slice(1);});
  for(const input of [
    parts.slice(0,7), [...parts,older[0]],[...parts,next.at(-1)],[fake,...parts],
    [fake,...parts.slice(1,8)], [fake,...parts.slice(1)],
    parts.map(line=>forge(line,f=>f[3]='c'.repeat(64))),
    parts.map(line=>forge(line,f=>f[2]='1')),
    [...parts,forge(parts[0],f=>f[4]='01')],Array(81).fill(parts[0])
  ]) await assert.rejects(recoverNote(input.join('\n')));
  for(const file of [new Blob([]),new Blob([new Uint8Array(maxRescueFile+1)]),
    {size:4,arrayBuffer:()=>new ArrayBuffer(3)}]) await assert.rejects(openRescue(file));
});

test('every loss below the exact bound is recovered for the smallest, largest and current circuit',async ()=>{
  for(const n of [8,13,32]) {
    const {source,evidence}=await circuitReceipt(n);
    const plan=noteCircuit(n);
    assert.equal(evidence[0],255);
    assert.equal(evidence[4],plan.code.length/2);
    assert.equal(source[0].length,n*2);
    assert(Object.isFrozen(plan) && Object.isFrozen(plan.rows) && Object.isFrozen(plan.code));
    const text=n===32?'図'.repeat(6144):'\uFEFF'+body.repeat(n-7);
    const archive=await protectNote(text,n);
    assert(archive.content.length<=maxRescueFile);
    const output=await recoverNote(rows(archive).slice(8).join('\n'));
    assert.equal(output.lostData,8);
    assert.equal(output.text,text);
  }
  for(const text of ['a','\uFEFF','\n','📐','a'.repeat(63),'漢'.repeat(64),'a'.repeat(65)]) {
    assert.equal((await recoverNote((await protectNote(text,13)).content)).text,text);
  }
  for(const text of ['',undefined,'文章\r\n','\uD81F','あ'.repeat(6145)]) await assert.rejects(protectNote(text,13));
  const plan=noteCircuit(adopted.depth);
  assert.equal(adopted.circuit,digest(Buffer.from(plan.code)));
  const prior=await recoverNote(parts.slice(5).join('\n'));
  const fresh=await protectNote(prior.text,plan.depth);
  const kept=await recoverNote(rows(fresh).slice(11).join('\n'));
  assert.deepEqual([kept.text,kept.lostData,kept.lostParity],[body,8,3]);
  await exactLossBound(plan);
});

test('only the finite circuit and fixed non-personal challenge travel and recipients re-test the claim',async()=>{
  const build='1'.repeat(64), pair=await newKey(build), owner={...await localIdentity(pair),build};
  assert.equal(pair.privateKey.wrappingKey.extractable,false);
  const token=await issueCircuit(owner,pair.privateKey,13);
  const message=JSON.parse(Buffer.from(token.split('.')[0],'base64url'));
  const {source,evidence}=await circuitReceipt(13);
  assert.deepEqual(message,['kagiroi.city.note-circuit.v2',build,owner.key,source,evidence]);
  assert.equal(Buffer.from(owner.key,'base64url').length,2592);
  assert.equal(Buffer.from(token.split('.')[1],'base64url').length,4627);
  assert(token.length>2048 && token.length<=tokenLimit);
  assert(!JSON.stringify(message).includes(all.digest));
  const target=await readPlanFile(new File([token],'signed.kagiroi'),build);
  assert.equal(target.city.id,owner.id);
  assert(target.serialized.length>4112 && target.serialized.length<=maxPlan);
  assert.equal((await readPlan(target.serialized,build)).plan.depth,13);
  assert.equal((await readPlan((await bundledPlan()).serialized,build)).plan.depth,28);
  const sign=async fields=>{
    const data=Buffer.from(JSON.stringify(fields));
    const sig=await signFixture(pair,data);
    return data.toString('base64url')+'.'+Buffer.from(sig).toString('base64url');
  };
  const other=await newKey(build);
  const wrong=await localIdentity(other);
  for(const mutate of [
    f=>f[0]='kagiroi.city.note-circuit.v1',f=>f[0]='kagiroi.city.recovery.v2',
    f=>f[2]=wrong.key,f=>f[2]=f[2].slice(0,-1),f=>f[2]+='A',f=>f[2]='A'.repeat(87),
    f=>f[3][1]=f[3][1].slice(0,-4)+'0000',f=>f[4][2]++,f=>f[4][5]=all.digest,
    f=>f.push(body),f=>f[4].push('file'),f=>f[3][0]='00',f=>f[0]='kagiroi.city.recovery.v1'
  ]) {
    const changed=structuredClone(message);
    mutate(changed);
    await assert.rejects(openCircuit(await sign(changed),build));
  }
  for(const value of ['','["signed","other"]','["local",13,"other"]',JSON.stringify(['signed',token,body])])
    await assert.rejects(readPlan(value,build));
  await assert.rejects(openCircuit(token,'2'.repeat(64)));
  await assert.rejects(issueCircuit(owner,other.privateKey,13));
  const [encoded,signature]=token.split('.');
  const damaged=encoded+'.'+(signature[0]==='A'?'B':'A')+signature.slice(1);
  await assert.rejects(readPlan(JSON.stringify(['signed',damaged]),build));
  await assert.rejects(readPlan(JSON.stringify(['signed','A'.repeat(tokenLimit+1)]),build));
  let reads=0;
  await assert.rejects(readPlanFile({size:tokenLimit+1,arrayBuffer(){reads++;}},build));
  assert.equal(reads,0);
  await assert.rejects(readPlanFile({size:1,arrayBuffer:async()=>new ArrayBuffer(2)},build));
  for(const f of [verifyLetter,cadEnvelope,featureEnvelope]) await assert.rejects(f(token,build));
  for(const t of [token+'\n','\uFEFF'+token,all.content,token.slice(0,-3),damaged,encoded+'.'+'A'.repeat(86)]) {
    await assert.rejects(readPlanFile(new File([t],'x'),build));
  }
});

test('each signed circuit reopens from the persisted plan without storing the note or changing the issuer',async()=>{
  const build='3'.repeat(64), pair=await newKey(build);
  const owner={...await localIdentity(pair),build};
  for(let depth=8;depth<=32;depth++) {
    const token=await issueCircuit(owner,pair.privateKey,depth);
    const imported=await readPlanFile(new File([token],'circuit.kagiroi'),build);
    assert.deepEqual(JSON.parse(imported.serialized),['signed',token]);
    assert(token.length>2048 && token.length<=tokenLimit);
    assert(imported.serialized.length>4112 && imported.serialized.length<=maxPlan);
    const reopened=await readPlan(imported.serialized,build);
    assert.equal(reopened.city.id,owner.id);
    assert.equal(reopened.plan.depth,depth);
    assert.deepEqual(reopened.plan.code,noteCircuit(depth).code);
    assert.equal(reopened.serialized,imported.serialized);
    const fields=JSON.parse(Buffer.from(token.split('.')[0],'base64url'));
    assert.equal(digest(Buffer.from(fields[2],'base64url')),owner.id);
    assert(!JSON.stringify(fields).includes(body) && !JSON.stringify(fields).includes(all.digest));
  }
});

// Every non-zero input difference yields a set of ambiguous erasures. A set of
// lost frames is recoverable exactly when it contains none of them, so the
// shortest ones give the bound. Exercise both of its sides for each witness.
async function exactLossBound(plan) {
  const lines=rows(await protectNote(body,plan.depth));
  const supports=Array.from({length:255},(_,i)=>i+1).map(d=>
    [1,2,4,8,16,32,64,128,...plan.rows].flatMap((mask,i)=>
      (mask&d).toString(2).replaceAll('0','').length%2?[i]:[]));
  assert.equal(Math.min(...supports.map(s=>s.length)),plan.minimum);
  const without=lost=>lines.filter((_,i)=>!lost.includes(i)).join('\n');
  for(const support of supports.filter(s=>s.length===plan.minimum)) {
    await assert.rejects(recoverNote(without(support)));
    for(const i of support) assert.equal((await recoverNote(without(support.filter(k=>k!==i)))).text,body);
  }
}
