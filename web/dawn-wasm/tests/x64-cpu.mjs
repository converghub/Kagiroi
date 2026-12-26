// Byte-exact checks outside a textarea. Arguments are a prepared CPU module,
// filter-fixtures.py output directory and optional independent synthetic cases.
// Never hand an input program to a host operating system.
import assert from 'node:assert/strict';
import {readFile} from 'node:fs/promises';
import {createHash} from 'node:crypto';
import {join} from 'node:path';
import {identify} from '../site/foreign/format.mjs';
import {Cpu,calls} from '../site/foreign/x64/machine.mjs';
import {execute,prepare,compare} from '../site/foreign/x64/run.mjs';

const [path,dir,vectors]=process.argv.slice(2);
const sha=b=>createHash('sha256').update(b).digest('hex');
const bytes=await readFile(path);
const module=await WebAssembly.compile(bytes);
assert.deepEqual(WebAssembly.Module.imports(module),[]);
const upper=text=>text.replace(/[a-z]/g,c=>c.toUpperCase());
const rows=vectors?JSON.parse(await readFile(vectors,'utf8')):
  ['', 'abc\n', '次へ\r\nabc\0', '\ufeff先頭', 'a'.repeat(96)+'🌏z','1'.repeat(65536)]
    .map((stdin,id)=>({stdin,id,stdout:upper(stdin)}));
assert.ok(rows.length>0 && rows.length<=256);
const ids=new Set();
for (const {id,stdin,stdout} of rows) {
  assert.ok(!ids.has(id) && Buffer.byteLength(stdin)<=65536);
  ids.add(id);
  assert.equal(stdout,upper(stdin));
}
const input='Hello, 日々のメモ · abc 🌏\n'.repeat(1600);
const evidence={role:'diagnostic_fallback',acceptance_eligible:false,release_proof:false,direct_merge:false,
  cpu:sha(bytes),vectors:sha(JSON.stringify(rows)),cases:rows.length,bytes:Buffer.byteLength(input)};
for (const [ext,route] of [['elf','linux64'],['exe','win64']]) {
  const image=await readFile(join(dir,'x86_64.'+ext));
  assert.equal(identify(image).route,null);
  assert.equal(identify(image,{x64:true}).route,route);
  const machines=[];
  for (const mode of ['interpreter','cached']) {
    const runs=[];
    for (const {id,stdin,stdout} of rows) {
      const r=execute(module,image,stdin,mode);
      assert.equal(r.status,0);
      assert.equal(r.stderr.length,0);
      assert.deepEqual(r.unsupported,[]);
      assert.ok(Buffer.from(stdout).equals(r.stdout),'output mismatch '+id);
      assert.ok(r.cacheHits<=r.instructions);
      if (mode==='interpreter') assert.equal(r.cacheHits,0);
      runs.push({id,instructions:r.instructions,apiCalls:r.apiCalls,hits:r.cacheHits,sha256:sha(r.stdout)});
    }
    machines.push({mode,runs});
  }
  const trial=compare(module,image,input);
  assert.ok(Buffer.from(upper(input)).equals(trial.stdout));
  assert.equal(trial.report.converted,true);
  assert.equal(trial.report.timings.length,12);
  evidence[ext]={image:sha(image),machines,report:trial.report};
  assert.throws(()=>execute(module,image,'あ'.repeat(21846)),/64 KiB/);
  for (const n of [15,64,128,512]) assert.throws(()=>prepare(module,image.subarray(0,n)));
  const altered=Buffer.from(image);
  if (ext==='elf') {
    const start=Number(altered.readBigUInt64LE(32));
    const positions=Array.from({length:altered.readUInt16LE(56)},(_,i)=>start+56*i);
    const code=positions.find(i=>altered.readUInt32LE(i)===1 && (altered.readUInt32LE(i+4)&1));
    for (const [p,value] of [[code+4,7],[code,3],[code+40,0],[code+48,13],[24,0x1000]]) {
      const bad=Buffer.from(image);
      bad.writeUInt32LE(value,p);
      assert.throws(()=>prepare(module,bad));
    }
  } else {
    const opt=image.readUInt32LE(60)+24,section=opt+image.readUInt16LE(opt-4);
    for (const [p,value] of [[opt+16,0],[opt+32,7],[opt+56,65535],[opt+68,2],[opt+120,4096],
      [section+36,0xe0000020],[section+40+12,image.readUInt32LE(section+12)]]) {
      const bad=Buffer.from(image);
      bad.writeUInt32LE(value,p);
      assert.throws(()=>prepare(module,bad));
    }
    const i=altered.indexOf('ReadFile\0');
    assert.ok(i>0);
    altered[i]=88;
    assert.throws(()=>prepare(module,altered),/Windows API/);
  }
}

const cpu=new Cpu(module,true);
const p=0x100000000;
cpu.map(p,8192);
assert.throws(()=>cpu.map(p,4096));
assert.throws(()=>cpu.map(0,4096));
assert.throws(()=>cpu.map(calls,4096));
assert.throws(()=>cpu.map(p+0x10000,128*1024*1024));
assert.throws(()=>cpu.seal(p,4096,5));
assert.throws(()=>cpu.seal(p,8192,7));
assert.equal(cpu.release(p,4096),false);
cpu.seal(p,8192,5);
assert.equal(cpu.release(p,8192),false);
const dataPage=p+8192;
for (let i=0;i<1025;i++) {
  cpu.map(dataPage,4096);
  cpu.write(dataPage,Uint8Array.of(1));
  assert.equal(cpu.release(dataPage,4096),true);
  assert.throws(()=>cpu.read(dataPage,1));
}
cpu.map(dataPage,4096);
cpu.seal(dataPage,4096,0);
assert.throws(()=>cpu.read(dataPage,1));
assert.equal(cpu.release(dataPage,4096),false);
assert.throws(()=>cpu.seal(p,8192,1));
assert.throws(()=>cpu.write(p,Uint8Array.of(0)));
assert.throws(()=>cpu.read(p+8192,1));
assert.throws(()=>cpu.read(p,65537));
console.log(JSON.stringify(evidence,null,2));
