// Document access is only supplied when the user opens the Notes window.
// From the city, the user can evaluate or exchange a circuit without the
// controller receiving any text, name, fingerprint or file from Notes.
import { windowTitle } from '../dawn-parts.mjs';
import { mark } from '../marks.mjs';
import { pieceBoard } from './recovery-pieces.mjs';
import * as adopted from './recovery-adopted.mjs';
import { openRescue,protectNote,recoverNote } from './recovery-note.mjs';
import { guestPlan,planKey,readPlan,readPlanFile } from './recovery-plan.mjs';
import { epochLimit } from './recovery-method.mjs';
import { runStudy } from './recovery-study.mjs';

function el(tag,text,style) {
  const n=document.createElement(tag);
  if(style) n.className='rk-'+style;
  if(text!=null) n.textContent=text;
  return n;
}
function box(cls,...children) {
  const n=el('div',null,cls);
  n.append(...children.filter(Boolean));
  return n;
}
function action(name,fn,style) {
  const n=el('button',name,style);
  n.type='button';
  n.onclick=fn;
  return n;
}
function group(title,desc,...controls) {
  return box('section',el('h3',title),el('p',desc),...controls);
}
function choose(accept,id,name,fn) {
  const input=el('input');
  input.id=id;
  input.type='file';
  input.accept=accept;
  input.hidden=true;
  input.onchange=()=>{
    const file=input.files[0];
    input.value='';
    if(file) fn(file);
  };
  return box('row',input,action(name,()=>input.click()));
}
function summary(plan,machine) {
  return box('metrics',...[
    ['予備の片',plan.depth+' 片'],['必ず直せる欠け',(plan.minimum-1)+' 片まで'],
    ['計算量（64 B 当たりの XOR）',plan.direct+' → '+(machine?.xors??plan.code.length/2)],
    ['実行方式',machine?'この端末で再構築（'+machine.peak+' 枠）':
      plan.depth===adopted.depth?'第'+adopted.generation+'世代の配置を使用（'+adopted.registers+' 枠）':'検証済みの式を順に実行']
  ].map(([k,v])=>box('metric',el('small',k),el('strong',v))));
}

// A click requests one download. A browser has no portable durable-write
// acknowledgement. Re-opening the window must not repeat the request.
let delivery;
export function rescuePending(){return Boolean(delivery);}

export function openRecovery({signal,writable,signer,build,kernel,book,event,done}) {
  const modal=el('dialog',null,'window');
  const heading=book?'メモの復元':'復元方法の検証';
  modal.classList.add('dawn-window');
  modal.setAttribute('aria-label',heading);
  modal.tabIndex=-1;
  const work=new AbortController();
  const {signal:life}=work;
  const pane=box('pane'), notice=el('p',null,'status'), pending=box('pending');
  notice.setAttribute('role','status');
  const close=()=>modal.close();
  modal.append(windowTitle(heading,close),notice,pending,pane);
  document.body.append(modal);
  modal.addEventListener('close',()=>{
    work.abort();
    modal.remove();
    done();
  },{once:true});
  signal.addEventListener('abort',close,{signal:life});
  window.addEventListener('hashchange',close,{signal:life});
  modal.showModal();
  // The window itself takes the focus: no key is marked before it is meant.
  modal.focus({preventScroll:true});
  let saved,current,op=0;
  // A part stays open or closed through every redraw of the window.
  const unfolded=new Set();
  function fold(name,...children) {
    const part=el('details');
    part.append(el('summary',name),...children);
    part.open=unfolded.has(name);
    part.ontoggle=()=>part.open?unfolded.add(name):unfolded.delete(name);
    return part;
  }
  function say(text,error=false) {
    notice.textContent=text;
    notice.dataset.error=String(error);
    modal.scrollTop=0;
  }
  function ensure(ok,why='編集できるタブで操作してください。') {
    life.throwIfAborted();
    if(!ok || !modal.open) throw Error(why);
  }
  function fresh() {
    ensure(writable());
    ensure(saved!==undefined && saved===localStorage.getItem(planKey),
      '復元手順が変わりました。ウィンドウを開き直してください。');
  }
  async function run(fn) {
    if(pane.inert || !modal.open) return;
    const id=++op;
    pane.inert=true;
    try {
      await fn();
    } catch(error) {
      if(modal.open && !life.aborted) say(error.message || '照合できませんでした。',true);
    } finally {
      if(id===op && modal.open) pane.inert=false;
    }
  }
  function checkDelivery() {
    pending.hidden=!delivery;
    pending.replaceChildren();
    if(delivery) pending.append(el('p',delivery+'のダウンロードを依頼しました。保存先を確認してください。'),
      action('保存先を確認した',()=>{
        delivery=null;
        checkDelivery();
      }));
  }
  function download(name,content,kind) {
    ensure(!delivery,'直前のダウンロードを確認してください。');
    const a=el('a');
    a.href=URL.createObjectURL(new Blob([content],{type:'application/octet-stream'}));
    a.download=name;
    delivery=kind;
    checkDelivery();
    say('ブラウザーで保存が完了したかは未確認です。');
    try {a.click();} finally {setTimeout(()=>URL.revokeObjectURL(a.href),3000);}
  }
  async function select(value) {
    const next=await readPlan(value,build,life);
    fresh();
    if(value===null) localStorage.removeItem(planKey);
    else localStorage.setItem(planKey,value);
    saved=value;
    current=next;
    render();
    say(next.machine?'探索法を再検証しました。メモの書き出しと次の探索で使います。':
      'メモから使う復元手順を選びました。以前のファイルもそのまま読めます。');
  }
  function proposal(choice) {
    const {plan,city,generation,serialized}=choice;
    const who=city?city.name+' の署名済み手順':'朝報から選んだ第'+generation+'世代';
    const use=action('この手順をメモで使う',()=>run(()=>select(serialized)),'primary');
    use.disabled=!writable() || saved===undefined;
    pane.prepend(box('candidate',el('h3',who),summary(plan),
      el('p','この端末で8つのデータ片の欠損255通りを検証しました。'+
        (city?'署名は仮名の街のものです。':'朝報の提供元にかかわらず、ここで再構成した回路だけを使います。')+
        '選ぶと次回の起動時もこの端末で再検証します。'),
      box('row',use,action('見送る',()=>{render();say('手順は変更していません。');}))));
    say('復元できることを確認しました。まだ変更はありません。');
  }
  function method() {
    const share=action('手順だけを署名して書き出す',()=>run(async()=>{
      fresh();
      ensure(!delivery,'直前のダウンロードを確認してください。');
      const atlas=await signer();
      fresh();
      const token=await atlas.signCircuit(current.plan.depth,life);
      fresh();
      download('kagiroi-circuit.kagiroi',token,'復元手順');
    }));
    share.disabled=!current || !writable();
    const load=choose('.kagiroi','rk-letter','届いた手順を検証',file=>run(async()=>{
      render();
      const choice=await readPlanFile(file,build);
      ensure(modal.open);
      proposal(choice);
    }));
    const reset=action('同梱の手順に戻す',()=>run(()=>select(null)));
    reset.disabled=saved==null || !writable();
    const section=group('手順を街に渡す',
      '同じ配布版の街向けに、仮名の公開鍵、標準の回路と固定見本の検証結果を保存します。初回はこの街の署名鍵を作ります。メモの内容や識別値、端末で育てた探索法は含みません。',
      box('row',share,load,reset));
    // Without a usable method the way back is here, so it must not be folded.
    return book && current?fold('手順の共有と切り替え',section):section;
  }
  // One picture before any word of the method: a note becomes pieces with
  // spares, some are lost, and the same note comes back.
  function picture(plan) {
    const total=8+plan.depth, most=plan.minimum-1;
    const {board}=pieceBoard(total,{missing:Array.from({length:most},(_,i)=>(i*13+2)%total)});
    const end=(name,label)=>{
      const n=box('end',mark(name),el('span',label));
      return n;
    };
    const words=box('promise',el('strong','どの '+most+' 片が壊れても、元のメモに戻せます'),
      el('p','メモを8片に分け、予備を '+plan.depth+' 片つけて1つのファイルにします。'),
      box('legend',box('key rk-text',el('i'),el('span','本文')),box('key',el('i'),el('span','予備')),
        box('key rk-gone',el('i'),el('span','壊れた片'))));
    return box('hero',box('flow',end('memo','メモ'),board,end('check','元どおり')),words);
  }
  // The visitor breaks the pieces; every answer is a real repair of the
  // file that is about to be saved, checked against the text by its hash.
  function trial(file,plan,intact) {
    const lines=file.content.trimEnd().split('\n'), lost=new Set(), most=plan.minimum-1;
    const verdict=box('verdict'), text=el('pre');
    verdict.setAttribute('role','status');
    text.setAttribute('aria-label','残った片から戻したメモ');
    const sample=box('sample',verdict,text);
    let turn=0;
    const {board,show}=pieceBoard(lines.length,{press(i) {
      if(!lost.delete(i)) lost.add(i);
      void answer();
    }});
    async function answer() {
      const id=++turn;
      show(lost);
      let copy=null;
      try { copy=await recoverNote(lines.filter((_,i)=>!lost.has(i)).join('\n')); } catch { /* too few pieces */ }
      if(id!==turn || !modal.open) return;
      const whole=copy?.digest===file.digest;
      verdict.dataset.whole=String(whole);
      verdict.replaceChildren(mark(whole?'check':'alert'),el('strong',!lost.size?'片を押すと壊せます。何片まで戻せるか試してください。':
        whole?lost.size+' 片こわれても、元のメモに戻せました。':lost.size+' 片こわれると、もう戻せません。'),
        el('small','必ず戻せるのは '+most+' 片まで'));
      text.textContent=whole?copy.text:'';
      text.hidden=!whole;
    }
    const pick=fn=>()=>run(async()=>{
      intact();
      lost.clear();
      fn();
      await answer();
    });
    void answer();
    return box('trial',board,sample,box('row',
      action('本文の8片を全部こわす',pick(()=>{for(let i=0;i<8;i++) lost.add(i);})),
      action('でたらめに '+most+' 片こわす',pick(()=>{
        while(lost.size<most) lost.add(Math.floor(Math.random()*lines.length));
      })),
      action('全部もどす',pick(()=>{}))));
  }
  function privateFile() {
    const result=box('result');
    const create=action('復元ファイルを作る',()=>run(async()=>{
      result.replaceChildren();
      ensure(!delivery,'直前のダウンロードを確認してください。');
      const text=book.read();
      ensure(text.length,'メモが空です。何か書いてから作ってください。');
      const {plan}=current;
      const file=await protectNote(text,plan.depth,current.machine);
      const intact=()=>{
        ensure(book.read()===text,'メモが変わりました。もう一度作成してください。');
        ensure(saved===undefined || saved===localStorage.getItem(planKey),'復元手順が変わりました。開き直してください。');
      };
      intact();
      const write=action('復元ファイルを保存',()=>run(()=>{
        intact();
        download('kagiroi-dawn-note.kgr',file.content,'メモの復元ファイル');
        write.disabled=true;
      }),'primary');
      result.append(el('h3','できました。保存する前に、壊して試せます'),trial(file,plan,intact),
        box('row',write,el('small','本文 '+file.length.toLocaleString('ja-JP')+' B → ファイル '+file.content.length.toLocaleString('ja-JP')+' B')));
      say('この端末で作成しました。まだダウンロードしていません。');
      result.scrollIntoView({block:'nearest'});
    }),'primary');
    create.disabled=!current;
    const load=choose('.kgr','rk-restore','復元ファイルを開く',file=>run(async()=>{
      result.replaceChildren();
      const data=await openRescue(file);
      ensure(modal.open);
      const insert=action('メモの末尾に加える',()=>run(()=>{
        ensure(writable());
        book.append(data.text);
        insert.disabled=true;
        close();
      }),'primary');
      insert.disabled=!writable();
      const view=el('pre',data.text);
      view.setAttribute('aria-label','復元した本文');
      const gone=data.missing.length;
      const verdict=box('verdict',mark('check'),
        el('strong',gone?gone+' 片が欠けていましたが、元のメモに戻せました。':'欠けた片はありません。元のメモのままです。'));
      verdict.dataset.whole='true';
      result.append(pieceBoard(8+data.depth,{missing:data.missing}).board,verdict,view,
        box('row',insert,el('small','作成者は確認できません。内容を読んでから加えてください。自動保存はしません。')),
        fold('照合した値',el('p','データの欠損 '+data.lostData+' 片　／　復元用の欠損 '+data.lostParity+' 片　／　本文の SHA-256'),
          el('code',data.digest)));
      say('現在のメモは変えていません。');
      result.scrollIntoView({block:'nearest'});
    }));
    create.prepend(mark('memo'));
    load.querySelector('button').prepend(mark('open'));
    return box('start',box('row rk-choices',create,load),
      el('p','ファイルは暗号化されません。丸ごと失くしたときのために、別の場所にも置いてください。'),result);
  }
  function studyPanel() {
    const active=current.method,from=active?.epochs??0;
    const selector=(n,hash)=>JSON.stringify(['search-v1',build,n,hash]);
    const report=box('study-result');
    const terms=['追加ペア','2段で完成する式','未完成の式','中間式が2本要る出力','分解の候補','共用回数','最大の共用数','未完成と共用の積'];
    const kept={plateau:'練習で差が出ず維持',reserve:'別の9課題で悪化し見送り',installed:'メモ用の探索で悪化し見送り'};
    const history=result=>{
      const list=el('ol',null,'history');
      const first=result.history[0]?.before.xors||1;
      for(const row of result.history) {
        const change=row.child.flatMap((weight,i)=>weight!==row.parent[i]?
          [terms[i]+(weight===0?'を除外':(weight>0?'が多い':'が少ない')+'案を優先')]:[]);
        const cost=row.before.xors+' → '+row.after.xors;
        const item=el('li');
        // Both bars share the first row's scale: a shorter one is less work.
        const bar=el('i',null,'bar');
        bar.style.setProperty('--was',row.before.xors/first*100+'%');
        bar.style.setProperty('--now',row.after.xors/first*100+'%');
        bar.dataset.better=String(row.after.xors<row.before.xors);
        item.append(el('strong','探索 '+row.epoch),el('span',row.accepted?change.join('、'):kept[row.verdict]),
          el('span',cost+' 回'),bar);
        list.append(item);
      }
      return list;
    };
    const advance=count=>action(count===1?'1世代試す':count+'世代を続けて試す',()=>run(async()=>{
      fresh();
      report.replaceChildren();
      for(const k of Object.keys(report.dataset)) delete report.dataset[k];
      say('探索規則を組み替えて、別の復元課題でも比べています。');
      const {result,stats,gpu,hash,kernel:trial}=await runStudy({
        epochs:from+count,allocation:current.allocation,resume:current.resume,kernel
      },life,e=>say('探索 '+e.epoch+'　'+e.programs+' 通りの規則を比較しました。'));
      fresh();
      const device=gpu?(gpu.architecture.startsWith('metal')?'Metal':'WebGPU'):'CPU';
      const last=result.history.at(-1);
      const changed=result.history.slice(from).some(r=>r.accepted);
      const before=current.machine?.xors??result.original;
      report.dataset.device=device;
      report.dataset.scores=stats.gpuScores;
      report.dataset.digest=hash;
      const change=el('strong',before+' → '+last.xors+' 回の XOR');
      const summary=box('study-head',change,el('small',device+' で計算'));
      const places=result.history.filter(r=>r.accepted && r.xors===last.xors).map(r=>r.place);
      const details=el('p',result.size.toLocaleString('ja-JP')+' 案から上位 '+result.budget+
        ' 案を組み立てました。最初の探し方では XOR が '+result.initial+' 回。'+last.xors+
        ' 回で済む回路が見つかった順位は '+places.join(' → ')+' 番目です。');
      const proof=el('p','カーネルのコピー（'+
        trial.bytes.toLocaleString('ja-JP')+' B）から '+trial.lost+' 片を外し、復元後の SHA-256 が一致しました。');
      const use=action(changed?'この探索法を使う':'試行履歴を引き継ぐ',
        ()=>run(()=>select(selector(result.epochs,hash))),'primary');
      report.replaceChildren(summary,details,el('small','規則の変更と練習8課題の合計 XOR'),history(result),proof,
        el('p',gpu?'GPU の評価 '+stats.gpuScores.toLocaleString('ja-JP')+' 件を CPU でも照合しました。':'この端末では CPU を使いました。'),
        box('row',use,action('見送る',()=>{render();say('今の探索法を保ちました。');})));
      say(changed?'新しい探索法が見つかりました。まだ切り替えていません。':
        '今回は今の探索法が残りました。試行履歴を引き継ぐと次の範囲を探します。');
      report.scrollIntoView({block:'nearest'});
    }));
    const controls=box('row');
    if(from<epochLimit) controls.append(advance(1));
    if(from+4<=epochLimit) controls.append(advance(4));
    if(from) {
      controls.append(action('探索を1世代戻す',()=>run(()=>select(from===1?null:
        selector(from-1,active.history.at(-1).parentHash)))));
    }
    for(const control of controls.children) control.disabled=!writable();
    const section=group('探し方を育てる',
      'Kagiroi が回路の探し方を書き換え、練習とは別の9課題でも確かめます。比べるのは計算回数です。メモ本文は使いません。',
      controls,report);
    if(active) section.append(el('small','継承した規則と練習8課題の合計 XOR'),history(active));
    if(from===epochLimit) section.append(el('p','今回の探索上限に達しました。'));
    return book?fold('探し方を育てる（実験）',section):section;
  }
  const numbers=feature=>fold('しくみと数値',feature);
  function render() {
    pane.replaceChildren();
    if(current) {
      const {plan,city,generation}=current;
      const name=current.method?'探索 '+current.method.history.findLast(r=>r.accepted).epoch+' で得た回路':
        city?city.name+' から採用':generation?'第'+generation+'世代の回路':'この端末で選んだ回路';
      const feature=box('feature',el('strong',name),summary(plan,current.machine),
        el('p','片はデータと復元用の両方を数えます。残った片の組み合わせによっては、さらに多くの欠けを直せます。'));
      pane.append(picture(plan));
      if(book) pane.append(privateFile(),numbers(feature));
      else pane.append(feature);
    } else if(book) pane.append(privateFile());
    if(kernel && current?.allocation) pane.append(studyPanel());
    pane.append(method());
  }
  checkDelivery();
  run(async()=>{
    try {
      saved=localStorage.getItem(planKey);
      current=await readPlan(saved,build,life);
    } catch {
      say('保存した手順を照合できません。同梱版に戻すか、以前の復元ファイルを開けます。',true);
    }
    if(!modal.open) return;
    render();
    if(event) {
      const next=await guestPlan(event);
      if(modal.open) proposal(next);
    }
  });
}
