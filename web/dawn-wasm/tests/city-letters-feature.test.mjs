import test from 'node:test';
import assert from 'node:assert/strict';
import { signFixture } from './letters-test-key.mjs';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { join } from 'node:path';
import { tmpdir } from 'node:os';
import { localIdentity, newKey, verifyLetter, verifyRecipe } from '../site/city/letters-wire.mjs';
import { changeFeature, featureState, featureView, rememberFeature, verifyFeature } from '../site/city/letters-feature.mjs';
import { checkFeatureFiles } from './city-letters-feature.mjs';

const build='f'.repeat(64);
async function town() {
  const key=await newKey();
  const owner={...await localIdentity(key),build};
  const history=[];
  const state=()=>{
    const state=featureState(owner.id);
    for (const {event,token} of history) rememberFeature(state,event,token);
    return state;
  };
  async function step(action,card,digest=card?.event.digest??null) {
    const change=await changeFeature(state(),owner,key,action,card?.token??null,digest);
    if (action==='preview') return change;
    history.push(...change);
    return change.at(-1);
  }
  // Sign deliberate counterexamples to distinguish schema and semantic
  // rejection from a bad signature. No test measurement is injected.
  async function mutate(card,change) {
    const raw=JSON.parse(Buffer.from(card.token.split('.')[0],'base64url'));
    change(raw);
    raw[3]=owner.key;
    const data=Buffer.from(JSON.stringify(raw));
    const sig=await signFixture(key,data);
    return {token:data.toString('base64url')+'.'+Buffer.from(sig).toString('base64url')};
  }
  return {step,mutate,view:()=>featureView(state()),history};
}

test('signed substitutes, mixed histories and replay never authorize another action',async()=>{
  const a=await town(),b=await town(),c=await town();
  const source=await a.step('advance');
  const other=await c.step('advance');
  const branch=await b.step('advance',source);
  const result=await a.step('advance',branch);
  const stolen=await c.mutate(result,()=>{});
  await assert.rejects(b.step('preview',stolen));
  await assert.rejects(c.step('preview',branch));
  await assert.rejects(a.step('preview',other));
  const reports=branch.event.reports;
  for (const change of [
    x=>x[0]='kagiroi.city.v2',x=>x[0]='kagiroi.city.recovery.v1',x=>x[1]='performance',x=>x[4]=0,x=>x[5]='proposal',
    x=>x[6]=other.event.digest,x=>x[7]='KGS3FX1:ff01',x=>x[9]=other.event.digest,
    x=>x[8][0].before=reports[0].after,x=>x[8][0].result=reports[1].result,
    x=>x[8][0].missing=255,x=>x[8][0].scope='all',x=>x.push('note'),
    x=>x[8][0]=source.event.reports[0],x=>x[8][1].challenge=reports[0].challenge
  ]) {
    const modified=await b.mutate(branch,change);
    const receiver=featureState(source.event.id);
    rememberFeature(receiver,source.event,source.token);
    await assert.rejects(changeFeature(receiver,{id:source.event.id,build},null,'preview',modified.token));
  }
  await assert.rejects(verifyLetter(result.token,build));
  await assert.rejects(verifyRecipe(result.token,build));
  await assert.rejects(verifyFeature(result.token,'e'.repeat(64)));
  const [data,sig]=result.token.split('.');
  for (const token of [data+'.'+(sig[0]==='a'?'b':'a')+sig.slice(1),result.token+' ',result.token.repeat(2),
    '#city/'+result.token,{},'run()']) await assert.rejects(verifyFeature(token,build));
  assert(Object.isFrozen(reports) && Object.isFrozen(reports[0]));
});

test('early and late withdrawals end forwarding while preserving local custody',async()=>{
  const a=await town(),b=await town(),guest=await town();
  const source=await a.step('advance');
  const fork=await b.step('advance',source);
  const end=await a.step('withdraw',null,source.event.digest);
  await guest.step('record',end);
  await assert.rejects(guest.step('preview',source));
  await assert.rejects(a.step('preview',fork));
  const unrelated=await a.mutate(end,x=>x[6]=fork.event.digest);
  await assert.rejects(b.step('preview',unrelated));
  await b.step('record',end);
  assert(b.view().retired);
  assert.equal(b.view().outgoing,null);
  assert.equal(b.view().own.digest,fork.event.digest);
  await assert.rejects(b.step('advance',null,end.event.digest));
  await assert.rejects(b.step('withdraw',null,source.event.digest));
  const cancel=await b.step('withdraw',null,fork.event.digest);
  await a.step('record',cancel);
  assert.equal(a.view().own,null);
  const fresh=await a.step('advance');
  assert.equal(fresh.event.seq,3);
  await b.step('preview',fresh);
  await assert.rejects(b.step('record',end));
});

test('offline reader verifies real files, signatures, both issuers, objective, probes and withdrawals',async t=>{
  const folder=await mkdtemp(join(tmpdir(),'recovery-files-'));
  t.after(()=>rm(folder,{recursive:true,force:true}));
  const a=await town(),b=await town(),c=await town();
  const source=await a.step('advance');
  const branch=await b.step('advance',source);
  const result=await a.step('advance',branch);
  await b.step('record',result);
  const endA=await a.step('withdraw',null,result.event.digest);
  const endB=await b.step('withdraw',null,branch.event.digest);
  async function check(...cards) {
    const paths=await Promise.all(cards.map(async({token},i)=>{
      const path=join(folder,i+'.kagiroi');
      await writeFile(path,token);
      return path;
    }));
    return checkFeatureFiles(build,paths);
  }
  const live=[source,branch,result];
  const report=await check(...live);
  assert.deepEqual(report.coverage,[8,24,64]);
  assert.equal(report.distinctChallenges,5);
  const [body,sig]=source.token.split('.');
  const changed=sig[0]==='A'?'B':'A';
  await assert.rejects(check({token:body+'.'+changed+sig.slice(1)},branch,result));
  await assert.rejects(check({token:body+'.'+sig.slice(1)},branch,result));
  for (const key of ['withdrawalsVerified','ownersVerified','devicesVerified','regionsVerified',
    'remoteExecutionVerified','authorityGranted','acceptance_eligible','release_proof']) assert.equal(report[key],false);
  const closed=await check(...live,endA,endB);
  assert.equal(closed.signatures,5);
  assert(closed.withdrawalsVerified);
  await assert.rejects(check(...live,endB,endA));
  await assert.rejects(check(source,result,branch));
  await assert.rejects(check(source,branch,await c.mutate(result,()=>{})));
  await assert.rejects(check(source,branch,await a.mutate(result,x=>x[8][1].missing=1)));
  await assert.rejects(check(source,branch,await a.mutate(result,x=>x[8][0]=branch.event.reports[1])));
});
