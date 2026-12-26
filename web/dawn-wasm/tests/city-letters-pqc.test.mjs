import assert from 'node:assert/strict';
import test from 'node:test';
import { adoption } from '../site/city/adoption.mjs';
import { pqKey } from '../site/pqc.mjs';
import { atlasKey, openAtlas } from '../site/city/letters.mjs';
import { issue, issueRecipe, linkedToken, localIdentity, newKey, readToken, tokenLimit, urlLimit,
  verifyLetter, verifyRecipe } from '../site/city/letters-wire.mjs';
import { signFixture } from './letters-test-key.mjs';

const build='a'.repeat(64), other='b'.repeat(64), slot=atlasKey(build);
const trial=()=>({run:crypto.randomUUID(),plan:1,author:'resident',before:10,after:8,samples:132,pixels:true});
const options={writable:()=>true,verified:()=>true};
const issueOffer=(owner,key)=>issue(owner,key,1,'offer',null,trial(),null);
const mutate=s=>(s[0]==='A'?'B':'A')+s.slice(1);
const encode=b=>Buffer.from(b).toString('base64url');
const decode=s=>Buffer.from(s,'base64url');

// Model just the three serialized object store operations used by an
// atlas. A legacy row can be indexed, but any attempt to read it fails.
// Browser coverage separately exercises real IndexedDB and reloads.
function storage(t,legacy=false) {
  const records=new Map();
  if (legacy) records.set(build,legacy);
  const previous=globalThis.indexedDB;
  t.after(()=>{ if (previous===undefined) delete globalThis.indexedDB; else globalThis.indexedDB=previous; });
  globalThis.indexedDB={
    open(name,version) {
      assert.equal(name,'kagiroi.city.atlas.v1');
      assert.equal(version,1);
      const request={result:{close(){},transaction(store,mode) {
        assert.equal(store,'cities');
        const reads=[],writes=[];
        let aborted=false;
        function read(key,onlyKey) {
          const result={};
          reads.push(()=>{
            if (!onlyKey) assert.equal(key,slot,'must never read or replay the old record');
            result.result=onlyKey?(records.has(key)?key:undefined):structuredClone(records.get(key));
            result.onsuccess?.();
          });
          return result;
        }
        const tx={abort(){aborted=true;},objectStore() {
          return {get:key=>read(key,false),getKey:key=>read(key,true),put(row,key) {
            assert.equal(mode,'readwrite');
            assert.equal(key,slot);
            writes.push([key,structuredClone(row)]);
          }};
        }};
        queueMicrotask(()=>{
          for (const read of reads) if (!aborted) read();
          if (aborted) tx.onabort();
          else {
            for (const [key,value] of writes) records.set(key,value);
            tx.oncomplete();
          }
        });
        return tx;
      }}};
      queueMicrotask(()=>request.onsuccess());
      return request;
    }
  };
  return records;
}

test('ML-DSA-87 has a bounded, canonical wire format with a build-bound local key',async()=>{
  const pair=await newKey(build), owner={...await localIdentity(pair,build),build};
  const token=await issueOffer(owner,pair.privateKey);
  const [data,sig]=token.split('.');
  const body=JSON.parse(decode(data));
  assert.equal(body[0],'kagiroi.city.v2');
  assert.equal(body[2].length,3456);
  assert.equal(decode(body[2]).length,2592);
  assert.equal(sig.length,6170);
  assert.equal(decode(sig).length,4627);
  assert(token.length>2048 && token.length<=tokenLimit);
  assert.equal((await verifyLetter(token,build)).id,owner.id);
  await assert.rejects(verifyRecipe(token,build));
  await assert.rejects(issueOffer({...owner,id:other},pair.privateKey));
  await assert.rejects(issueOffer({...owner,build:other},pair.privateKey));
  await assert.rejects(localIdentity(pair,other));
  assert.equal(readToken('a'.repeat(urlLimit-token.length-6)+'#city/'+token),token);
  assert.throws(()=>readToken('a'.repeat(urlLimit-token.length-5)+'#city/'+token));
  assert.throws(()=>readToken('a'.repeat(tokenLimit-token.length+1)+token));
  const alphabet='ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_';
  const alias=sig.slice(0,-1)+alphabet[alphabet.indexOf(sig.at(-1))^1];
  assert(decode(alias).equals(decode(sig)));
  for (const invalid of [alias,sig.slice(1),sig+'A',mutate(sig),encode(Buffer.alloc(64))])
    await assert.rejects(verifyLetter(data+'.'+invalid,build));
  for (const [field,value] of [[0,'kagiroi.city.v1'],[2,encode(Buffer.alloc(65))],
      [2,mutate(owner.key)],[3,0],[3,2],[3,1.5],[3,2**53],[5,other]]) {
    const raw=Buffer.from(JSON.stringify(body.with(field,value)));
    await assert.rejects(verifyLetter(encode(raw)+'.'+encode(await signFixture(pair,raw)),build));
  }
});

test('an address passes on a whole letter and a whole tool, and nothing longer than a token',async()=>{
  const pair=await newKey(build), owner={...await localIdentity(pair,build),build};
  const letter=await issueOffer(owner,pair.privateKey);
  assert.equal(linkedToken('#city/'+letter,'#city/'),letter);
  assert.equal((await verifyLetter(linkedToken('#city/'+letter,'#city/'),build)).id,owner.id);
  const tool=await issueRecipe(owner,pair.privateKey,'面積=幅*高さ','owner',null);
  assert.equal(linkedToken('#city/tool/'+tool,'#city/tool/'),tool);
  assert.equal((await verifyRecipe(linkedToken('#city/tool/'+tool,'#city/tool/'),build)).id,owner.id);
  const long=linkedToken('#city/'+'a'.repeat(2*tokenLimit),'#city/');
  assert.equal(long.length,tokenLimit+1);
  assert.throws(()=>readToken(long));
});

test('AES-GCM authenticates the version, domain, build and public key; a different 32-byte seed cannot sign',async()=>{
  const pair=await newKey(build), owner={...await localIdentity(pair),build};
  const {version,publicKey,wrappingKey,nonce,sealed}=pair.privateKey;
  assert.deepEqual(wrappingKey.algorithm,{name:'AES-GCM',length:256});
  assert.equal(wrappingKey.type,'secret');
  assert.equal(wrappingKey.extractable,false);
  assert.deepEqual(wrappingKey.usages,['encrypt','decrypt']);
  assert.equal(decode(nonce).length,12);
  assert.equal(decode(sealed).length,48);
  assert.deepEqual(Object.keys(pair.privateKey).sort(),['build','nonce','publicKey','sealed','version','wrappingKey']);
  await assert.rejects(crypto.subtle.exportKey('raw',wrappingKey));
  const second=await newKey(build);
  assert.notEqual(second.privateKey.nonce,nonce);
  for (const change of [{version:'old'},{build:other},{publicKey:second.publicKey},{nonce:mutate(nonce)},
      {nonce:nonce.slice(1)},{sealed:mutate(sealed)},{sealed:sealed.slice(1)},{seed:'unexpected'},
      {wrappingKey:second.privateKey.wrappingKey},{wrappingKey:await crypto.subtle.generateKey(
        {name:'AES-GCM',length:256},true,['encrypt','decrypt'])}]) {
    const privateKey={...pair.privateKey,...change};
    await assert.rejects(issueOffer(owner,privateKey));
    await assert.rejects(localIdentity({...pair,privateKey}));
  }
  const aad=[version,'Kagiroi.Dawn.CityLetter.v2',build,publicKey];
  const params={name:'AES-GCM',iv:decode(nonce),tagLength:128};
  for (const i of [0,1,2,3])
    await assert.rejects(crypto.subtle.decrypt({...params,additionalData:Buffer.from(JSON.stringify(aad.with(i,'altered')))},
      wrappingKey,decode(sealed)));
  // Correct AES tag for a deliberately unrelated, public fixture seed.
  const key=await crypto.subtle.generateKey({name:'AES-GCM',length:256},false,['encrypt','decrypt']);
  const iv=crypto.getRandomValues(new Uint8Array(12));
  const zero=new Uint8Array(32);
  assert.notEqual(encode(await pqKey(zero)),publicKey);
  const bytes=await crypto.subtle.encrypt({...params,iv,additionalData:Buffer.from(JSON.stringify(aad))},key,zero);
  const replaced={...pair.privateKey,wrappingKey:key,nonce:encode(iv),sealed:encode(bytes)};
  await assert.rejects(issueOffer(owner,replaced));
  await assert.rejects(localIdentity({...pair,privateKey:replaced}));
});

test('seed buffers are wiped on creation, reload, signing and failure',async t=>{
  const buffers=[];
  const random=crypto.getRandomValues.bind(crypto);
  t.mock.method(crypto,'getRandomValues',bytes=>{
    if (bytes.byteLength===32) buffers.push(bytes);
    return random(bytes);
  });
  const decrypt=crypto.subtle.decrypt.bind(crypto.subtle);
  t.mock.method(crypto.subtle,'decrypt',async(...args)=>{
    const bytes=await decrypt(...args);
    buffers.push(new Uint8Array(bytes));
    return bytes;
  });
  const pair=await newKey(build);
  const owner={...await localIdentity(pair),build};
  await issueOffer(owner,pair.privateKey);
  t.mock.method(crypto.subtle,'encrypt',async()=>{throw Error('fixture failure');});
  await assert.rejects(newKey(build),/fixture failure/);
  assert.equal(buffers.length,4);
  assert(buffers.every(bytes=>bytes.byteLength===32 && bytes.every(n=>n===0)));
});

test('a legacy profile opens without replay, automatic replacement or transfer of trust',async t=>{
  const old={id:other,pair:{privateKey:'archive'},tape:['invalid old signature'],featureTape:['old']};
  const records=storage(t,old);
  const [a,b,viewer]=await Promise.all([openAtlas(build,options),openAtlas(build,options),openAtlas(build)]);
  const view=await a.snapshot();
  assert(view.legacy && !view.signed && !view.active && !view.feature && !view.visits.length);
  await assert.rejects(viewer.migrateSigner(),/編集できる/);
  await assert.rejects(a.prepareSigner(),/旧版/);
  await assert.rejects(a.prepareSigner(true),/旧版/);
  await assert.rejects(a.visit('not a signed card'),/旧版/);
  await assert.rejects(a.offer(trial()),/旧版/);
  assert(!records.has(slot));
  const results=await Promise.allSettled([a.migrateSigner(),b.migrateSigner()]);
  assert.equal(results.filter(x=>x.status==='fulfilled').length,1);
  const active=await openAtlas(build,options), saved=await active.snapshot();
  assert.notEqual(active.id,other);
  assert.equal(active.id,records.get(slot).id);
  assert(!saved.legacy && saved.signed && !saved.active && !saved.visits.length);
  assert.equal(records.get(build),old);
  assert.deepEqual(records.get(slot).tape,[]);
  await assert.rejects(viewer.snapshot(),/変わり/);
  await assert.rejects(active.migrateSigner());
  const message=await active.offer(trial());
  assert.equal((await verifyLetter(message,build)).seq,1);
  const restored=await (await openAtlas(build)).snapshot();
  assert.equal(restored.outgoing,message);
  assert.equal(records.get(build),old);
});

test('concurrent first open, old-key arrival and guest promotion serialize before any write',async t=>{
  const records=storage(t);
  const [a,b]=await Promise.all([openAtlas(build,options),openAtlas(build,options)]);
  assert.equal(a.id,b.id);
  assert(!Object.hasOwn(records.get(slot),'pair'));
  const peer=await newKey(), owner={...await localIdentity(peer),build};
  const invitation=await issueOffer(owner,peer.privateKey);
  await a.visit(invitation);
  await assert.rejects(b.prepareSigner(),/変わり/);
  const guest=records.get(slot);
  records.set(build,{id:'legacy',tape:['old']});
  await assert.rejects(a.prepareSigner(),/変わり/);
  assert.equal(records.get(slot),guest);
  const again=await openAtlas(build,options);
  await again.migrateSigner();
  assert.equal((await again.snapshot()).visits[0].id,owner.id);
  assert.deepEqual(records.get(slot).tape,[invitation]);
  assert.deepEqual(records.get(build).tape,['old']);
  const original=records.get(slot);
  original.pair.privateKey.wrappingKey=peer.privateKey.wrappingKey;
  await assert.rejects(again.offer(trial()));
  await assert.rejects(again.signRecipe('面積=幅*高さ','owner',null));
  await assert.rejects(openAtlas(build,options));
  assert.deepEqual(records.get(slot).tape,[invitation]);
});

test('a legacy record arriving after key generation starts prevents silent promotion',async t=>{
  const records=storage(t), atlas=await openAtlas(build,options);
  const encrypt=crypto.subtle.encrypt.bind(crypto.subtle);
  t.mock.method(crypto.subtle,'encrypt',async(...args)=>{
    records.set(build,{id:other,tape:['old']});
    return encrypt(...args);
  });
  await assert.rejects(atlas.prepareSigner(),/変わり/);
  assert(!records.get(slot).pair);
  assert.deepEqual(records.get(build).tape,['old']);
  assert((await (await openAtlas(build)).snapshot()).legacy);
});

test('declining the UI migration leaves both keys and history untouched',async t=>{
  const old={id:other,tape:['old']};
  const records=storage(t,old);
  const saved=globalThis.confirm;
  t.after(()=>{ if (saved===undefined) delete globalThis.confirm; else globalThis.confirm=saved; });
  let calls=0,allow=false;
  globalThis.confirm=message=>{
    assert.match(message,/ML-DSA-87/);
    calls++;
    return allow;
  };
  const model={build}, store=adoption({writable:()=>true},model,{},()=>{},()=>{});
  await store.open();
  assert.equal(calls,0);
  await assert.rejects(store.signer(),/取りやめ/);
  assert.equal(records.get(build),old);
  assert(!records.has(slot));
  allow=true;
  const atlas=await store.signer();
  assert(model.atlas.signed && !model.atlas.legacy);
  assert.equal((await store.signer()).id,atlas.id);
  assert.equal(calls,2);
  assert.equal(records.get(build),old);
});

test('the Node bundle pin rejects a substituted Wasm before compilation',async t=>{
  const previous=process.env.KAGIROI_DAWN_PQC_SHA256;
  t.after(()=>{
    if (previous===undefined) delete process.env.KAGIROI_DAWN_PQC_SHA256;
    else process.env.KAGIROI_DAWN_PQC_SHA256=previous;
  });
  process.env.KAGIROI_DAWN_PQC_SHA256='0'.repeat(64);
  const {pqKey}=await import('../site/pqc.mjs?pin-check');
  t.mock.method(WebAssembly,'compile',()=>assert.fail('must reject before compilation'));
  await assert.rejects(pqKey(new Uint8Array(32)),/ハッシュ/);
});
