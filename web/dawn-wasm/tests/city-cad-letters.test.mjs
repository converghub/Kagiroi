import assert from 'node:assert/strict';
import { signFixture } from './letters-test-key.mjs';
import test from 'node:test';
import { cadExample, compileCad, nextCad } from '../site/city/cad-program.mjs';
import { trial } from '../site/city/cad-worker.mjs';
import { cadReceipt, readCadLetter, reproduceCad } from '../site/city/cad-letters.mjs';
import { cadEnvelope,featureEnvelope,issueCad,issueRecipe,localIdentity,newKey,tokenLimit,verifyLetter,verifyRecipe }
  from '../site/city/letters-wire.mjs';

const build='1'.repeat(64), pair=await newKey();
const owner={...await localIdentity(pair),build};
const file=text=>new File([text],'private-project.dxf');
const open=text=>readCadLetter(file(text),build);
const drawing=text=>{
  const program=compileCad(text);
  return {program,sample:trial(program)};
};
const a=drawing(cadExample);
const {source,report}=await cadReceipt(a.program,a.sample);
const issue=(recipe,result)=>issueCad(owner,pair.privateKey,recipe,result);
const token=await issue(source,report);
const [encoded,signature]=token.split('.');
const bytes=Buffer.from(encoded,'base64url');
const original=JSON.parse(bytes);

test('the signed payload is a finite recipe and synthetic test evidence, independent of work data',async()=>{
  assert.equal(pair.privateKey.wrappingKey.extractable,false);
  assert.deepEqual(original,['kagiroi.city.dxf-comparison.v2',build,owner.key,[15,0,0],report]);
  assert.deepEqual(report.slice(2),[20,7,7]);
  assert(!bytes.includes(a.program.code) && !bytes.includes(cadExample) && !bytes.includes(a.program.plan.request));
  const guarded=structuredClone(a.sample);
  const deny=()=>assert.fail('read a non-test field');
  for(const key of ['same','added','removed']) for(const row of guarded[key])
    for(const field of ['layer','points','name','handle']) Object.defineProperty(row,field,{get:deny});
  for(const field of ['details','unit','omissions','files','memo']) Object.defineProperty(guarded,field,{get:deny});
  assert.deepEqual(await cadReceipt(a.program,guarded),{source,report});
  const readsOnly=await open(token);
  assert(!Object.hasOwn(readsOnly,'key') && !Object.hasOwn(readsOnly,'files'));
  const next=nextCad(null,compileCad(readsOnly.request));
  for(const value of [owner.key,readsOnly.digest,owner.id,token,'private-project']) assert(!next.includes(value));
});

test('opening verifies signature, release and canonical form without compiling or running a program',async t=>{
  t.mock.method(WebAssembly,'Module',()=>assert.fail('compiled on open'));
  t.mock.method(WebAssembly,'Instance',()=>assert.fail('ran on open'));
  const card=await open(token);
  assert.equal(card.request,a.program.plan.request);
  await assert.rejects(cadEnvelope(token,'2'.repeat(64)),/世代/);
  const changed=Buffer.from(signature,'base64url');changed[0]^=1;
  await assert.rejects(open(encoded+'.'+changed.toString('base64url')),/署名/);
  const changedBytes=Buffer.from(bytes.toString().replace('[15,0,0]','[14,0,0]'));
  await assert.rejects(open(changedBytes.toString('base64url')+'.'+signature),/署名/);
  await assert.rejects(verifyRecipe(token,build));
  await assert.rejects(verifyLetter(token,build));
  await assert.rejects(featureEnvelope(token,build));
  const recipe=await issueRecipe(owner,pair.privateKey,'面積=幅*高さ','owner',null);
  assert.equal((await verifyRecipe(recipe,build)).request,'結果=(入力1*入力2)');
  await assert.rejects(open(recipe));
  const sign=async bytes=>{
    const sig=await signFixture(pair,bytes);
    return bytes.toString('base64url')+'.'+Buffer.from(sig).toString('base64url');
  };
  for(const data of [Buffer.from(' '+bytes),Buffer.from(bytes.toString().replace('[15,0,0]','[15.0,0,0]')),
    Buffer.from(bytes.toString().replace('[15,0,0]','[15,-0,0]')),Buffer.from(JSON.stringify([...original,{}])),
    Buffer.from(JSON.stringify([...original.slice(0,4),[...report,'memo']])),
    Buffer.from(JSON.stringify([...original.slice(0,3),[...source,'private'],report])),
    Buffer.from(JSON.stringify(['kagiroi.city.recipe.v2',...original.slice(1)])),
    Buffer.concat([Buffer.from([239,187,191]),bytes])]) {
    await assert.rejects(open(await sign(data)));
  }
  let oversizedRead=false;
  await assert.rejects(readCadLetter({size:tokenLimit+1,arrayBuffer(){oversizedRead=true;}},build));
  assert(!oversizedRead);
  for(const value of ['',token+'\n','\ufeff'+token,'#city/'+token,'\t'+token,new Uint8Array([255,254,253])])
    await assert.rejects(open(value));
});

test('a correctly signed but irreproducible claim cannot become an approved local draft',async()=>{
  const card=await open(token);
  for(const [i,value] of [[0,'e'.repeat(64)],[1,'f'.repeat(64)],[2,18],[3,3],[4,2]]) {
    const different=[...report];
    different[i]=value;
    const claim=await open(await issue(source,different));
    await assert.rejects(reproduceCad(claim,a),/配置を止めました/);
  }
  await assert.rejects(reproduceCad(card,drawing('DXFの円の追加だけを緑で表示して')));
  for(const corrupt of [sample=>sample.removed.pop(),sample=>sample.added[0].style=-2,
    sample=>sample.same[0].kind=16,sample=>sample.same.push({kind:1})]) {
    const altered=structuredClone(a);
    corrupt(altered.sample);
    await assert.rejects(reproduceCad(card,altered));
  }
});
