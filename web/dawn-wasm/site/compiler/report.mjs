import {bundleGeneration} from '../assets.mjs';
import {windowTitle} from '../dawn-parts.mjs';
import {label as adviceName} from './partner.mjs';
import {journalDays} from './atelier.mjs';
const number=n=>n.toLocaleString('ja-JP');
const node=(tag,text,style)=>{
  const e=document.createElement(tag);
  if (style) e.className=style;
  if (text!==undefined) e.textContent=text;
  return e;
};
const names={kernel:'カーネル',orchestrator:'OrchestratorOS'};
const modes={calls:'演算優先',size:'容量優先',mixed:'両立',visitor:'旅人',resident:'共同案',search:'遺伝探索'};
const states={selected:'採用',pending:'確認中',failed:'中止',returned:'復帰済み',interrupted:'中断',rejected:'見送り'};
const reasons={kernel:'カーネルの命令が増加',orchestrator:'監督の命令が増加',expression:'式の負荷が増加',
  replies:'入力の命令が減らない','input-0':'入力処理が遅い（順）','input-1':'入力処理が遅い（逆）',
  steps:'命令数が減らない',bytes:'容量が減らない','boot-0':'起動が遅い（順）','boot-1':'起動が遅い（逆）',
  'work-0':'操作が遅い（順）','work-1':'操作が遅い（逆）'};
const labels={automatic:'異常を検知',startup:'再起動時に不一致',manual:'手動で戻した',interrupted:'確認中に終了'};
const signed=n=>(n>0?'+':'')+number(n);
const timing=row=>row.samples.map(p=>p.work.toFixed(2)).join(' / ');
function compare(event) {
  const table=node('table');
  const row=(item,active=false)=>{
    const r=node('tr');
    item.forEach(text=>r.append(node(active?'th':'td',text)));
    table.append(r);
    return r;
  };
  const input=item=>event.traffic?[number(item.typing.steps),item.samples.map(s=>s.input.toFixed(2)).join(' / ')]:[];
  row(['実装','実行命令数','容量 B','順 / 逆 ms',...(event.traffic?['応答命令数','応答 ms']:[]),'判定'],true);
  row(['親',number(event.base.steps),number(event.base.bytes),timing(event.base),...input(event.base),'基準']);
  event.candidates.forEach(item=>{
    const chosen=item.id===event.winner;
    const result=chosen?'選出':item.reasons.map(x=>reasons[x]).join('、') || '次点';
    const entry=row([modes[item.mode],number(item.steps),number(item.bytes),timing(item),...input(item),result]);
    if (chosen) entry.className='kr-chosen';
  });
  return table;
}

function diff(item,event) {
  const area=node('details');
  area.append(node('summary',modes[item.mode]+'　'+item.patch.length+' 関数の差分'));
  area.append(node('code',item.id));
  for (const name of Object.keys(names)) {
    const a=event.base.totals[name], b=item.totals[name];
    area.append(node('p',names[name]+'　'+number(a)+' → '+number(b)+' 命令'));
    if (event.traffic) area.append(node('p','応答のみ　'+number(event.base.typing.totals[name])+
      ' → '+number(item.typing.totals[name])+' 命令'));
  }
  area.append(node('p','起動の中央値　'+item.samples.map(s=>s.boot.toFixed(3)).join(' / ')+' ms'));
  item.patch.forEach((edit,i)=>{
    const profile=item.profile[i];
    const ops=edit.kind==='entry'?'関数の冒頭で local.set':
      edit.kind==='lift'?'最後の代入直後（位置 '+edit.point+'）で local.set':
      edit.kind==='branch'?'分岐をまたいで最初の値を共有する local.tee':'最初の計算で local.tee';
    area.append(node('h4',names[edit.name]+'　関数 '+edit.number+' ／ '+edit.at.length+' 箇所'));
    area.append(node('p','実行 '+number(profile.total)+' 回　命令数 '+signed(-profile.gain)+
      '　関数本体 '+signed(-edit.saved)+' B'));
    area.append(node('pre',[
      '− '+edit.expression+'  × '+edit.at.length,
      '+ '+edit.expression+' '+edit.define+'  '+ops+' '+edit.local,
      '+ '+edit.use+'  local.get '+edit.local+' × '+(edit.at.length-Number(edit.kind!=='entry' && edit.kind!=='lift')),
      '元の関数本体での位置  '+edit.at.join(', ')
    ].join('\n')));
  });
  return area;
}

export function showReport(state,id) {
  if (!state.rows.length) return;
  const dialog=node('dialog',undefined,'dawn-window kr kr-report');
  dialog.setAttribute('aria-label','計算工房の記録');
  const top=windowTitle('計算工房の記録',()=>dialog.close());
  const select=node('select');
  select.setAttribute('aria-label','比較の履歴');
  const download=node('button','検査記録を保存');
  for (let i=state.rows.length-1;i>=0;i--) {
    const {state:status,at}=state.rows[i];
    select.add(new Option((i+1)+'・'+states[status]+'　'+new Date(at).toLocaleTimeString('ja-JP'),i));
  }
  if (id) {
    const row=state.rows.findIndex(r=>r.state==='selected' && r.evidence.winner===id);
    if (row<0) return;
    select.value=String(row);
  }
  const nav=node('div',undefined,'toolbar');
  nav.append(select,download);
  const focus=node('section');
  const daily=node('section',undefined,'kr-daily');
  const dates=node('select');
  dates.setAttribute('aria-label','計算工房の報告日');
  const days=journalDays(state.rows);
  for (const day of days) {
    const date=new Date(day.key*86400000).toISOString().slice(0,10);
    dates.add(new Option(date+'　JST',day.key));
  }
  const summary=node('p');
  const visits=node('div');
  function showDay() {
    const today=days.find(d=>d.key===Number(dates.value));
    summary.textContent=today.attempts+'案を試し、'+today.adopted+'件を採用。'+
      '取り下げ '+today.returned+'件、うち自動復帰 '+today.recovered+
      '件。この日の差し引きは '+signed(-today.steps)+' 命令、'+signed(-today.bytes)+' B。';
    visits.replaceChildren();
    for(const i of today.indices) {
      const b=node('button','比較 '+(i+1));
      b.onclick=()=>{select.value=String(i);draw();};
      b.setAttribute('aria-pressed',String(Number(select.value)===i));
      visits.append(b);
    }
  }
  daily.append(dates,summary,visits);
  dates.onchange=()=>{
    select.value=String([...days.find(d=>d.key===Number(dates.value)).indices].at(-1));
    draw();
  };
  function draw() {
    const row=state.rows[Number(select.value)];
    if (!days.find(d=>d.key===Number(dates.value)).indices.has(Number(select.value)))
      dates.value=String(days.find(d=>d.indices.has(Number(select.value))).key);
    showDay();
    const e=row.evidence;
    const pick=e.candidates.find(c=>c.id===e.winner);
    dialog.dataset.choice=e.winner ?? '';
    const heading=pick?modes[pick.mode]+'で '+(e.traffic?'応答処理を '+
      number(e.base.typing.steps-pick.typing.steps):number(pick.delta))+' 命令減':'親の実装を維持';
    focus.replaceChildren(node('h2',heading),node('p','親の識別子'),node('code',e.base.id));
    if (e.search) {
      const s=e.search;
      const trace=node('section',undefined,'kr-lineage');
      trace.append(node('h3','遺伝探索の過程'));
      if (s.epochs) {
        const generation=s.finalist?.birth;
        const origin=generation===0?'初期集団':generation>s.epochs?'最終の入れ替え':'第'+generation+'反復';
        trace.append(
          node('p',number(s.genes)+' 件の変更から '+number(s.unique)+' 通りの費用を予測。'+
            '入力、容量、処理全体を重視する3集団で '+s.epochs+' 回ずつ探索しました。'),
          node('p','交叉 '+number(s.crossovers)+' 回 ・ うち他集団との交叉 '+number(s.migrations)+
            ' 回 ・ 変異 '+number(s.mutations)+' 回'),
          node('p','入力と容量の両方で上回る案がない組み合わせは '+s.frontier+' 種類です。'),
          node('p',s.finalist?origin+'で生まれた案を標準3案と実行して比較しました。':
            '未試験の組み合わせがそろわず、採用を見送りました。'),
          node('p','変異の重み（無作為・優先順・同じ関数）'),
          node('p',(s.prior?'親から継承　':'初期値　')+(s.prior??[4,4,4]).join(' / ')+
            (pick?.mode==='search' && row.state==='selected'?'　→　次代へ '+s.next.join(' / '):'　継承なし')));
      } else trace.append(node('p','入力の命令を減らせる候補がなく、この親で探索を終了しました。'));
      focus.append(trace);
    }
    if (e.advice) {
      const {observation:s}=e.advice;
      focus.append(node('h3',adviceName(e.advice)+'を重視'),
        node('p','応答1,024件を再現して方針を選びました。1関数につき一つ、計'+(e.advice.limit??7)+'関数までを変更し、他案と同じ条件で比較します。'));
      for (const [part,name] of Object.entries(names)) focus.append(node('p',name+'　'+number(s[part])+
        ' 命令 ／ 候補 '+number(s[part+'Sites'])+' 件 ／ 1件で最大 '+number(s[part+'Gain'])+' 命令減の見込み'));
    }
    if (e.visiting) {
      const home=e.visiting.source[1]===e.winner;
      const shared=e.candidates.find(c=>c.id===e.visiting.source[1]);
      const duplicate=shared && shared.mode!=='visitor';
      focus.append(node('p','旅人が持ち帰った案　'+e.visiting.name+'。'+
        (duplicate?'地元の「'+modes[shared.mode]+'」と同じ実装のため、重複して数えません。':'')+
        (home?'この端末でも選ばれました。':'この端末での採用は見送りました。')),
        node('p','署名した街の公開鍵の指紋'),node('code',e.visiting.city),
        node('p','共有手順の指紋'),node('code',e.visiting.digest));
    }
    if (row.returned) focus.append(node('p',labels[row.returned.reason]+'ため、この実装を取り下げました。'));
    if (row.returned?.reason==='automatic') {
      const r=row.returned.receipt;
      focus.append(node('p','異常の検出箇所　'+r.part+' / '+r.operation+
        ' ・ 検出から復帰 '+r.pauseMs.toFixed(3)+' ms。異常を起こした命令の特定には至っていません。'));
    }
    if (e.faults) focus.append(node('p','以前に異常が出た実装を除外。次の関数に同じ変更を加えずに試しました。'),
      node('code',e.faults.flatMap(f=>f.avoid).map(([part,index])=>names[part]+' #'+index).join('、')));
    if (row.receipt) focus.append(node('p',row.receipt.units+' 実行単位を引き継ぎ、'+
      row.receipt.pauseMs.toFixed(3)+' ms で状態を移して交換。記録の保存時間は含みません。'));
    if (e.stop) focus.append(node('p','以前に見送った案を除くと、比較に必要な候補がそろいません。'));
    else {
      const box=node('div',undefined,'kr-table');
      box.append(compare(e)); focus.append(box);
    }
    if (e.traffic) focus.append(node('p','最大 '+e.traffic.width+' 件の応答待ちを再現し、登録と応答を '+
      number(e.traffic.requests)+' 回行いました。応答の命令数からは起動分を除き、作業内容は使いません。'));
    if (!e.stop) focus.append(node('p','各案を親と順・逆に5回ずつ実行。表の時間は中央値です。'+
      '双方の命令数が増えず、合計の命令数と容量が減ることが条件です。'+
      'いずれかの計時が15%かつ1 msを超えて遅くなった案は見送ります。'+
      '残った中から、'+(e.traffic?'応答処理の':'')+'命令数と容量の減少分を掛けた値が最大の案を選びます。'));
    const inventory=Object.entries(e.inventory);
    for (const [name,v] of inventory)
      focus.append(node('p',names[name]+'　'+v.functions+' 関数・'+number(v.instructions)+' 命令を解析。'+
        v.offers+' 件から、計算の増える '+v.moreWork+' 件を除外。'));
    focus.append(node('p','試験用に6サービスの応答を再現し、'+e.workload+' 回のアプリ実行単位の作成と終了を確認。'+
      '全応答と '+number(e.memory[0]+e.memory[1])+' B の線形メモリが一致。'+
      '命令数には制御命令を含みません。実機の処理時間やアプリ本体を含む性能は未測定です。','kr-note'));
    if (e.skipped.length) focus.append(node('p','以前に試した実装を '+new Set(e.skipped).size+' 件除外しました。'));
    for (const item of e.candidates) focus.append(diff(item,e));
    const raw=node('details');
    raw.append(node('summary','計測値と再生成手順'),node('pre',JSON.stringify(row,null,2)));
    focus.append(raw);
  }
  select.onchange=draw;
  download.onclick=()=>{
    const report={schema:'kagiroi.dawn.compiler_log.v1',role:'diagnostic_fallback',
      acceptance_eligible:false,release_proof:false,direct_merge:false,
      bundle:bundleGeneration,active:state.id,rows:state.rows};
    const a=node('a');
    a.href=URL.createObjectURL(new Blob([JSON.stringify(report)],{type:'application/json'}));
    a.download='kagiroi-compiler-'+state.id.slice(0,10)+'.json';
    a.click();
    setTimeout(()=>URL.revokeObjectURL(a.href),30000);
  };
  dialog.append(top,nav,daily,focus);
  dialog.addEventListener('close',()=>dialog.remove(),{once:true});
  document.body.append(dialog);
  draw();
  dialog.showModal();
}
