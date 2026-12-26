// Local controller boundary and actual Wasm signatures. A browser still has
// to recompile each candidate, measure it and approve the installation.
import assert from 'node:assert/strict';
import { createHash } from 'node:crypto';
import test from 'node:test';
import { signFixture } from './letters-test-key.mjs';
import { experimentPlan, receipt, replay, runHeader, sha256 } from '../local/exploration.mjs';
import { issueCompiler, localIdentity, newKey, tokenLimit } from '../site/city/letters-wire.mjs';
import { createCompiler } from '../site/compiler/controller.mjs';
import { openPath, pathLimit, readPath } from '../site/compiler/cards.mjs';

const build='1'.repeat(64), base='2'.repeat(64), child='3'.repeat(64);
const route=[1,1,child,null], source=[base,child,[[0,7,3,9,40,2]]];
const costs=[180000,90000,91000,179990,89992,91000];
const chain=token=>JSON.stringify(['kagiroi.city.compiler-route.v2',token]);

test('a transitional ML-DSA card stays readable but cannot stand in for its missing ancestors',async()=>{
  const pair=await newKey(build);
  const owner={...await localIdentity(pair),build};
  const card=chain(await issueCompiler(owner,pair.privateKey,route,source,costs));
  const pack={build,root:base}, ancestor='4'.repeat(64);
  const header=runHeader(pack,'local',1,1,ancestor);
  header.schema='kagiroi.dawn.experiment.v1';
  delete header.card_format;
  const text=JSON.stringify({...header,head:child,card:sha256(card),events:[{winner:child}]});
  const id=sha256(text), record={text,card,legacy:true};
  const parsed=receipt(id,build,record);
  assert(!parsed.retired && parsed.legacy);
  assert.deepEqual((await readPath(parsed.card,build))[0].source,source);
  assert.throws(()=>receipt(id,build,{...record,legacy:false}));
  const reads=[];
  await assert.rejects(replay(pack,id,(name,generation)=>{
    reads.push([name,generation]);
    if (name===ancestor) throw Error('missing archive parent');
    return record;
  }),/missing archive parent/);
  assert.deepEqual(reads,[[id,build],[ancestor,build]]);
  const current=runHeader(pack,'local',1,1,ancestor);
  const raw=JSON.stringify({...current,head:child,card:sha256(card),events:[{winner:child}]});
  const stamp=sha256(raw), forwarded=[];
  await assert.rejects(experimentPlan(pack,stamp,async (name,generation)=>{
    forwarded.push([name,generation]);
    if (name===ancestor) throw Error('missing archive parent');
    return {text:raw,card,legacy:false};
  }),/missing archive parent/);
  assert.deepEqual(forwarded,[[stamp,build],[ancestor,build]]);
});

test('a signed lift reaches the controller length gate while an oversized token cannot enter',async()=>{
  const pair=await newKey(build);
  const owner={...await localIdentity(pair),build};
  const token=await issueCompiler(owner,pair.privateKey,route,source,costs);
  assert.equal(tokenLimit,13*1024);
  assert.equal(pathLimit,16*tokenLimit+128);
  assert(token.length>2048 && token.length<=tokenLimit);
  const [payload,sig]=token.split('.');
  assert.equal(Buffer.from(sig,'base64url').length,4627);
  const fields=JSON.parse(Buffer.from(payload,'base64url'));
  assert.deepEqual(fields,['kagiroi.city.compiler-step.v4',build,owner.key,route,source,costs]);
  const raw=Buffer.from(fields[2],'base64url');
  assert.equal(raw.length,2592);
  const {route:[step]}=await openPath(new File([chain(token)],'steps.kagiroi'),build);
  assert.equal(createHash('sha256').update(raw).digest('hex'),step.id);
  assert.equal(step.id,owner.id);
  // Keep the compiler stopped. Only the synchronous input guard is under
  // test here. Neither a valid length nor a valid signature grants a boot.
  const compiler=createCompiler({}, {observe(){}}, {});
  try {
    const prior=compiler.state();
    assert.equal(prior.ready,false);
    await compiler.accept(step.token);
    for(const bad of ['',null,'x'.repeat(tokenLimit+1)]) assert.throws(()=>compiler.accept(bad));
    assert.deepEqual(compiler.state(),prior);
  } finally { compiler.close(); }
});

test('compiler signatures do not authenticate a different key, step version or older route',async()=>{
  const pair=await newKey(build), other=await newKey(build);
  const owner={...await localIdentity(pair),build};
  const token=await issueCompiler(owner,pair.privateKey,route,source,costs);
  const fields=JSON.parse(Buffer.from(token.split('.')[0],'base64url'));
  await assert.rejects(issueCompiler(owner,other.privateKey,route,source,costs));
  await assert.rejects(readPath(chain(token).replace('compiler-route.v2','compiler-route.v1'),build));
  const altered=async fields=>{
    const body=Buffer.from(JSON.stringify(fields));
    const signature=await signFixture(pair,body);
    return chain(body.toString('base64url')+'.'+Buffer.from(signature).toString('base64url'));
  };
  for(const key of [other.publicKey,owner.key.slice(1),owner.key+'A','A'.repeat(87),'A'.repeat(3456)]) {
    const changed=structuredClone(fields);
    changed[2]=key;
    await assert.rejects(readPath(await altered(changed),build));
  }
  for(const version of ['v1','v2','v3']) {
    const changed=structuredClone(fields);
    changed[0]='kagiroi.city.compiler-step.'+version;
    await assert.rejects(readPath(await altered(changed),build));
  }
});
