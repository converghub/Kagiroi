// node pqc-interop.mjs <display.wasm> <one signed development KEX or a directory of 18>
import assert from 'node:assert/strict';
import {createHash} from 'node:crypto';
import {lstat,readFile,readdir} from 'node:fs/promises';
import {join,resolve} from 'node:path';
import {pqKey,pqSign,pqVerify} from '../site/pqc.mjs';
import {inspectKex} from '../site/foreign/kex.mjs';

if (process.argv.length!==4) throw Error('usage: node pqc-interop.mjs DISPLAY.wasm KEX_FILE_OR_DIRECTORY');
const wasm=resolve(process.argv[2]), source=resolve(process.argv[3]);
process.env.KAGIROI_DAWN_PQC_WASM=wasm;
const sha=bytes=>createHash('sha256').update(bytes).digest();
const hex=bytes=>sha(bytes).toString('hex');
const changed=bytes=>{
  const next=Uint8Array.from(bytes);
  next[next.length-1]^=1;
  return next;
};
const build=await readFile(wasm);
const module=await WebAssembly.compile(build);
assert.deepEqual(WebAssembly.Module.imports(module),[]);
const {exports:api}=await WebAssembly.instantiate(module);
assert.deepEqual(Object.keys(api).filter(n=>n.startsWith('pqc_')).sort(),[
  'pqc_buffer','pqc_inspect_kex','pqc_letter_key','pqc_letter_sign','pqc_letter_verify'
]);
for (const bad of [0,31,32*1024*1024+1,-1]) assert.equal(api.pqc_buffer(bad),0);
const ptr=api.pqc_buffer(32+65537);
assert.ok(ptr);
new Uint8Array(api.memory.buffer,ptr,32+65537).fill(0xaa);
assert.equal(api.pqc_letter_sign(),0);
assert.ok(new Uint8Array(api.memory.buffer,ptr,32+65537).every(x=>x===0));

// Public synthetic test value shared with the distribution verifier tests.
// Expected SHA-256 values from OpenSSL 3.6.4 pkey / pkeyutl, deterministic:1,
// context-string:Kagiroi.Dawn.CityLetter.v2. No signing key file is used.
const seed=sha('Kagiroi distribution approval test only');
const message=new TextEncoder().encode('Dawn 便り 204');
const inputs=[Uint8Array.from(seed),Uint8Array.from(message)];
const memories=[];
const original=WebAssembly.instantiate;
let key,signature;
try {
  WebAssembly.instantiate=async(...args)=>{
    const instance=await original(...args);
    memories.push(instance.exports.memory);
    return instance;
  };
  const pending=Promise.all([pqKey(inputs[0]),pqSign(...inputs)]);
  inputs.forEach(bytes=>bytes.fill(0));
  [key,signature]=await pending;
  assert.equal(key.length,2592);
  assert.equal(signature.length,4627);
  assert.equal(hex(key),'6f419e2be80315a351584b1e5df6790f7f8e9f66428f34e3a65f1032f9e630e4');
  assert.equal(hex(signature),'eae8fbab34b6d35929421c1ccfaa21fd9d79f68288ef39f0dc63adfdf2062231');
  assert.equal(await pqVerify(key,message,signature),true);
} finally {
  WebAssembly.instantiate=original;
}
assert.equal(new Set(memories).size,3);
for (const memory of memories) assert.ok(new Uint8Array(memory.buffer).every(x=>x===0));
memories.length=0;
assert.equal(await pqVerify(changed(key),message,signature),false);
assert.equal(await pqVerify(key,changed(message),signature),false);
assert.equal(await pqVerify(key,message,changed(signature)),false);
for (const length of [0,65536]) {
  const text=new Uint8Array(length);
  assert.equal(await pqVerify(key,text,await pqSign(seed,text)),true);
}
seed.fill(0);

const directory=(await lstat(source)).isDirectory();
const paths=directory ? (await readdir(source)).filter(p=>p.endsWith('.kex')).sort().map(p=>join(source,p)) : [source];
assert.equal(paths.length,directory?18:1);
let bytes=0, smallest;
for (const path of paths) {
  const file=await lstat(path);
  assert.ok(file.isFile() && file.size>=104 && file.size<=32*1024*1024);
  const image=await readFile(path);
  const sig=image.readUInt32LE(92);
  const expected={signed:hex(image.subarray(0,sig-32)),cas:hex(image.subarray(0,sig)),file:hex(image),executed:false};
  assert.deepEqual(await inspectKex(image),expected);
  image[image.length-1]^=1;
  await assert.rejects(inspectKex(image),/照合/);
  image[image.length-1]^=1;
  bytes+=image.length;
  if (!smallest || image.length<smallest.length) smallest=image;
}
const end=smallest.readUInt32LE(92);
const payload=Number(smallest.readBigUInt64LE(smallest.readUInt32LE(56)+24));
const body=Buffer.from(smallest);
body[payload]^=1;
sha(body.subarray(0,end-32)).copy(body,end-32);
await assert.rejects(inspectKex(body),/照合/);
for (const offset of [4,6,12,60,88,92,96,100,end-32]) {
  const invalid=Buffer.from(smallest);
  invalid[offset]^=1;
  await assert.rejects(inspectKex(invalid));
}
const before=hex(smallest);
const reading=inspectKex(smallest);
smallest.fill(0);
assert.equal((await reading).file,before);
console.log(JSON.stringify({schema:'kagiroi.dawn.pqc_interop.v1',algorithm:'ML-DSA-87',
  display_sha256:hex(build),verified_images:paths.length,bytes,executed:false,
  wiped_instances:3,role:'diagnostic_fallback',acceptance_eligible:false,release_proof:false}));
