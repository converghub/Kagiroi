import {bundleGeneration as build} from '../assets.mjs';
import {windowTitle} from '../dawn-parts.mjs';
import {openPath,readPath} from './cards.mjs';
import {demand} from './code.mjs';
import {activeRows,skipped} from './journal.mjs';

const node=(tag,text,id)=>{
  const n=document.createElement(tag);
  if (text) n.textContent=text;
  if (id) n.id=id;
  if (tag==='button') n.type='button';
  return n;
};
const num=n=>n.toLocaleString('ja-JP');

// A route is evidence about a lineage, never a request to skip steps,
// rewind the user's desk or retry a locally failed implementation.
export function nextStep(view,route) {
  const active=activeRows(view);
  if (active.length!==view.depth || active.slice(0,route.length).some((r,i)=>
      r.evidence.base.id!==route[i].source[0] || r.evidence.winner!==route[i].source[1]))
    return {note:'途中で手元と違う案に進んでいます。今の実装を維持します。'};
  const next=route[active.length];
  if (!next) return {note:'この手順はすべて引き継いでいます。'};
  if (view.id!==next.source[0]) return {note:'直前の実装が一致しません。'};
  if (skipped(view).includes(next.source[1])) return {note:'試したことのある案です。繰り返しません。'};
  if (view.rows.length>=64) return {note:'この端末で記録できる上限に達しました。'};
  return {next,note:'第 '+next.route[0]+' 世代の案を地元の3案と比べます。同じコードは一度だけ測ります。'+
    '合格した中で最良の1案を採用し、このブラウザに署名と比較結果を保存します。'};
}

export function showPost(compiler,signer,outer) {
  if (document.getElementById('compiler-post')) return;
  const dialog=node('dialog',null,'compiler-post');
  dialog.className='dawn-window kr kr-report kr-mail';
  dialog.setAttribute('aria-label','計算工房の手紙');
  const life=new AbortController(), {signal}=life;
  const top=windowTitle('計算工房の手紙',()=>dialog.close());
  const outgoing=node('section'), incoming=node('section');
  const make=node('button','今の手順に署名する','compiler-send');
  const save=node('a','手紙を保存','compiler-save');
  save.hidden=true;
  outgoing.append(node('h2','手順を渡す'),node('p',
    '採用中の手順、配布版とコードの指紋、固定試験の容量・命令数、街の公開鍵と署名を含めます。'+
    '入力内容や日時は含みません。初回にこのブラウザに鍵を保存します。同じ鍵の手紙は識別できます。'),make,save);
  const pick=node('input',null,'compiler-file');
  pick.type='file';
  pick.accept='.kagiroi';
  const fileLabel=node('label','手紙を選ぶ　.kagiroi');
  fileLabel.append(pick);
  const inspect=node('div'), note=node('p'), verdict=node('p',null,'compiler-verdict');
  verdict.setAttribute('role','status');
  const apply=node('button','次の1案を競わせて最良の実装を採用','compiler-try');
  apply.className='dawn-primary';
  apply.hidden=true;
  incoming.append(node('h2','手順を受け取る'),node('p',
    '同じ配布版の手紙を選ぶと、署名を確認し、全世代のコードを手元で組み立てて試します。'+
    '選ぶだけでは適用されません。署名は作者の身元や品質を保証しません。'),fileLabel,inspect,note,apply);
  dialog.append(top,outgoing,incoming,verdict);
  let working=false, route, url, sender, target;
  function discard() {
    if (url) URL.revokeObjectURL(url);
    url=sender=undefined;
    save.hidden=true;
    save.removeAttribute('href');
  }
  function reset() {
    discard();
    route=target=undefined;
    apply.hidden=true;
    inspect.replaceChildren();
    note.textContent='';
  }
  function draw() {
    if (signal.aborted) return;
    const view=compiler.state();
    if (sender && view.id!==sender) discard();
    const locked=working || view.busy || !view.ready || !!view.study;
    make.disabled=locked || !view.depth;
    make.textContent=view.depth?'第 '+view.depth+' 世代までの手順に署名':'採用した案があると署名できます';
    pick.disabled=apply.disabled=locked;
    if (working && view.status==='visit')
      verdict.textContent='コードと実測値を照合中　'+view.stage.join(' / ');
    if (route) {
      const result=nextStep(view,route);
      note.textContent=result.note;
      target=result.next;
      apply.hidden=!target;
    }
  }
  async function handle(action) {
    if (working || signal.aborted) return;
    working=true;
    draw();
    try { await action(); }
    catch {
      reset();
      verdict.textContent='照合できなかったため中止しました。配布版、署名、手順、工房の状態を確認してください。';
      dialog.dataset.state='invalid';
    } finally { working=false;draw(); }
  }
  async function verify(text,steps) {
    signal.throwIfAborted();
    const receipt=await compiler.inspectDelivery(text,signal);
    demand(receipt.length===steps.length && receipt.tip===steps.at(-1).source[1] &&
      receipt.stamp===steps.at(-1).digest);
    signal.throwIfAborted();
  }
  make.onclick=()=>handle(async()=>{
    reset();
    const before=compiler.state();
    verdict.textContent='採用中の手順に署名しています…';
    dialog.dataset.state='signing';
    const atlas=await signer();
    const text=await atlas.signCompiler(before.rows[0].evidence.base.id,before.id,signal);
    const steps=await readPath(text,build);
    await verify(text,steps);
    demand(before.depth===steps.length && steps.at(-1).source[1]===before.id && before.id===compiler.state().id);
    sender=before.id;
    url=URL.createObjectURL(new Blob([text],{type:'application/octet-stream'}));
    save.download='kagiroi-steps-'+sender.slice(0,12)+'.kagiroi';
    save.href=url;
    save.hidden=false;
    verdict.textContent=steps[0].name+' の手紙　'+num(text.length)+' B。ファイルは端末内に保存できます。';
    dialog.dataset.state='signed';
    save.focus();
  });
  pick.onchange=()=>{
    const file=pick.files?.[0];
    if (!file) return;
    pick.value='';
    void handle(async()=>{
      reset();
      verdict.textContent='署名と配布版を確認しています…';
      dialog.dataset.state='reading';
      const {text,route:steps}=await openPath(file,build);
      await verify(text,steps);
      route=steps;
      const first=route[0], last=route.at(-1);
      const delta=first.report[1]+first.report[2]-last.report[4]-last.report[5];
      const detail=node('details');
      detail.append(node('summary','公開鍵の指紋と各世代の差分'),node('code',first.id));
      for (const {route:[i],source:[,id,edits],report:[b,k,o,a,p,q]} of route) {
        detail.append(node('p','第 '+i+' 世代　'+edits.length+' 関数 ・ '+num(k+o-p-q)+' 命令、'+
          num(b-a)+' B 減'),node('code',id));
      }
      inspect.append(node('h3',first.name+' から '+route.length+' 世代の手順'),
        node('p','起動版から '+num(delta)+' 命令、'+num(first.report[0]-last.report[3])+
          ' B 減。起動とアプリ操作768回の試験で制御命令を除き集計。'),detail);
      dialog.dataset.state='verified';
      verdict.textContent='全世代の署名、コード、実測値と起動版との応答・メモリの一致を確認しました。';
    });
  };
  apply.onclick=()=>handle(async()=>{
    const before=compiler.state(), step=target;
    demand(step && step===nextStep(before,route).next);
    verdict.textContent='親と各案をこの端末で計測中です。閉じてもこの比較は続きます。';
    dialog.dataset.state='racing';
    await compiler.accept(step.token);
    const after=compiler.state(), row=after.rows.at(-1);
    demand(after.rows.length===before.rows.length+1 && row.evidence.visiting?.token===step.token);
    const adopted=row.state==='selected' && row.evidence.winner===after.id;
    const joined=adopted && after.id===step.source[1];
    dialog.dataset.state=joined?'shared':adopted?'local':'kept';
    verdict.textContent=(joined?'手紙と同じ案を採用しました。':adopted?'地元の案を採用しました。':'採用を見送りました。')+
      '「記録と差分」で比較を確認できます。';
  });
  function dispose() {
    reset();
    life.abort();
    dialog.remove();
  }
  compiler.observe(draw,signal);
  outer.addEventListener('abort',dispose,{once:true,signal});
  dialog.addEventListener('close',dispose,{once:true,signal});
  document.body.append(dialog);
  draw();
  dialog.showModal();
}
