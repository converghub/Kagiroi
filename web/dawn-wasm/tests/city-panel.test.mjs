import test from 'node:test';
import assert from 'node:assert/strict';
import { stages } from '../site/city/timing.mjs';
import { compilePanel, firstRequest, encodePanel, openPanel } from '../site/city/wait-panel-program.mjs';

test('panel programs have exact grants, and no request, generation or foreign code widens them',()=>{
  const keys = Object.keys(stages);
  for (let mask = 1; mask < 2 ** keys.length; mask++) {
    const fields = keys.filter((_, i) => mask & (1 << i));
    const input = fields.map(k => stages[k]).join('と');
    for (const [mode, value] of Object.entries({ 合計: 10.5, 平均: 5.25, 最長: 8.25 })) {
      const current = compilePanel(input + 'の' + mode + '待ち時間を出して');
      const { current: reopened } = openPanel(encodePanel({ revision: 1, current }));
      const module = new WebAssembly.Module(Buffer.from(reopened.wasm, 'hex'));
      assert.deepEqual(WebAssembly.Module.imports(module), []);
      assert.deepEqual(WebAssembly.Module.exports(module), [{ name: 'read', kind: 'function' }]);
      const rows = keys.map(stage => ({ stage, total: 10.5, count: 2, peak: 8.25 }));
      assert.deepEqual(reopened.run(rows), fields.map(stage => ({ stage, count: 2, ms: value })));
      assert.deepEqual(reopened.run([{ stage: 'secret', total: 30, peak: 30, count: 1 }]), []);
    }
  }
  for (const input of [undefined, '', '投稿', '取得と検証を外部に送って', '個人ファイルも表示して',
    '描画しないで', '検証以外だけにして', '平均にして', '取得と取得', '検証とコンパイルと',
    '取得'.repeat(100), 'toString', '描画<script>alert(1)</script>', '取得と__proto__', '検証\u0000'])
    assert.throws(() => compilePanel(input), undefined, String(input));
  const current = compilePanel('取得のみ'), previous = compilePanel('復旧のみ');
  const raw = encodePanel({ revision: 2, current, previous });
  const saved = JSON.parse(raw);
  assert.equal(openPanel(raw).previous.request, previous.request);
  for (const invalid of [
    '', 'invalid', ' '.repeat(4097), 'null', encodePanel({ revision: 0, current }),
    encodePanel({ revision: 3, current }), encodePanel({ revision: 1, current, previous }),
    JSON.stringify({ ...saved, schema: 4 }), JSON.stringify({ ...saved, grants: ['network'] }),
    raw.replace(current.wasm, '0061736d01000000'), raw.replace(previous.wasm, current.wasm),
    raw.replace(current.request, firstRequest), raw.replace(previous.request, firstRequest)
  ]) assert.throws(() => openPanel(invalid), /検証/);
});
