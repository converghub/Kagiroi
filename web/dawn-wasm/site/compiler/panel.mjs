import {comparison,windowTitle} from '../dawn-parts.mjs';
import {focus,priority,label as adviceName,partnerName,onDevice} from './partner.mjs';
import {showReport} from './report.mjs';
import {showAtelier,trades} from './atelier.mjs';

const make = (tag,text,style)=>{
  const e=document.createElement(tag);
  if (style) e.className=style;
  if (text) e.textContent=text;
  return e;
};
const copy = {
  starting:'起動したコードを確認中',ready:'計算の重複を探せます',restore:'保存した手順から再構築中',
  delivery:'署名と配布世代を確認中',visit:'共有された手順をこの端末で再試験中',
  rebuild:'見送った案も再実行中',
  watch:'入力の応答を観測中',watching:'採用した実装を見守っています',
  stopped:'作業の観測を終了しました',renewed:'復帰後の別案で作業を再開しました',
  capacity:'応答待ちが8件を超えたため、変更せずに終了しました',
  restored:'前回の実装を引き継ぎました',read:'関数を読み、使われた式を計測中',
  consult:'シオとコハクが負荷を調べています',advice:'4案目の方針が届きました',
  breed:'3つの集団で改善案を組み合わせています',
  build:'候補を組み立てています',check:'親と候補を同じ条件で実行中',
  round:'順序を入れ替えて計測中',verify:'元のコードと結果を照合中',install:'待機側を用意しています',
  advanced:'作業を引き継ぎました',returned:'一つ前の実装に戻しました',
  full:'試験の上限に達しました',end:'異なる候補がそろいませんでした',kept:'条件を満たす案がなく、現状を維持しました',
  recovered:'異常を検出し、前の実装で応答しました',failed:'比較を完了できず、採用を見送りました',
  other:'別のタブがこの工房を使っています',blocked:'変更を停止しました。起動記録と保存状態を確認してください。'
};
const modes=['演算優先','容量優先','両立'];
const fmt=n=>n.toLocaleString('ja-JP');
function linkButton(text,id,action) {
  const button=make('button',text);
  button.id=id;
  button.type='button';
  button.onmousedown=e=>e.preventDefault();
  button.onclick=action;
  return button;
}

function diagram(parent,rows,request) {
  parent.replaceChildren();
  const current=request?null:rows.at(-1);
  const e=current?.evidence;
  const list=make('ol');
  // Only show a fourth genetic implementation after it was actually
  // constructed. Its internal population is not a set of timed rivals.
  const names=request && request!=='genetic'?[...modes,partnerName({actor:request})]:
    e?.candidates.length===4?[...modes,e.search?'遺伝探索':e.advice?partnerName(e.advice):'旅人']:modes;
  if (names.length===4) list.className='kr-four';
  let visitor=0,winner=0;
  names.forEach((name,i)=>{
    const row=e?.candidates[i];
    const li=make('li');
    const guest=i<3 && row?.id && e.visiting?.source[1]===row.id;
    if (guest) visitor=i+1;
    const label=make('strong',name+(guest?' ＋ 旅人':''));
    const saving=(n,unit)=>fmt(Math.abs(n))+' '+unit+(n<0?' 増':' 減');
    const cost=row ? saving(e.base.bytes-row.bytes,'B') : ['命令の回数','コードの長さ','二つの積','共同案'][i];
    if (row?.id && row.id===e.winner) {
      winner=i+1;
      li.dataset.choice=current.state;
      label.append(make('small',current.state==='selected'?'採用':current.state==='pending'?'検証中':
        current.state==='returned'?'撤回':'除外'));
    } else if (row) {
      label.append(make('small','見送り'));
    }
    const metrics=make('span',cost);
    if (row) metrics.prepend(make('em',saving((e.base.typing??e.base).steps-(row.typing??row).steps,'命令')));
    li.append(make('b','ABCD'[i]),label,metrics);
    list.append(li);
  });
  const kind=names.length===3?0:names[3]==='旅人'?3:names[3]==='あなた'?2:names[3]==='Qwen4'?6:names[3]==='遺伝探索'?7:1;
  const phase={selected:1,pending:2,returned:3,rejected:4,failed:5,interrupted:5}[current?.state]??0;
  const a=e?.candidates.map(row=>(e.base.typing??e.base).steps-(row.typing??row).steps);
  const b=e?.candidates.map(row=>e.base.bytes-row.bytes);
  parent.append(comparison(list,[kind,phase,winner,visitor],a,b));
}

export function mountRuntimeMonitor(runtime) {
  const {compiler}=runtime;
  const abort=new AbortController(), {signal}=abort;
  const css=make('link');
  css.rel='stylesheet';
  css.href=new URL('./compiler.css',import.meta.url).href;
  const panel=make('aside',null,'dawn-window kr');
  panel.id='compiler';
  panel.setAttribute('aria-label','Kagiroi の計算工房');
  const bar=windowTitle('計算工房'), version=make('b');
  bar.append(make('span','この端末で試験'),version);
  const heading=make('h3');
  heading.setAttribute('role','status');
  const detail=make('p',null,'kr-lead');
  const chart=make('div',null,'kr-tree');
  const cost=make('div',null,'kr-cost');
  const line=make('div',null,'kr-line'), status=make('span',null,'dawn-status'), work=make('span');
  line.append(status,work);
  const foot=make('p','良い案だけを稼働中に交換し、手順をこのブラウザに保存します。通常起動には適用しません。','kr-foot');
  const compare=n=>partner.value==='genetic'?compiler.breed(n):compiler.compare(n);
  const play=linkButton('3案を比較して採用','compiler-run',()=>compare(1));
  const grow=linkButton('3世代続ける','compiler-grow',()=>compare(3));
  play.className='dawn-primary';
  const commands=make('div',null,'toolbar kr-buttons');
  commands.append(play,grow);
  const partner=make('select');
  partner.id='compiler-partner';
  partner.autocomplete='off';
  const option=(value,text)=>{
    const el=make('option',text);
    el.value=value;
    partner.append(el);
  };
  option('','標準の3案');
  option('genetic','遺伝探索　3集団で改良する');
  option('qwen4','Qwen4-35B-A3B に頼む（このMac）');
  option('apple','シオとコハクに頼む（Apple）');
  for (const [where,target] of Object.entries(focus)) {
    for (const [what,rule] of Object.entries(priority)) option(where+'-'+what,'自分で指定　'+target+' ・ '+rule);
  }
  const pref=make('label','入力の研究','row kr-mentor');
  pref.append(partner);
  const study=linkButton('入力から改善する','compiler-study',()=>compiler.observeEdits(partner.value));
  partner.onchange=update;
  const notice=make('p',null,'kr-caption');
  notice.id='compiler-consent';
  study.setAttribute('aria-describedby',notice.id);
  partner.setAttribute('aria-describedby',notice.id);
  const barStudy=make('div',null,'toolbar kr-watch');
  barStudy.append(study,notice);
  const log=linkButton('記録と差分','compiler-log',()=>showReport(compiler.state()));
  const visit=linkButton('街の工房へ','compiler-visit',()=>{location.hash='city/compiler';});
  const undo=linkButton('前の実装へ戻る','compiler-undo',()=>compiler.withdraw());
  const links=make('div',null,'toolbar kr-links');
  let signer;
  const mail=linkButton('手順を渡す・受け取る','compiler-mail',async()=>{
    mail.disabled=true;
    try {
      const {showPost}=await import('./post.mjs');
      if (!signal.aborted) showPost(compiler,signer,signal);
    } catch { foot.textContent='手順を確認する画面を開けませんでした。'; }
    finally { update(); }
  });
  links.append(log,mail,visit,undo);
  const research=make('section',null,'kr-research');
  research.append(pref,barStudy);
  panel.append(bar,heading,detail,chart,cost,line,commands,research,links,foot);
  let frame,shown=false,lastEvent,request;
  function draw() {
    frame=0;
    panel.hidden=!shown || !['#notes','#native'].includes(location.hash);
    if (panel.hidden) return;
    const v=compiler.state(), state=runtime.continuity(), w=runtime.workStatus();
    const active=v.rows.findLast(row=>row.state==='selected');
    const initial=v.rows[0]?.evidence.base;
    const now=active?.evidence.candidates.find(c=>c.id===v.id);
    const latest=v.rows.at(-1);
    const busy=v.busy || !v.ready;
    panel.dataset.phase=v.status;
    panel.dataset.version=String(v.depth);
    panel.dataset.active=v.id ?? '';
    panel.dataset.mirrored=String(state.mirrored);
    panel.dataset.recovered=String(state.recovered);
    panel.dataset.attempts=String(v.rows.length);
    panel.dataset.busy=String(busy);
    version.textContent=v.depth?'第 '+v.depth+' 世代':'起動版';
    const title=v.status==='consult' && v.study?.mentor==='qwen4'?'Qwen4 が入力の負荷を調べています':copy[v.status];
    heading.textContent=(v.study?.phase==='repair' && v.status!=='recovered'?'復帰後 ・ ':'')+
      title+(v.status==='round'?'　'+v.stage+' / 5':v.status==='watch'?'　'+v.study.events+' / 4':
        ['rebuild','visit'].includes(v.status)?'　'+v.stage.join(' / '):'');
    detail.textContent=!v.rows.length?'カーネルと OrchestratorOS を読み、繰り返す計算をまとめます。':
      '直近の比較　'+latest.evidence.inventory.kernel.functions+' ＋ '+
        latest.evidence.inventory.orchestrator.functions+' 関数を解析';
    if (v.study?.events) detail.textContent='入力の応答　最長 '+v.study.peak+' ms ・ 16.7 ms 超 '+
      v.study.slow+' 回 ・ 応答待ち 最大 '+v.study.width+' 件';
    if (v.status==='consult') detail.textContent='応答1,024件の命令数　カーネル '+
      fmt(v.stage.kernel)+' ／ OrchestratorOS '+fmt(v.stage.orchestrator);
    if (v.study?.phase==='guard' && latest?.evidence.advice)
      detail.textContent=adviceName(latest.evidence.advice)+'を重視';
    const search=latest?.evidence.search;
    if (search && !v.busy && (!v.study || v.study.phase==='guard')) {
      detail.textContent=search.epochs?
        '遺伝探索　'+fmt(search.unique)+' 通りを予測 ・ '+latest.evidence.candidates.length+' 案を実行':
        '入力処理を軽くできる変更が残っていません。';
    }
    if (v.study?.phase==='repair') {
      const fault=latest?.returned?.receipt;
      if (fault) detail.textContent='医師が '+(fault.part==='kernel'?'カーネル':'OrchestratorOS')+
        ' の '+fault.operation+' で異常を確認。該当側の変更を除外して再試験中です。';
    }
    if (v.status==='renewed' && latest?.evidence.faults) {
      const faults=latest.evidence.faults;
      detail.textContent='医師が別案を検証。故障した版で変えた '+faults.at(-1).avoid.length+
        ' 関数を避け、応答とメモリの一致を確認しました。';
    }
    const studyRequest=['watch','measure'].includes(v.study?.phase)?v.study.mentor:null;
    if (lastEvent!==latest || !chart.childElementCount || request!==studyRequest) {
      request=studyRequest;
      diagram(chart,v.rows,studyRequest);
      lastEvent=latest;
    }
    cost.hidden=!now;
    if (now) cost.textContent='起動版から '+fmt(initial.steps-now.steps)+' 命令、'+fmt(initial.bytes-now.bytes)+' B 減';
    if (now?.typing) cost.textContent='入力の応答処理　'+
      fmt(active.evidence.base.typing.steps-now.typing.steps)+' 命令減 ／ 1,024 回';
    const elapsed=v.last?.totalMs ?? v.last?.pauseMs;
    const timer=typeof elapsed==='number' ? ' ・ '+(v.last.reason?'復帰 ':'保存と切替 ')+elapsed.toFixed(2)+' ms' : '';
    status.textContent=(state.mirrored?'待機側と照合中':state.blocked?'同期停止':state.recovered?'復帰済み':'単独で稼働')+timer;
    status.dataset.issue=String(state.blocked || state.recovered);
    work.textContent=(w.converting?'変換中':'入力')+' '+w.acknowledged+' / '+w.sent;
    const locked=busy || !w.canUpdate || v.status==='end' || v.status==='full';
    play.disabled=grow.disabled=locked || !!v.study;
    const breed=partner.value==='genetic';
    play.textContent=breed?'遺伝探索で比較':request || (v.study?.phase==='guard' && latest?.evidence.advice)?
      '4案の比較と採用':'3案を比較して採用';
    grow.textContent=breed?'3世代改良する':'3世代続ける';
    study.disabled=locked;
    partner.disabled=locked || !!v.study;
    study.textContent=v.study?'観測を終了':'入力から改善する';
    study.setAttribute('aria-pressed',String(!!v.study));
    notice.textContent=v.study?.phase==='guard'?'この版が故障したときだけ、別案を1回試します。タブを閉じると終了します。':
      '入力4回の負荷から1回改善し、故障時に1回再試行。本文は使いません。';
    if (partner.value && v.study?.phase!=='guard') {
      notice.textContent=breed?
        '上のボタンは模擬入力で4案を比較。入力から改善するときは4回の負荷を測り、故障時に1回再探索します。本文は使いません。':
        '入力4回を測り4案を比較。故障時の再試行は1回。'+(onDevice(partner.value)?
        'このMacのモデルに命令数・候補数・削減見込みだけを1回渡します。':'指定した方針で4案目を作ります。本文は使いません。');
    }
    if (v.status==='failed' && onDevice(partner.value))
      notice.textContent='このMacで住人用サーバーとオンデバイスモデルが利用できるか、記録を確認してください。';
    undo.disabled=busy || !w.canUpdate || !v.depth;
    visit.hidden=!v.ready || !v.depth;
    mail.disabled=busy || !signer || !w.canUpdate || !!v.study;
    log.disabled=!latest;
    foot.textContent=v.status==='full'?'この試験の記録枠を使い切りました。記録は保持します。':
      '合格した案だけを稼働中に交換し、このブラウザに保存します。'+
      (now?'命令数は試験用の起動と768回のアプリ操作で計測。':'通常起動には適用しません。');
  }
  function update() {
    if (!frame && !signal.aborted) frame=requestAnimationFrame(draw);
  }
  compiler.observe(update,signal);
  runtime.observe(update,signal);
  addEventListener('hashchange',update,{signal});
  const close=()=>{
    abort.abort();
    cancelAnimationFrame(frame);
    compiler.close();
    panel.remove();
    css.remove();
  };
  addEventListener('pagehide',close,{signal,once:true});
  css.onload=()=>{shown=true;update();};
  panel.hidden=true;
  document.head.append(css);
  document.querySelector('main').append(panel);
  const calculations={
    connect(callback){signer=callback;update();},
    observe:compiler.observe,state:compiler.state,
    read:id=>showReport(compiler.state(),id),
    display:item=>showAtelier(compiler.state(),item),
    trades:()=>trades(compiler.state())
  };
  return {start(){ compiler.start(()=>runtime.workStatus().canUpdate); },
    sample:compiler.sample,calculations,update,close};
}
