import {morningTotals} from './morning-model.mjs';

const morningNames={boot:'起動確認',observe:'課題の発見',measure:'比較試験',round:'交換の高速化',adopt:'稼働中に採用',
  learn:'復元方法を発明',repair:'異常を診断して修正',panic:'停止からの復帰',stall:'応答停止からの復帰'};
const drawings=['現行','案 A','案 B','案 C'];
const duration=(t,hz)=> (t*1000/hz).toFixed(2);
const units=k=>k?((32*2**k)>=1048576?(32*2**k)/1048576+' MiB':32*2**k>=1024?
  32*2**k/1024+' KiB':32*2**k+' B'):'一括・標準';
const shortDate=date=>date.slice(5).replace('-','/');
const minutes=ms=>{const s=Math.round(ms/1000);return (s>=60?Math.floor(s/60)+'分':'')+s%60+'秒';};
function part(tag,text,cls) {
  const element=document.createElement(tag);
  if (text!==undefined) element.textContent=text;
  if (cls) element.className='mr-'+cls;
  return element;
}
function group(cls,...children) {
  const div=part('div',undefined,cls);
  div.append(...children.filter(Boolean));
  return div;
}
function button(text,fn,cls) {
  const b=part('button',text,cls);
  b.type='button';b.onclick=fn;
  return b;
}
// The band of a Dawn window. The report also stands alone as a local file,
// where there is no window to close.
function band(title,close) {
  const bar=document.createElement('div');
  bar.className='window-title';
  bar.append(part('h2',title));
  if (close) {
    const b=button('閉じる',close);
    b.className='window-close';
    bar.append(b);
  }
  return bar;
}
function disclosure(summary,...items) {
  const d=part('details');d.append(part('summary',summary),...items.filter(Boolean));return d;
}
function line(name,value) {return group('line',part('span',name),part('strong',value));}
function pathLink(path,text) {
  if (!path) return null;
  const a=part('a',text);a.href=path;a.target='_blank';a.rel='noopener noreferrer';return a;
}
function snippet(a,b) {
  const text=part('pre',undefined,'code');
  const rows=a.trimEnd().split('\n'), next=b.trimEnd().split('\n');
  // LCS preserves duplicated instructions, including ret and nop.
  const table=Array.from({length:rows.length+1},()=>new Uint16Array(next.length+1));
  for(let i=rows.length-1;i>=0;i--) for(let j=next.length-1;j>=0;j--)
    table[i][j]=rows[i]===next[j]?1+table[i+1][j+1]:Math.max(table[i+1][j],table[i][j+1]);
  let i=0,j=0;
  while(i<rows.length || j<next.length) {
    if (i<rows.length && rows[i]===next[j]) { text.append(part('span','  '+rows[i++]+'\n'));j++; }
    else if(i<rows.length && (j===next.length || table[i+1][j]>=table[i][j+1]))
      text.append(part('span','− '+rows[i++]+'\n','minus'));
    else text.append(part('span','+ '+next[j++]+'\n','plus'));
  }
  return text;
}
function sunrise() {
  const art=part('div',undefined,'sun');
  art.setAttribute('aria-hidden','true');
  art.innerHTML='<svg viewBox="0 0 370 164" fill="none"><circle cx="229" cy="83" r="64" fill="#ed793e"/>'+
    '<circle cx="229" cy="83" r="76" stroke="#ed793e" stroke-dasharray="1 6"/>'+
    '<path d="M0 134 68 104 96 111 181 79 225 100 320 61 370 71V164H0Z" fill="#ecd7ae"/>'+
    '<path d="M26 150 128 112 160 122 203 102 243 112 329 92 370 103V164H26Z" fill="#90aa9f"/>'+
    '<path d="M52 158 137 132 183 139 242 116 279 126 327 112 370 126V165H52Z" fill="#2b5854"/>'+
    '<path d="m83 39 31 10 7 9 30-17-9 13 18-7-20 16-16 5-5 10-8-17Z" style="fill:var(--ink)"/>'+
    '<path d="m111 61-6-36 20 32 13-4-17 11Z" fill="#367577"/><path d="m105 25 16 38-10-2Z" fill="#eee6cd"/>'+
    '<g stroke="#fff9ed" opacity=".85"><path d="M131 144H356M249 136H368M190 152H311M0 160H370"/></g></svg>';
  return art;
}

function guests(event,local) {
  const box=part('section',undefined,'evidence');
  box.append(part('h3','起動ごとの証拠'));
  for(const [i,r] of event.runs.entries()) {
    const prefix=local?local+'/runs/'+r.id:null;
    const samples=group('evidences',
      line('実行世代',r.cold+' → '+r.active),line('最初の画面取得',(r.first/1e9).toFixed(3)+' 秒'),
      line('最初の復元応答まで',(r.ready/1e9).toFixed(3)+' 秒'),line('QEMU 常駐量',(r.rss/1024).toFixed(1)+' MiB'),
      line('欠損から復元',r.recovered+' / 255'),line('データと補助片の同時欠損',r.joint+' 通り'));
    if (r.transitions) {
      samples.append(line('連続稼働を照合',r.processes+' プロセス'),
        line('画面の瞬断検出',r.blinks+' 件 / '+r.frames+' フレーム'),
        line('画面取得の間隔 p95 ／ 最大',r.gap+' ／ '+r.maxGap+' ms'));
      for(const t of r.transitions) samples.append(line(t.restoreUs?'保存点の読込':t.recovered?'旧版への切替':'第'+t.generation+'世代への交換',
        ((t.microseconds??t.restoreUs)/1000).toFixed(3)+' ms'));
      if(r.replayed) samples.append(line('入力の再現',r.replayed+' 組'));
      if (r.offsets) {
        const [a,b,verified,c,d]=r.offsets;
        samples.append(disclosure('交換開始からのカウンター値',
          line('周波数',r.hz+' Hz'),line('受信',a+' → '+b),line('照合完了',verified),
          line('退避',c+' → '+d),line('交換完了',r.total)));
      }
    }
    if (r.media) {
      const m=r.media;
      samples.append(line('保存の通算番号',(m.generation-m.writes)+' → '+m.generation),
        line('保持する履歴 ／ ファイル',m.records+' 件 ／ '+m.files+' 件'));
      for (const item of m.rotations)
        samples.append(line(item.generation+' 番目の保存で圧縮',item.previous+' → '+item.records+' 件'));
    }
    samples.append(part('small','起動 ID'),part('code',r.id),part('small','物理観測の記録 · SHA-256'),part('code',r.proof),
      part('small','再検証の結果 · SHA-256'),part('code',r.check));
    if (prefix) samples.append(group('links',pathLink(prefix+'/review.json','検証結果'),pathLink(prefix+'/capture.json','観測記録'),
      r.transitions && pathLink(prefix+'/desktop/video.mp4','交換の動画')));
    let name=morningNames[r.task];
    if (r.task==='measure') name=(i<5?'順方向':'逆方向')+'　'+drawings[r.branch];
    box.append(disclosure(String(i+1).padStart(2,'0')+'　'+name+'　·　第'+r.cold+'世代',samples));
  }
  box.append(part('p','画面の取得は操作可能になった時刻ではありません。最初の応答には、画面が安定するまでの固定待機 4.3 秒と、ゲストでの復元確認を含みます。','hint'));
  return box;
}

function comparisonGrid(event,prior,compare) {
  const site=event.site;
  const target=site?'旧版の退避':'新版の受信';
  const pairs=[event.runs.slice(1,5),event.runs.slice(5,9).reverse()];
  const box=part('section',undefined,'contest');
  const title=part('h3',target+'をどう短くするか');
  const sample=event.runs[0];
  box.append(title,part('p','最初のゲストで受信 '+duration(sample.ticks[0],sample.hz)+' ms、退避 '+
    duration(sample.ticks[1],sample.hz)+' ms。全量を照合したまま、4 MiB の処理単位を変えました。'));
  const measures=[
    ['交換全体','ms',r=>r.total*1000/r.hz,2],
    [target,'ms',r=>r.ticks[site]*1000/r.hz,2],
    ['QEMU 常駐量','MiB',r=>r.rss/1024,1],
    ['画面取得 p95','ms',r=>r.gap,0]
  ];
  const controls=group('switch'), graph=group('graph'), details=group('notes');
  box.append(controls,graph,details);
  function draw(index) {
    graph.replaceChildren();
    for (const [i,b] of [...controls.children].entries()) b.setAttribute('aria-pressed',String(i===index));
    const [,unit,read,n]=measures[index];
    const max=Math.max(...pairs.flat().map(read),1);
    graph.append(group('row',part('small','処理単位'),part('small','順方向 · '+unit),part('small','逆方向 · '+unit)));
    for(const [i,a] of pairs[0].entries()) {
      const winner=i>0 && i-1===event.winner;
      const row=group('row',group('variant',part('strong',drawings[i]),part('small',units(a.order[site]))));
      if(winner) row.dataset.chosen='true';
      for (const group_ of pairs) {
        const value=read(group_[i]),bar=part('i');
        bar.style.width=(value/max*100).toFixed(2)+'%';
        row.append(group('value',part('b',value.toFixed(n)),group('rail',bar)));
      }
      graph.append(row);
    }
  }
  measures.forEach(([name],i)=>controls.append(button(name,()=>draw(i))));
  draw(0);
  const outcome=event.winner===null?'今回は全案を見送りました。':'採用は'+drawings[event.winner+1]+'。同じソースを親のデスクトップで再生成し、再起動でも一致しました。';
  details.append(part('p',outcome,'callout'));
  if (event.advice) {
    const names={local:'端末の研究者',human:'人間',muse:'Muse',claude:'Claude',codex:'Codex'};
    const {choice,participants}=event.advice;
    details.append(disclosure('街の提案と試験結果',
      ...participants.map(({actor,exponent},i)=>line(names[actor]+(choice===i?' ・ 推薦':' '),units(exponent))),
      part('p',event.adviceIndex===null?'選ばれた処理では試行済みのため、推薦は使いませんでした。':
        drawings[event.adviceIndex+1]+'が推薦と一致し、'+(event.winner===event.adviceIndex?'採用されました。':'見送られました。')),
      part('p','外部の参加名は自己申告です。試験対象と採否は実機能の計測から決まります。','hint')));
  }
  if (event.program) {
    const trial=event.runs.at(-2);
    details.append(line('実際の採用時の交換',(trial.transitions[0].microseconds/1000).toFixed(2)+' ms'),
      line('同時欠損を復元',trial.joint+' 通り'));
  }
  details.append(part('p','同じ親から現行と3案を各2回起動。順序を反転しても、対象処理と交換全体の両方が5%以上短縮した案を比べます。棒は短いほど小さな値です。','hint'));
  const costs=group('costs');
  for (const [i,score] of event.scores.entries()) {
    const ratios=score.map(x=>x===65535?'上限外':(x/10).toFixed(1)+'%');
    costs.append(line(drawings[i+1]+(i===event.winner?'　採用':''),'順 '+ratios[0]+'　逆 '+ratios[1]));
  }
  const who=event.winner===null?0:event.winner+1;
  details.append(part('h4','採否に使った現行比の上限値'),
    part('p','棒は順・逆のうち遅い方です。現行の95%以下が短縮の条件です。上限外の案は棒を省きます。','hint'),
    compare?compare(costs,[5,who?1:4,who,0],event.scores.map(s=>s[0]),event.scores.map(s=>s[1])):costs);
  for (const [i,score] of event.scores.entries()) {
    const veto=score.includes(65535),slow=Math.max(...score)>950;
    const verdict=i===event.winner?'採用':veto?'資源または画面条件で見送り':slow?'両順での短縮が不足':'合算で次点';
    const ratios=score.map(x=>x===65535?'上限外':(x/10).toFixed(1)+'%').join(' ／ ');
    details.append(disclosure(drawings[i+1]+'　'+verdict+'　·　生成した差分',
      line('現行比の上限値　順 ／ 逆',ratios),
      part('p','対象処理と交換全体のうち、現行比が高い方を千分率で切り上げます。上限値の合計、最大値、案の順で決定します。','hint'),
      snippet(prior,event.offers[i]),part('small','ソース · SHA-256'),part('code',pairs[0][i+1].source)));
  }
  details.append(disclosure('対象と条件を確認する',
    part('p','AArch64・4 CPU・2 GiB・ネットワークなし。現行 → A → B → C、続いて C → B → A → 現行。各案は同じ作業媒体と編集内容で試します。'),
    part('p','QEMU の常駐量はホストでの2回の標本の大きい方です。現行より64 MiBを超えて増えた案、画面取得間隔の95パーセンタイルが67 msと現行の1.5倍をともに超えた案を除きます。画面の瞬断や入力の喪失は試験自体の失敗です。'),
    part('p','切替の所要時間は転送開始から全CPUの切替を確定するまで。計測点の間には同期の待ち時間があり、適用時の時間は比較時と異なります。')));
  return box;
}

// Explore one failed pattern in the confirmed guest program. The set of
// missing repair packets stays fixed while the reader changes data loss.
function workspace(plan) {
  const box=group('registers');
  const unpack=hex=>hex.match(/../g).map(pair=>parseInt(pair,16));
  const names=['','最後の利用を優先','中間計算を優先','完成する式を優先','後の工程が長いもの',
    '利用先の多いもの','入力の残り利用が少ないもの','後方の命令','共通項の多いもの','短い式になるもの'];
  const rules=hex=>unpack(hex).filter(Boolean).map(i=>names[i]).join(' → ') || '元の命令順';
  const order=unpack(plan.order),slots=unpack(plan.slots);
  const instructions=order.map((source,i)=>({source,...Object.fromEntries(
    ['a','b','out'].map((name,k)=>[name,slots[i*3+k]]))}));
  const same=plan.active===plan.previous;
  box.append(part('h3','コンパイラが選んだ計算順'),
    part('p',plan.programs+' 通りの規則を試して、'+(same?'親の規則を残しました。':'規則を作り替えました。')+
      'この順番で復元と次の世代の探索を実行します。'),
    line('親の規則',rules(plan.previous)),line('採用した規則',rules(plan.active)),
    line('一時領域の最大数',plan.inherited[0]+' → '+plan.peak+' 個'),
    line('各命令の後に保持した数の合計',plan.inherited[1]+' → '+plan.area),
    line('選んだ一時領域',plan.peak+' × 8 B = '+plan.peak*8+' B'),
    part('p','同じ回路に親と今回の規則を適用して比較しました。以前は全マスク分の 2,048 B を用意していました。ここに命令表やOSのほかのメモリは含みません。','hint'));
  const grid=group('register-grid'),status=group('register-status');
  const range=part('input');
  range.type='range';range.min=1;range.max=instructions.length;
  range.setAttribute('aria-label','計算を一手ずつたどる');
  const read=part('output');read.setAttribute('aria-live','polite');
  const decode=value=>[...'ABCDEFGH'].filter((_,i)=>value>>i&1).join('')||'空';
  function show(k) {
    range.value=String(k);
    range.style.setProperty('--at',(k-1)/Math.max(1,instructions.length-1)*100+'%');
    const values=Array.from({length:plan.peak},(_,i)=>i<8?1<<i:0);
    for(const step of instructions.slice(0,k-1)) values[step.out]=values[step.a]^values[step.b];
    const {a,b,out}=instructions[k-1];
    const combined=values[a]^values[b];
    const overwritten=values[out];
    read.textContent='手順 '+k+' / '+order.length+'　'+decode(values[a])+' ⊕ '+decode(values[b])+' = '+decode(combined);
    status.textContent=(out+1)+' 番に'+(overwritten?'あった '+decode(overwritten)+' を使い終え、':'')+
      decode(combined)+' を置きました。';
    values[out]=combined;
    grid.replaceChildren(...values.map((v,i)=>{
      const cell=group('register',part('small',String(i+1)),part('strong',decode(v)));
      if(i===out) cell.dataset.changed='true';
      cell.title='位置 '+(i+1)+'　'+decode(v);
      return cell;
    }));
  }
  range.oninput=()=>show(range.valueAsNumber);
  box.append(read,range,grid,status,part('small','英字は元の8片です。色の付いた位置が今回の書き込み先です。'));
  show(1);
  return box;
}

function laboratory(event,compare) {
  const {program,runs,synthesis:s}=event;
  const rows=[...program.matchAll(/^\/\/ xor ([a-f0-9]{2})$/gm)].map(m=>parseInt(m[1],16));
  const names=['下位から組む','上位から組む','共通の式をまとめる'];
  const count=s.alternatives[s.selected];
  const lab=group('lab',
    part('p','一組のデータから '+s.equations+' 本の復元用の式を計算します。'+
      (s.used_parent?'前の世代が作った回路で次の弱点を探し、新しい式を加えました。':'ゲストが重複する計算を探し、次の探索にも使う回路を組みました。')),
    group('saving',part('strong',s.direct+' → '+count),part('span','回の XOR　／　64 バイト当たり')),
    part('p','同じ式をそれぞれ最短で計算した場合との比較です。演算の数で、経過時間は含みません。','hint'));
  const bars=group('costs');
  const max=Math.max(s.direct,...s.alternatives);
  for(const [i,value] of [s.direct,...s.alternatives].entries()){
    const marker=part('i');marker.style.width=(value*100/max)+'%';
    const selected=s.selected===i-1;
    const row=group('cost',part('span',i?names[i-1]:'式を個別に計算'),group('track',marker),
      part('strong',value+' 回'+(selected?'　採用':'')));
    if(selected) row.dataset.best='true';
    bars.append(row);
  }
  lab.append(compare?compare(bars,[4,1,s.selected+2,0],[s.direct,...s.alternatives]):bars);
  if (s.allocation) lab.append(workspace(s.allocation));
  lab.append(part('h3','消えた断片を選ぶ'),
    part('p','最初の表示は、親が復元できなかった組み合わせです。残った復元用の式はそのままにして、消すデータを選べます。'));
  const letters='ABCDEFGH';
  const describe=m=>[...letters].filter((_,i)=>m&(1<<i)).join(' ⊕ ');
  const odd=x=>x.toString(2).replaceAll('0','').length%2;
  const kept=rows.slice(0,-1).filter(mask=>!odd(mask&s.problem));
  let missing=s.problem;
  const buttons=group('bits');
  const readout=group('readout');
  readout.setAttribute('aria-live','polite');
  const solvable=list=>{
    const pivots=new Map();
    for(const row of list){
      let v=row&missing;
      while(v){
        const lead=v&-v;
        if(!pivots.has(lead)){pivots.set(lead,v);break;}
        v^=pivots.get(lead);
      }
    }
    return pivots.size===missing.toString(2).replaceAll('0','').length;
  };
  function render(){
    Array.from(buttons.children).forEach((b,i)=>b.setAttribute('aria-pressed',String(Boolean(missing&(1<<i)))));
    const status=given=>!missing?'欠損なし':solvable(given)?'復元できる':'復元できない';
    readout.replaceChildren(line('親の式 '+kept.length+' 本',status(kept)),
      line('新たな式　'+describe(s.added),status([...kept,s.added])));
  }
  for(const [i,name] of [...letters].entries()){
    const b=button(name,()=>{missing^=1<<i;render();});
    b.setAttribute('aria-label','断片 '+name+' を消す');
    buttons.append(b);
  }
  render();
  lab.append(buttons,readout,button('最初の欠損に戻す',()=>{missing=s.problem;render();}),
    part('p','選んだ組み合わせはこの画面で再計算します。実ゲストで確認した結果は次の通りです。','hint'),
    line('データだけが失われた場合',runs[0].recovered+' / 255'),
    line('今回の試験で新たに解けた同時欠損',runs[0].joint+' 通り'),
    line('区別できなくなる最小の欠損数',s.minimum+' 個'),
    line('起動し直して確認','第'+event.generation+'世代'));
  const raw=program.split('\n').find(t=>t.startsWith('// circuit ')).split(' ').at(-1);
  const labels=new Map([...letters].map((name,index)=>[1<<index,name]));
  const steps=raw.match(/..../g).map((g,i)=>{
    const a=parseInt(g.slice(0,2),16), b=parseInt(g.slice(2),16), name='r'+(i+1);
    const op=name+' = '+labels.get(a)+' ⊕ '+labels.get(b);
    labels.set(a^b,name);
    return op.padEnd(18)+'  '+describe(a^b);
  });
  lab.append(disclosure('採用した回路を読む',
    part('p','A〜H は 8 バイトずつの入力です。途中の結果を r1、r2… として使い回します。'),
    part('pre',steps.join('\n'),'code'),part('small','命令列の SHA-256'),part('code',s.circuit),
    part('small','次の探索に使う距離表の SHA-256'),part('code',s.distances)));
  return lab;
}

function operationPanel(record,index,options) {
  const {data}=record;
  const event=data.report[index],{action,program,runs}=event;
  const prior=data.report.slice(0,index).reverse().find(item=>item.program)?.program ?? data.initial;
  const panel=group('focus');
  const name=morningNames[action];
  panel.append(group('kicker',part('span','記録 '+String(index+1).padStart(2,'0')),
    part('span',shortDate(event.date)+'　所要 '+minutes(event.took))));
  const change=event.generation!==event.parent;
  panel.append(part('h2',name+'　'+(change?event.parent+' → '+event.generation:'第'+event.parent+'世代')));
  const origin=record.origins[index],period=record.periods[origin];
  const path=options.paths?.[origin]??options.local;
  if (event.exhausted) panel.append(part('p','未試行の三案がそろう場所がありません。親のまま探索を終えました。'));
  else if(action==='round') panel.append(comparisonGrid(event,prior,options.comparison));
  else if(action==='learn') {
    panel.append(laboratory(event,options.comparison));
    if(options.useCircuit) panel.append(button('メモでこの復元方法を試す',()=>options.useCircuit(event),'accent'));
  }
  else if(action==='repair') {
    const d=runs[0];
    panel.append(part('p','試験用にカウンターへ誤差を入れ、健康検査が異常を検出しました。旧版に戻ったゲストが原因の命令を調べ、同じデスクトップで再生成した修正版に交換しました。'),
      line('予測 ／ 実際',event.expected+' ／ '+event.observed),
      line('交換した世代',[d.cold,...d.transitions.map(t=>t.generation)].join(' → ')),
      line('異常確定後の切替',(d.transitions[1].microseconds/1000).toFixed(3)+' ms'),
      line('修正版への切替',(d.transitions[2].microseconds/1000).toFixed(3)+' ms'),
      line('診断と保存',event.background?'ゲスト内で完了 ・ 追加入力 '+(event.background.after-event.background.before)+' 件':
        '端末コマンドで実測値を渡し、入力中の行を復元'),
      line('画面取得の最大間隔',d.maxGap+' ms'),
      line('修正後の再起動','第'+runs.at(-1).cold+'世代'),
      part('p','異常確定後の時間に、検出待ち、再コンパイル、再適用、再起動は含みません。','hint'),
      disclosure('原因の命令と修正',snippet(event.failed,program)));
  } else if(action==='panic' || action==='stall') {
    panel.append(part('p','意図的に停止させたゲストを保存点から復帰し、入力を記録と照合しました。未保存の編集、保存済みメモと同じプロセスの継続を確認しています。'),
      line('再現した入力',runs[0].replayed+' 組'),line('自動復帰',runs[0].rollbacks+' 回'),
      line('保存点の読込',(runs[0].transitions[1].restoreUs/1000).toFixed(3)+' ms'),
      line('画面取得の最大間隔',runs[0].maxGap+' ms'),
      line('再起動した世代',runs[1].cold));
    const peer=runs[0].standby;
    if (peer) {
      const ms=n=>(n/1e6).toFixed(2)+' ms';
      const base=path && path+'/runs/'+runs[0].id+'/standby';
      panel.append(part('h3','復帰を待つ間にも編集'),
        part('p','同じ入力で動いていた別のゲストに入力先を切り替えました。主系が保存点から入力を読み直す間に、待機系で未確定の行を書き換え、保存を終えました。'),
        line('両方で照合した入力',peer.mirrored+' 組'),
        line('復帰中の追加入力',peer.concurrent+' 組'),
        line('最初の追加入力を受理',ms(peer.first_input_ns)),
        line('編集後の画面を確認',ms(peer.edit_ns)),
        line('待機系の保存を確認',ms(peer.saved_ns)),
        line('主系の再入力完了までの余裕',ms(peer.ahead_ns)),
        line('待機系の画面取得 p95 ／ 最大',peer.gap+' ／ '+peer.maxGap+' ms'),
        line('待機系の瞬断検出',peer.blinks+' 件 / '+peer.frames+' フレーム'),
        line('待機系の各区間で進んだプロセス',peer.advancing.join(' ／ ')),
        group('links',base && pathLink(base+'/video.mp4','待機系の動画'),
          base && pathLink(base+'/index.json','入力と画面の照合'),base && pathLink(base+'/report.json','画面検査')),
        part('p','時刻の起点は主系の異常を確認し入力を止めた時です。停止の検出待ちと物理画面の切替時間は含みません。二つの私設ディスクの最終状態を全バイト照合しました。外部送信はありません。','hint'));
    }
  } else {
    panel.append(part('p','起動時に4 CPUの実行位置とカーネルを確認し、ゲストに新しい復元課題を2回渡しました。'),
      line('データ欠損の復元',runs[0].recovered+' / 255'),line('追加の同時欠損',runs[0].joint+' 通り'));
  }
  for(const run of runs) {
    for(const compact of run.media?.rotations??[]) panel.append(
      part('h3','保存履歴の圧縮'),
      part('p',compact.generation+' 番目の保存で履歴を '+compact.previous+' 件から '+compact.records+
        ' 件に圧縮しました。'+compact.files+' ファイルの最新版と直前の履歴への参照を残しました。'),
      part('p','親のディスクと操作順から保存後の全バイトを別に計算し、ゲストが書いた結果と照合しています。','hint'));
  }
  panel.append(group('links',
    options.onFly && program && options.hasBuilding(event.source) &&
      button('発明の建物へ飛ぶ',()=>options.onFly(event.source),'accent'),
    path && program && pathLink(path+'/runs/'+runs.at(-2).id+'/source.patch','カーネル差分'),
    path && program && pathLink(path+'/runs/'+runs.at(-2).id+'/desktop/video.mp4','実行動画')));
  panel.append(disclosure(program?'引き継いだソースの差分':'確定したソース',
    program?snippet(prior,program):part('pre',prior,'code'),
    part('small','実行プログラム · SHA-256'),part('code',event.source),
    part('small','ソース全体 · SHA-256'),part('code',event.archive),
    part('small','起動イメージ · SHA-256'),part('code',event.kernel),
    group('links',path && pathLink(path+'/inherit/change.json','全変更の一覧'),
      path && pathLink(path+'/inherit/upstream.patch','ビルド入力の差分'))));
  if (runs.length) panel.append(guests(event,path));
  panel.append(disclosure('記録の照合に使う値',
    part('p','QEMU の中で過去に行った実験の記録です。実験に使ったプログラムは公開していないため、同じ実験のやり直しはできません。下の値で、ビルドと実行の記録のつながりを確かめられます。','hint'),
    line('ビルドの番号',String(period.build)),line('親からのソース変更',period.changes+' 件'),part('small','親との差分 · SHA-256'),part('code',period.upstream),
    part('small','完了した実行の証明 · SHA-256'),part('code',event.owner)));
  return panel;
}

export function showMorning(container,record,options={}) {
  const {data}=record;
  const adopted=data.report.findLastIndex(e=>e.action==='round' && e.program);
  let index=options.index ?? (data.report.at(-1).action==='learn' || adopted<0 || record.origins[adopted]!==record.periods.length-1?
    data.report.length-1:adopted);
  const dates=[...new Set(data.report.map(e=>e.date))].reverse();
  let key=dates.length===1?dates[0]:'';
  function show() {
    const positions=data.report.flatMap((e,i)=>!key || e.date===key?[i]:[]);
    const events=positions.map(i=>data.report[i]);
    const summary=morningTotals(events), first=events[0], last=events.at(-1);
    const research=events.filter(e=>e.action==='learn');
    const shell=group('paper');
    const picker=part('select');picker.setAttribute('aria-label','報告日');
    if (dates.length>1) picker.add(new Option('全期間','',false,!key));
    for(const date of dates)picker.add(new Option(date.replaceAll('-','.')+'　JST',date,false,date===key));
    picker.onchange=()=>{key=picker.value;index=data.report.findLastIndex(e=>!key || e.date===key);show();};
    const tools=group('tools',picker,options.device && button('この端末の朝報',options.device),
      options.compiler && button('計算工房',options.compiler),
      options.packer && button('組立工房',options.packer),
      options.meet && button('街で次の案を出す',options.meet),
      options.open && button('別の報告を開く',options.open));
    const intro=group('intro',part('small','AArch64　／　'+(options.label??'実ゲストの保存記録')),
      part('h1',first.parent===last.generation?'第'+last.generation+'世代の記録。':
        '第'+first.parent+'世代から、第'+last.generation+'世代へ。'),
      part('p','おはようございます。'+(summary.attempts?
        '転送方法を'+summary.attempts+'案試し、'+(summary.adopted?summary.adopted+'案を採用しました。':'今の版を残しました。'):
        '作業を引き継いだ記録です。')+(summary.repairs?'修正版の再起動も確認しました。':'')+
        (research.length?'復元方法を'+research.length+'世代進めました。':'')));
    const stats=group('stats');
    const focus=group('study');
    const pick=i=>{
      index=i;
      for(const item of rail.querySelectorAll('[data-event]'))
        item.setAttribute('aria-current',Number(item.dataset.event)===i?'true':'false');
      if (rail.scrollWidth>rail.clientWidth) {
        const target=rail.querySelector('[aria-current=true]');
        rail.scrollLeft+=target.getBoundingClientRect().left-rail.getBoundingClientRect().left;
      }
      focus.replaceChildren(operationPanel(record,index,options));
    };
    const list=group('list'), rail=part('nav',undefined,'log');
    rail.setAttribute('aria-label','実験履歴');
    function go(i) {
      pick(i);focus.scrollIntoView({block:'start'});
    }
    for (const [name,value,fn] of [
      ['転送案',summary.attempts,e=>e.action==='round'],['転送の採用',summary.adopted,e=>e.action==='round' && e.program],
      ['見送り',summary.rejected,e=>e.action==='round'],['自動復帰',summary.restored,e=>e.runs.some(r=>r.rollbacks)],
      ['修正',summary.repairs,e=>e.action==='repair'],['実ゲスト起動',summary.boots,e=>e.runs.length]
    ]) {
      const chosen=positions.findLast(i=>fn(data.report[i]));
      const b=button('',()=>go(chosen),'stat');b.disabled=chosen===undefined;
      b.append(part('span',name),part('b',value));stats.append(b);
    }
    for (const i of [...positions].reverse()) {
      const e=data.report[i];
      const b=button('',()=>go(i),'event');b.dataset.event=i;
      b.append(part('small',(key?minutes(e.took):shortDate(e.date))+'　／　第'+e.generation+'世代'),part('strong',morningNames[e.action]),
        part('span',e.action==='round'?(e.program?drawings[e.winner+1]+'を採用':'親を維持'):e.action==='learn'?e.synthesis.direct+' → '+e.synthesis.alternatives[e.synthesis.selected]+' 回の XOR':e.program?'再起動で確定':e.runs.length+' 回起動'));
      rail.append(b);
    }
    list.append(part('h3',key?'この日の履歴':'すべての履歴'),rail,disclosure('計測の範囲',
      part('p','終わった日（日本時間）で分けています。全案を同じ設定の隔離VMで順に試しました。このブラウザの性能は計測対象外です。'),
      line('実機の起動時間','未計測'),line('ゲスト内のメモリ','未計測'),line('日本語入力遅延','未計測'),line('人の介入','未計測'),
      line('全ソース',data.files.toLocaleString('ja-JP')+' 件'),line('もとの版との差分',data.changes+' 件')));
    const standbyAt=positions.findLast(i=>data.report[i].runs.some(run=>run.standby));
    const compactAt=positions.findLast(i=>data.report[i].runs.some(run=>run.media?.rotations.length));
    const shelf=group('links',standbyAt!==undefined && button('待機系で続けた編集',()=>go(standbyAt)),
      compactAt!==undefined && button('保存履歴の圧縮',()=>go(compactAt)),
      research.length && button('復元研究所の記録',()=>go(positions.findLast(i=>data.report[i].action==='learn'))),options.remember && button('次の起動でもこの朝報を読む',options.remember),
      options.reset && button('同梱の記録を見る',options.reset),
      options.forget && button('起動時の朝報を消して同梱版に戻す',options.forget));
    shell.append(tools,group('hero',intro,sunrise()),shelf,stats,group('body',list,focus),
      group('footer',part('span','ローカル開発診断　／　リリース判定の対象外'),part('span','記録 '+record.id.slice(0,14))));
    container.replaceChildren(band('朝の開発報告',options.close),shell);
    pick(index);
    container.scrollTop=0;
  }
  show();
}

export const paperElements=Object.freeze({part,group,button,band,disclosure,line});
