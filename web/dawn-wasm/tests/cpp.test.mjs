import {test} from 'node:test';
import assert from 'node:assert/strict';
import {compile} from '../site/cpp/compiler.mjs';
import {execute,sources} from '../site/cpp/wasi.mjs';
import {checkKit,distribution} from '../site/cpp/sdk.mjs';

test('source and SDK are immutable even for a stale compiler descriptor',()=>{
  const sdk = new Map([['/lib/a.a',Uint8Array.of(1,2,3)]]);
  const fs = sources(sdk,'int n;');
  for (const name of ['/work/main.cpp','/lib/a.a','/work/../lib/a.a','/tmp/a/b','/other'])
    assert.equal(fs.writable(name),false);
  assert.ok(fs.resize(fs.entries.get('/lib/a.a'),4));
  assert.throws(()=>fs.product('main.cpp'));
  const f=fs.create('/work/main.o');
  assert.equal(fs.resize(f,4),0);
  f.bytes.fill(27);
  const copy=fs.product('main.o');
  assert.equal(fs.resize(f,0),0);
  assert.equal(fs.resize(f,5),0);
  assert.deepEqual(copy,Uint8Array.of(27,27,27,27));
  assert.deepEqual(fs.product('main.o'),new Uint8Array(5));
  assert.ok(fs.resize(f,17*1024*1024));
});
test('rejects a foreign kit, empty or oversized source and arbitrary compiler flags',async()=>{
  await assert.rejects(checkKit(new Uint8Array(64)),/開発キット/);
  await assert.rejects(checkKit(new Uint8Array(distribution.bytes)),/開発キット/);
  for (const text of ['','日本語'.repeat(8192),'abc\0def'])
    await assert.rejects(compile({},text),/ソース/);
  await assert.rejects(compile({},'int n;','-DOTHER'),/ソース/);
  assert.throws(()=>execute(new WebAssembly.Module(Uint8Array.of(0,97,115,109,1,0,0,0)),[]),/起動/);
});
