import {test} from 'node:test';
import assert from 'node:assert/strict';
import {checkLibraries,identify,limit} from '../site/foreign/format.mjs';
import {inspectKex} from '../site/foreign/kex.mjs';
import {executable,withLibraries} from '../site/foreign/elf.mjs';

test('the program grant is checked before each library lookup or directory read',()=>{
  const calls=[];
  let active=22;
  const files={get(owner,path){
    assert.equal(path,executable);
    if (owner!==active) throw Error('released');
    return 'program';
  }};
  const get=files.get;
  const system={get:(...a)=>calls.push(a),entries:(...a)=>calls.push(a)};
  const root=withLibraries(files,system,1);
  assert.equal(root.get(22,executable),'program');
  root.get(22,'/lib/ld.so',false);
  root.entries(22,'/lib');
  active=0;
  assert.throws(()=>root.get(22,'/lib/libc.so'),/released/);
  assert.throws(()=>root.entries(22,'/'),/released/);
  assert.deepEqual(calls,[[1,'/lib/ld.so',false],[1,'/lib']]);
  assert.equal(get,files.get);
});

test('recognition is byte based, bounded, and gives no right to install or run',async ()=>{
  const pe=Buffer.alloc(256);
  pe.write('MZ');
  pe.writeUInt32LE(64,60);
  pe.write('PE',64);
  pe.writeUInt16LE(0x14c,68);
  pe.writeUInt16LE(1,70);
  pe.writeUInt16LE(96,84);
  pe.writeUInt16LE(2,86);
  pe.writeUInt16LE(0x10b,88);
  assert.equal(identify(pe).route,'win32');
  assert.throws(()=>identify(pe.subarray(0,223)),/ヘッダー/);
  pe.writeUInt16LE(0x2002,86);
  assert.equal(identify(pe).route,null);
  pe.writeUInt32LE(0xffffffff,60);
  assert.throws(()=>identify(pe),/ヘッダー/);
  const elf=Buffer.alloc(120);
  elf.set([127,69,76,70,2,1,1]);
  elf.writeUInt16LE(2,16);
  elf.writeUInt16LE(183,18);
  for (const [p,n] of [[20,1],[24,8192],[32,64],[52,64],[54,56],[56,1],[64,1],[68,5]])
    elf.writeUInt32LE(n,p);
  assert.equal(identify(elf).route,'elf');
  assert.throws(()=>identify(elf.subarray(0,119)),/ヘッダー/);
  elf.writeBigUInt64LE(1n<<63n,96);
  assert.throws(()=>identify(elf),/ヘッダー/);
  elf.writeUInt16LE(62,18);
  assert.equal(identify(elf).route,null);
});

test('x64 dependencies are explicit, bounded and use the platform name rules',()=>{
  const entry=(name,size=96)=>({name,size});
  checkLibraries('win64',limit,[entry('Layer.DLL'),entry('letter.dll')]);
  checkLibraries('linux64',limit,[entry('libA.so.2'),entry('liba.so.2'),entry('libstdc++.so.6')]);
  checkLibraries('linux64',limit,[entry('lib.so',limit)]);
  assert.throws(()=>checkLibraries('win64',128,[entry('a.dll'),entry('A.DLL')]),/同じ/);
  assert.throws(()=>checkLibraries('linux64',128,[entry('a'),entry('a')]),/同じ/);
  for (const name of ['','-name','/file.so','x/y.so','x\\y.dll','..','a\0.dll','a'.repeat(129)])
    assert.throws(()=>checkLibraries('linux64',128,[entry(name)]),/ライブラリ名/);
  assert.throws(()=>checkLibraries('win64',128,[entry('a.exe')]),/DLL/);
  assert.throws(()=>checkLibraries('elf',128,[entry('a')]),/x86-64/);
  for (const n of [0,63,NaN,Infinity,limit+1])
    assert.throws(()=>checkLibraries('linux64',128,[entry('lib',n)]),/バイト/);
  assert.throws(()=>checkLibraries('linux64',limit,[entry('a',limit),entry('b')]),/合計/);
  assert.throws(()=>checkLibraries('linux64',limit,Array.from({length:33},(_,i)=>entry('lib'+i))),/32 ファイル/);
});

test('a KEX label and plausible length give no right to install or run',async()=>{
  const image=Buffer.alloc(104);
  image.write('KEX1');
  image.writeUInt16LE(1,4);
  image.writeUInt16LE(2,6);
  image.writeUInt32LE(104,12);
  assert.equal(identify(image).route,null);
  await assert.rejects(inspectKex(image),/照合/);
  image.writeUInt16LE(2,4);
  assert.equal(identify(image).route,'inspect');
  await assert.rejects(inspectKex(image),/照合/);
  image.writeUInt16LE(1,6);
  assert.equal(identify(image).route,'inspect');
  image.writeUInt16LE(0,6);
  assert.throws(()=>identify(image),/ヘッダー/);
  image.writeUInt16LE(1,6);
  image.writeUInt16LE(3,4);
  assert.throws(()=>identify(image),/ヘッダー/);
});
