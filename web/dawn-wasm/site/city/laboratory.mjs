import { loadFace } from './outline.mjs';
import { assertPlan, width, height, presentNote, equalPixels, sameLayout } from './painter.mjs';
import { initial, createTask } from '../workspace.mjs';
import { beginUpdate } from './timing.mjs';

const bytes = width * height * 4;
function samples(run) {
  // This program never receives the real document. Exercise IME revisions,
  // same-count changes, new metrics, theme changes and a fresh layout.
  const note = initial(), drafts = ['か','かぎ','かぎろい','陽炎','かぎろい','かぎろい\n'];
  const todo = createTask('未完了の項目を数えるパネルを作って、画面の左側に置いて');
  const progress = createTask('完了率と文字数を表示するパネルを作って、画面の右側に置いて');
  const task = '- [ ] ' + run.slice(0, 8);
  return [
    ...drafts.map(text => ({ ...note, note:text })),
    ...['', '描', '描画', '描画を', '描画を試す', '\n- [ ] 検証'].map(s => ({ ...note, ...todo, note:task+s })),
    ...['一', '二', '二番', '二番目', '二番め', '朝', '昼'].map(s =>
      ({ ...note, ...progress, light:'aurora', note:task+'\n- [x] '+s })),
    { ...note, light:'ember', note:task },
    { ...note, light:'ember', note:'操作を戻す' },
    { ...note, note:'保存前の文' }
  ];
}

function replica(module, plan, canvas) {
  const worker = new Worker(new URL('./lab-worker.mjs', import.meta.url), { type:'module' });
  const ctx = canvas.getContext('2d', {willReadFrequently:true});
  let id = 0;
  function send(data) {
    return new Promise((resolve,reject) => {
      const ticket = id++;
      const timer = setTimeout(() => reject(Error('比較用の描画が時間内に終わりませんでした。')), 6000);
      const stop = message => { clearTimeout(timer); reject(Error(message)); };
      worker.onerror = () => stop('比較用のウィンドウを開けませんでした。');
      worker.onmessageerror = () => stop('比較結果を復元できませんでした。');
      worker.onmessage = ({data:reply}) => {
        clearTimeout(timer);
        if (reply.id !== ticket || reply.error) stop(reply.error || '異なる描画応答です。');
        else resolve(reply);
      };
      worker.postMessage({ ...data, id:ticket });
    });
  }
  return {
    open:face => send({module,plan,face}),
    async input(input) {
      const start = performance.now();
      const result = await send({input});
      presentNote(ctx,result);
      const submitMs = performance.now()-start;
      const refreshMs = await nextPaint(start);
      const pixels = ctx.getImageData(0,0,width,height).data;
      return { ...result, pixels, submitMs, refreshMs, sent:result.pixels.byteLength };
    },
    stop:() => worker.terminate()
  };
}
function nextPaint(start) {
  return new Promise((resolve,reject) => {
    const token = requestAnimationFrame(() => {
      clearTimeout(timer);
      if (document.hidden) reject(Error('手前のタブで比較してください。'));
      else resolve(performance.now()-start);
    });
    const timer = setTimeout(() => {
      cancelAnimationFrame(token);
      reject(Error('画面の更新を待てませんでした。'));
    }, 3000);
  });
}
const quantile = (values,q) => [...values].sort((a,b) => a-b)[Math.ceil(q*values.length)-1];
const total = a => a.reduce((s,v)=>s+v,0);
export const repetitions=6;
function summary(rows, actions, rounds) {
  if (rows.length!==actions*rounds) throw Error('試験の操作が足りません。');
  const spent = rows.map(r=>r.submitMs);
  // A single operation can complete within the browser's clock tick. Repeat
  // the complete input sequence (not the same edit in place), averaging only
  // like-for-like observations. Never discard or replace a zero reading.
  const means=Array.from({length:actions},(_,i)=>
    total(rows.filter(r=>r.action===i).map(r=>r.submitMs))/rounds);
  return { median:quantile(means,.5), rawMedian:quantile(spent,.5), p95:quantile(spent,.95), total:total(spent),
    nextFrame:quantile(rows.map(r=>r.refreshMs),.95), bytes:total(rows.map(r=>r.sent)), rows };
}

export function compareTimings(times,actions) {
  const [before,after]=times.map(rows=>summary(rows,actions,repetitions));
  for (const [arm,rows] of times.entries()) {
    for (const [n,r] of rows.entries()) {
      const action=n%actions, first=(action+Math.floor(n/actions))%2;
      if (r.action!==action || r.first!==first || !Number.isFinite(r.submitMs) || r.submitMs<0 ||
          !Number.isFinite(r.refreshMs) || r.refreshMs<r.submitMs || !Number.isInteger(r.sent) ||
          r.sent<0 || r.sent>bytes || (!arm && r.sent!==bytes))
        throw Error('試験の順序か計測値が不正です。');
    }
  }
  const faster = before.median > after.median && after.median > 0 && before.total > after.total &&
    before.bytes >= after.bytes && [0,1].every(first => {
      const armTotal = rows => total(rows.filter(r=>r.first===first).map(r=>r.submitMs));
      return armTotal(before.rows) > armTotal(after.rows);
    });
  return {before,after,faster};
}

// Timings end at canvas submission. The next rendering opportunity is a
// separate observation, never evidence that photons reached a physical screen.
export async function experiment(module, plan, canvases, progress, signal, outline) {
  if (plan !== null) assertPlan(plan);
  const record = beginUpdate('display');
  const run = crypto.randomUUID();
  const actions = samples(run);
  const rounds=plan===null?1:repetitions, length=rounds*actions.length;
  const copies = [];
  let last, unchanged=0, region=0;
  const times = [[],[]];
  const check = () => {
    if (signal.aborted || document.hidden) throw Error('比較を中止しました。変更は適用していません。');
  };
  try {
    copies.push(replica(module,0,canvases[0]));
    if (plan !== null) copies.push(replica(module,plan,canvases[1]));
    const face = await loadFace(outline);
    await Promise.all(copies.map(c=>c.open(face)));
    // Both arms first paint a whole, identical baseline with a fresh context.
    const warm = await Promise.all(copies.map(c=>c.input(initial())));
    if (warm[1] && (!sameLayout(warm[0],warm[1]) || !equalPixels(warm[0].pixels,warm[1].pixels)))
      throw Error('最初のフレームが一致しません。');
    last = warm[0].pixels;
    for (let n=0;n<length;n++) {
      check();
      const i=n%actions.length;
      const first=(i+Math.floor(n/actions.length))%2;
      const seen = [];
      const order = copies.length === 1 ? [0] : first ? [1,0] : [0,1];
      progress(n+1, length);
      for (const arm of order) {
        // The previous input already waited for the next animation frame.
        // Do not spend an additional idle frame between consecutive inputs.
        const result = seen[arm] = await copies[arm].input(actions[i]);
        const {submitMs,refreshMs,sent} = result;
        times[arm].push({submitMs,refreshMs,sent,action:i,first});
        record('display',submitMs);
      }
      const start = performance.now();
      if (equalPixels(last,seen[0].pixels)) unchanged++;
      else region++;
      last=seen[0].pixels;
      if (seen[1] && (!sameLayout(seen[0],seen[1]) || !equalPixels(last,seen[1].pixels)))
        throw Error('操作 '+(n+1)+' で見た目または集計値が違います。採用できません。');
      record('compare',performance.now()-start);
    }
    check();
    if (plan===null) {
      const baseline=summary(times[0],actions.length,1);
      return { run, before:baseline.median, bytes, samples:length, unchanged, region, baseline };
    }
    return { run, plan, ...compareTimings(times,actions.length), samples:length, rounds, pixels:true };
  } finally {
    for (const copy of copies) copy.stop();
  }
}
