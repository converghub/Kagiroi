// Same bytes in the Web CPU and the locally built command. The fixture files
// are data only. The sole host program launched is this checkout's own kapp.
import assert from 'node:assert/strict';
import {spawnSync} from 'node:child_process';
import {createHash} from 'node:crypto';
import {readFile} from 'node:fs/promises';
import {resolve} from 'node:path';
import {fileURLToPath} from 'node:url';
import {execute} from '../site/foreign/x64/run.mjs';

const [fixtures,filterRows,...notes]=process.argv.slice(2);
const path=relative=>fileURLToPath(new URL('../../../out/cargo/'+relative,import.meta.url));
const command=path('release/kapp');
const compiled=await readFile(path('wasm32-unknown-unknown/release/dawn_x64.wasm'));
const sha=bytes=>createHash('sha256').update(bytes).digest('hex');
const cpu=await WebAssembly.compile(compiled);
assert.deepEqual(WebAssembly.Module.imports(cpu),[]);
function launch(args,input='') {
  const result=spawnSync(command,args,{input,timeout:20000,maxBuffer:128*1024,env:{LC_ALL:'C'}});
  assert.ifError(result.error);
  assert.equal(result.signal,null);
  return result;
}
const version=launch(['--version']).stdout.toString().trim();
assert.match(version,/^Kagiroi\/Dawn\/x64\/1\/[0-9a-f]{64}$/);
assert.ok(compiled.includes(Buffer.from(version)));
const report={role:'diagnostic_fallback',acceptance_eligible:false,release_proof:false,direct_merge:false,
  host:sha(await readFile(command)),cpu:sha(compiled),version,programs:{}};
const filters=JSON.parse(await readFile(filterRows,'utf8'));
assert.ok(filters.length>0 && filters.length<=256);
for (const {stdin,stdout} of filters) {
  assert.equal(stdout,stdin.replace(/[a-z]/g,c=>c.toUpperCase()));
}
const docs=[];
for (const path of notes) {
  const {cases}=JSON.parse(await readFile(path,'utf8'));
  assert.ok(cases.length>0 && cases.length<=256);
  for (const {text,lines,characters,todo,done} of cases) {
    docs.push({stdin:text,stdout:lines+' 行  '+characters+' 文字\n未完了 '+todo+' 件  完了 '+done+' 件\n'});
  }
}
assert.ok(docs.length);
const limit='A'.repeat(65536);
for (const name of ['x86_64.elf','x86_64.exe','notes-musl']) {
  const file=resolve(fixtures,name);
  const image=await readFile(file);
  const large=name==='notes-musl';
  const kind=name.endsWith('exe')?'PE32+':'ELF64';
  const inspect=launch(['--inspect',file]);
  assert.equal(inspect.status,0,inspect.stderr.toString());
  assert.ok(inspect.stdout.toString().startsWith(kind+' x86-64'));
  const samples=[];
  const cases=[...(large?docs:filters),{stdin:limit,stdout:large?'1 行  65536 文字\n未完了 0 件  完了 0 件\n':limit}];
  for (const {stdin,stdout} of cases) {
    const sample={input:sha(stdin),output:sha(stdout),bytes:Buffer.byteLength(stdin)};
    for (const cached of [false,true]) {
      const native=launch(cached?['--cached',file]:[file],stdin);
      const web=execute(cpu,image,stdin,cached?'cached':'interpreter');
      assert.equal(native.status,0,native.stderr.toString());
      assert.equal(native.status,web.status);
      assert.ok(native.stdout.equals(Buffer.from(stdout)));
      assert.ok(native.stdout.equals(web.stdout));
      assert.equal(native.stderr.length,0);
      assert.ok(native.stderr.equals(web.stderr));
      assert.deepEqual(web.unsupported,[]);
      const details={instructions:web.instructions,calls:web.apiCalls};
      if (!cached) Object.assign(sample,details);
      else {
        assert.equal(sample.instructions,details.instructions);
        assert.equal(sample.calls,details.calls);
      }
    }
    samples.push(sample);
  }
  const tooLong=launch([file],limit+'x');
  assert.equal(tooLong.status,125);
  assert.equal(tooLong.stdout.length,0);
  assert.match(tooLong.stderr.toString(),/65536/);
  const stdin=large?'- [x] 仕事\n- [ ] 予定\n'.repeat(80):'abc 🍊\n'.repeat(1500);
  const comparison=launch(['--compare',file],stdin);
  assert.equal(comparison.status,0,comparison.stderr.toString());
  assert.ok(comparison.stdout.equals(execute(cpu,image,stdin).stdout));
  assert.match(comparison.stderr.toString(),/12 runs.*instructions.*ABI calls/);
  report.programs[name]={image:sha(image),cases:samples.length,samples,comparison:comparison.stderr.toString()};
}
for (const other of ['i686.exe','aarch64.elf']) {
  const row=launch(['--inspect',resolve(fixtures,other)]);
  assert.equal(row.status,125);
  assert.equal(row.stdout.length,0);
}
console.log(JSON.stringify(report,null,2));
