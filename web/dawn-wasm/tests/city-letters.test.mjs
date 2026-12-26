// node --test web/dawn-wasm/tests/city-letters.test.mjs
import assert from 'node:assert/strict';
import { signFixture } from './letters-test-key.mjs';
import test from 'node:test';
import { historicalOffer, issue, localIdentity, measurement, newKey, readToken, urlLimit, verifyLetter } from '../site/city/letters-wire.mjs';
import { build as compileUpdater } from '../site/city/updater-builder.mjs';
import { letterBundle } from './letter-bundle-fixture.mjs';
import { checkExchange } from '../local/check-exchange.mjs';

const bundle = await letterBundle();
const {build} = bundle;
const keys = await newKey();
const owner = { ...await localIdentity(keys), build };
const trial = { run: crypto.randomUUID(), plan: 3, author: 'resident', before: 20.5, after: 12.8, samples: 9, pixels: true };
const hint = { v: 1, rawBelow: 32768, retry: true, reuse: true };
const note = await issue(owner, keys.privateKey, 1, 'offer', null, trial, hint);
const [encoded, signed] = note.split('.');
const decode = s => Buffer.from(s, 'base64url');
const encode = b => Buffer.from(b).toString('base64url');

test('offline exchange binds each signed measurement and withdrawal to the right city and build',async t=>{
  const {folder}=await bundle.write(t);
  const pair=async()=>{
    const keys=await newKey();
    return [{...await localIdentity(keys),build},keys.privateKey];
  };
  const a=[owner,keys.privateKey],b=await pair(),c=await pair();
  const sample=()=>({...trial,samples:132,run:crypto.randomUUID()});
  const digest=async token=>(await verifyLetter(token,build)).digest;
  const start=sample(),source=await issue(...a,3,'offer',null,start,hint);
  const link={letter:await digest(source),parent:(await compileUpdater(hint,1)).spec.hash,
    child:(await compileUpdater(hint,4)).spec.hash};
  const child=await issue(...b,1,'offer',null,sample(),hint,link);
  const response=async (by,values,parent=child)=>issue(...by,1,'receipt',await digest(parent),values,null);
  const end=async (by,card,seq=2)=>issue(...by,seq,'withdraw',await digest(card),null,null);
  const verify=async (by,receipt,seq=2)=>checkExchange(build,[source,child,receipt,
    await end(a,source,4),await end(b,child),await end(by,receipt,seq)],folder);
  const good=await response(c,sample());
  const report=await verify(c,good);
  assert.equal(report.childWidth,4);
  assert.equal(report.displaySHA256,bundle.displaySHA256);
  assert.equal(report.records.length,3);
  assert.equal(report.ownersVerified || report.remoteTimingsVerified || report.regionsVerified,false);
  await assert.rejects(verify(a,await response(a,sample())));
  await assert.rejects(verify(c,await response(c,start)));
  await assert.rejects(verify(c,await response(c,sample(),source)));
  await assert.rejects(verify(c,await response(c,{...sample(),plan:1})));
  await assert.rejects(verify(c,await response(c,{...sample(),samples:131})));
  await assert.rejects(verify(c,good,3));
  await assert.rejects(verify(b,good));
  await assert.rejects(checkExchange(build,[source,child,good],folder));
  await assert.rejects(checkExchange('2'.repeat(64),[source,child,good,source,child,good],folder));
  // Even an intact second package with the same verifier is not this city.
  const other=await letterBundle({other:{size:1}});
  const alternate=await other.write(t);
  await assert.rejects(checkExchange(other.build,[source,child,good,
    await end(a,source,4),await end(b,child),await end(c,good)],alternate.folder),/別の版/);
});

test('a letter without a confirmed saving says so, and only that lets its times stand',async()=>{
  const slower={...trial,run:crypto.randomUUID(),before:9,after:9.5,faster:false};
  const token=await issue(owner,keys.privateKey,1,'offer',null,slower,hint);
  assert.deepEqual((await verifyLetter(token,build)).trial,slower);
  assert.equal((await historicalOffer(token,'2'.repeat(64))).faster,false);
  measurement({...slower,before:0,after:0}); // too coarse a clock is not an error
  const {faster,...silent}=slower;
  for (const claim of [silent,{...slower,faster:true},{...slower,after:-1},{...slower,after:NaN},{...slower,pixels:false}])
    assert.throws(()=>measurement(claim));
  // Even the city which signed it cannot drop the remark afterwards.
  const text=Buffer.from(token.split('.')[0],'base64url').toString().replace(',"faster":false','');
  await assert.rejects(verifyLetter(encode(text)+'.'+token.split('.')[1],build));
  await assert.rejects(verifyLetter(encode(text)+'.'+encode(await signFixture(keys,Buffer.from(text))),build));
});

test('another build can be inspected without admitting its offer, identity, plan settings or receipts',async()=>{
  const current='2'.repeat(64), original=await verifyLetter(note,build);
  const archive=await historicalOffer('https://example.invalid/#city/'+note,current);
  assert.deepEqual(archive,{name:original.name,seq:1,digest:original.digest,build,plan:3,
    before:trial.before,after:trial.after,samples:trial.samples});
  assert(Object.isFrozen(archive));
  await assert.rejects(verifyLetter(note,current),/別の版/);
  await assert.rejects(historicalOffer(note,build),/この版/);
  const revoked=await issue(owner,keys.privateKey,2,'withdraw',original.digest,null,null);
  const receipt=await issue(owner,keys.privateKey,1,'receipt',original.digest,trial,null);
  for (const input of [revoked,receipt,encode(decode(encoded).toString().replace(build,'3'.repeat(64)))+'.'+signed,
                        encode('null')+'.'+signed,'x'.repeat(urlLimit+1)]) {
    await assert.rejects(historicalOffer(input,current));
  }
});

test('a letter carries only an allowlisted recipe under a private key, in one canonical form',async ()=>{
  await assert.rejects(crypto.subtle.exportKey('jwk', keys.privateKey.wrappingKey));
  const data = await verifyLetter(note, build);
  assert.deepEqual(data.trial, trial);
  assert.deepEqual(data.hint, hint);
  assert.equal(data.name, owner.name);
  assert.notEqual((await localIdentity(await newKey())).id, owner.id);
  assert.equal(data.digest, (await verifyLetter(
    await issue(owner, keys.privateKey, 1, 'offer', null, trial, hint), build)).digest);
  assert.equal(readToken('#city/' + note), note);
  assert.equal(readToken('https://host.example/kagiroi/#city/' + note), note);
  assert.equal(readToken(note + '\n'), note);
  for (const bad of ['', '#other/' + note, 'a'.repeat(urlLimit+1), note + '=', note + '/']) {
    assert.throws(() => readToken(bad));
  }
  for (const options of [
    { ...hint, retry: false }, { ...hint, v: 2 }, { ...hint, rawBelow: 262145 },
    { ...hint, rawBelow: -1 }, { ...hint, link: 'file://local/' }, { ...hint, source: 'export default 42' }
  ]) await assert.rejects(issue(owner, keys.privateKey, 1, 'offer', null, trial, options));
  for (const [seq, kind, parent, stats, suggestion] of [
    [0, 'offer', null, trial, hint], [2, 'offer', null, trial, hint],
    [1, 'receipt', null, trial, null], [1, 'receipt', build, trial, hint],
    [2, 'withdraw', null, null, null], [2, 'withdraw', build, trial, null], [1, 'arbitrary', build, trial, null]
  ]) await assert.rejects(issue(owner, keys.privateKey, seq, kind, parent, stats, suggestion));
  {
    await assert.rejects(verifyLetter(note, '2'.repeat(64)), /別の版/);
    const signature = decode(signed);
    signature[4] ^= 1;
    await assert.rejects(verifyLetter(encoded + '.' + encode(signature), build), /署名/);
    const data = decode(encoded).toString();
    await assert.rejects(verifyLetter(encode(data.replace('20.5', '99')) + '.' + signed, build), /署名/);
    // Even a foreign holder of a valid signing key cannot widen the schema.
    for (const bad of [
      data + ' ', data.replace('20.5', '20.50'), data.replace('"pixels":true', '"pixels":false,"pixels":true'),
      data.replace('"author"', '"message":"private","author"'), data.replace('20.5', '-1'),
      data.replace('resident', 'muse'), data.replace('32768', '327680'), data.slice(0, -1) + ',"extra"]'
    ]) {
      const sig = await signFixture(keys, Buffer.from(bad));
      await assert.rejects(verifyLetter(encode(bad) + '.' + encode(sig), build));
    }
  }
});
