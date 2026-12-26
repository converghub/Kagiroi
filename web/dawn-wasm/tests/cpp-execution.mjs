// node web/dawn-wasm/tests/cpp-execution.mjs KIT.tar.gz [synthetic-cases.json]
import {readFile} from 'node:fs/promises';
import assert from 'node:assert/strict';
import {loadKit,distribution,digest} from '../site/cpp/sdk.mjs';
import {compile,evaluate} from '../site/cpp/compiler.mjs';
import {compete} from '../site/cpp/compare.mjs';

const path=process.argv[2], additional=process.argv[3];
const sample=await readFile(new URL('../../../libraryOS/displayos/cpp/summary.cpp',import.meta.url),'utf8');
const kit=await loadKit(await readFile(path));
const vectors=['','\n','a','か\u3099','\t- [ ] 🍊\n- [x]\n- [X]済み','- [ ]','- [x', '😀'.repeat(1536),
  '    - [x] \n - [ ]\n\n- [\tx]', ' \u3000- [ ] 全角', '漢'.repeat(2048)];
function expected(text) {
  const lines = text.split('\n');
  if (!lines.at(-1)) lines.pop();
  const count = re=>lines.filter(line=>re.test(line)).length;
  return {text,lines:lines.length,characters:[...text].length,todo:count(/^[ \t]*- \[ \]/),done:count(/^[ \t]*- \[[xX]\]/)};
}
const cases=vectors.map(expected);
let independent=0;
if (additional) {
  const extra=JSON.parse(await readFile(additional,'utf8')).cases;
  assert.ok(extra.length && extra.length<=256);
  for (const row of extra) {
    assert.deepEqual(row,expected(row.text));
    cases.push(row);
    independent++;
  }
}
const evidence={role:'diagnostic_fallback',acceptance_eligible:false,release_proof:false,direct_merge:false,
  sdk:distribution.sha256,node:process.version,independent,inputs:cases.length,
  cases:await digest(new TextEncoder().encode(JSON.stringify(cases))),programs:[]};
for (const level of ['0','1','2','3','z']) {
  const p=await compile(kit,sample,level);
  assert.equal(p.diagnostics,'');
  for (const c of cases) {
    const {out,err,status}=evaluate(p,c.text);
    const line=c.lines+' 行  '+c.characters+' 文字\n未完了 '+c.todo+' 件  完了 '+c.done+' 件\n';
    assert.equal(status,0);
    assert.deepEqual(out,new TextEncoder().encode(line));
    assert.equal(err.length,0);
  }
  evidence.programs.push({level,source:p.source,id:p.id,size:p.image.length,passed:cases.length});
}
const fail = async (program,reason)=>assert.rejects(compile(kit,program),reason);
await fail('int main(){missing;}',/missing/);
await fail('#include "/etc/passwd"\nint main(){}',/file not found/);
await fail('extern int missing(); int main(){return missing();}',/undefined symbol/);
const io=await compile(kit,'#include <cstdio>\n#include <cstdlib>\nint main(){return std::getenv("HOME")||std::fopen("/work/main.cpp","r")||std::fopen("out","w")?1:0;}');
assert.equal(evaluate(io,'').status,0);
const overflow=await compile(kit,'#include <cstdio>\nint main(){for(int i=0; i<70000; ++i) putchar(97);}');
assert.throws(()=>evaluate(overflow,''),/64 KiB/);
const failure=await compete(kit,'int main(){return 4;}','',true,null,()=>{});
assert.equal(failure.status,4);
assert.equal(failure.level,null);
assert.equal(failure.image,undefined);
const wrong=await compete(kit,'#ifdef __OPTIMIZE_SIZE__\nint main(){return 1;}\n#else\nint main(){}\n#endif','',true,null,()=>{});
assert.equal(wrong.rows[2].issue,'結果が異なります');
assert.notEqual(wrong.level,'z');
console.log(JSON.stringify({...evidence,negative_controls:7,completed:true},null,2));
