// Offline boundary tests. Valid operations on a real build run in pqc-interop.mjs.
import {test} from 'node:test';
import assert from 'node:assert/strict';
import {pqKey,pqSign,pqVerify} from '../site/pqc.mjs';
import {inspectKex} from '../site/foreign/kex.mjs';

test('letter requests reject malformed seeds, ambiguous views and unbounded bodies before loading code',async()=>{
  const seed=new Uint8Array(32), message=new Uint8Array(8);
  for (const bad of [null,'seed',seed.buffer,new Uint16Array(16),seed.subarray(1),
    new Uint8Array(33),new Uint8Array(new SharedArrayBuffer(32))]) {
    await assert.rejects(pqKey(bad),/シード/);
    await assert.rejects(pqSign(bad,message),/シード/);
  }
  for (const bad of [null,'letter',new Uint8Array(65537),new Uint8Array(new SharedArrayBuffer(4))]) {
    await assert.rejects(pqSign(seed,bad),/本文/);
    assert.equal(await pqVerify(new Uint8Array(2592),bad,new Uint8Array(4627)),false);
  }
});

test('legacy and truncated letter values are never routed to a second signature scheme',async()=>{
  const key=new Uint8Array(2592), signature=new Uint8Array(4627), message=new Uint8Array(0);
  for (const width of [0,32,65,2591,2593])
    assert.equal(await pqVerify(new Uint8Array(width),message,signature),false);
  for (const width of [0,64,4626,4628])
    assert.equal(await pqVerify(key,message,new Uint8Array(width)),false);
});

test('a plausible KEX cannot select a legacy signature or a detached trailer',async()=>{
  const descriptor=160, end=descriptor+44;
  const bytes=Buffer.alloc(end+4627);
  bytes.write('KEX1');
  bytes.writeUInt16LE(2,4);
  bytes.writeUInt16LE(1,6);
  for (const [offset,value] of [[12,104],[88,descriptor],[92,end],[96,4627],
    [descriptor,1],[descriptor+4,descriptor+12],[descriptor+8,32]]) bytes.writeUInt32LE(value,offset);
  for (const [offset,value] of [[88,0xfffffffc],[92,end-1],[96,64],[descriptor,0x10001],
    [descriptor+4,descriptor+13],[descriptor+8,31]]) {
    const malformed=Buffer.from(bytes);
    malformed.writeUInt32LE(value,offset);
    await assert.rejects(inspectKex(malformed),/照合/);
  }
  await assert.rejects(inspectKex(bytes.subarray(0,-1)),/照合/);
  await assert.rejects(inspectKex(Buffer.concat([bytes,Buffer.of(0)])),/照合/);
});

test('Node requires an explicit Wasm verifier, with no crypto or network fallback',async()=>{
  const prior=process.env.KAGIROI_DAWN_PQC_WASM;
  try {
    delete process.env.KAGIROI_DAWN_PQC_WASM;
    await assert.rejects(pqKey(new Uint8Array(32)),/KAGIROI_DAWN_PQC_WASM/);
  } finally {
    if (prior!==undefined) process.env.KAGIROI_DAWN_PQC_WASM=prior;
  }
});
