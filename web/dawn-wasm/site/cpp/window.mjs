import {windowTitle} from '../dawn-parts.mjs';
import {bytes} from '../document-search.mjs';
import {distribution} from './sdk.mjs';
import {install,kit,previous,save} from './library.mjs';

function node(tag,text,cls) {
  const el=document.createElement(tag);
  if (text) el.textContent=text;
  if (cls) el.className=cls;
  return el;
}
function button(id,label,action) {
  const b=node('button',label);
  b.type='button';
  b.id='cpp-'+id;
  b.onclick=action;
  return b;
}
function field(id,label) {
  const input=node('textarea');
  input.id='cpp-'+id;
  input.setAttribute('aria-label',label);
  input.spellcheck=false;
  input.autocomplete='off';
  input.autocapitalize='off';
  input.maxLength=65536;
  return input;
}
function file(name,accept,action) {
  const input=node('input');
  input.type='file';
  input.accept=accept;
  input.id='cpp-'+name;
  input.hidden=true;
  input.onchange=()=>{
    const f=input.files[0];
    input.value='';
    if (f) action(f);
  };
  return input;
}
function caption(label,extra) {
  const line=node('div',null,'cpp-caption');
  line.append(node('strong',label),extra);
  return line;
}

export function studio({notebook,download}) {
  let ticket,dialog,worker,timer,active=0,serial=0,sourceBlob,choice,original,saved,initialising;
  const editor=field('source','C++ ソース');
  editor.wrap='off';
  const input=field('input','標準入力');
  const output=node('pre',null,'cpp-output');
  output.id='cpp-output';
  output.tabIndex=0;
  output.setAttribute('aria-label','標準出力と診断');
  const gutter=node('pre',null,'cpp-gutter');
  gutter.setAttribute('aria-hidden','true');
  const message=node('p',null,'dawn-status');
  message.id='cpp-status';
  message.setAttribute('role','status');
  const caret=node('span');
  const title=node('span');
  const size=node('span');
  const race=node('div',null,'cpp-race');
  const kitLine=node('div',null,'cpp-setup');
  const setup=file('kit','.tar.gz,.gz',async f=>{
    try {
      notify('開発キットを確認中…');
      await install(f);
      sourceBlob=f;
      notify('開発キットをこのブラウザに保存しました。');
    } catch (e) { fail(e); }
    controls();
  });
  const site=node('a','配布元で '+distribution.filename+' を取得');
  Object.assign(site,{href:distribution.url,target:'_blank',rel:'noopener noreferrer'});
  kitLine.append(button('install','開発キットを選択',()=>setup.click()),site,setup);
  kitLine.hidden=true;
  const open=file('file','.cpp,.cxx,.cc',async f=>{
    try {
      if (!/\.c(pp|xx|c)$/i.test(f.name) || f.size>65536) throw Error('64 KiB 以下の .cpp、.cc、.cxx を選択してください。');
      const before=editor.value;
      const value=new TextDecoder('utf-8',{fatal:true}).decode(await f.arrayBuffer());
      if (value.includes('\0') || before!==editor.value) throw Error('読み込みを中止しました。');
      replace(value);
    } catch (e) { fail(e); }
  });
  const load=button('load','開く',()=>open.click());
  const reset=button('sample','集計の例',()=>replace(original));
  const write=button('save','保存',async()=>{
    try {
      if (bytes(editor.value)>65536) throw Error('ソースが 64 KiB を超えています。');
      saved=await save(editor.value,saved?.id);
      notify('このブラウザに main.cpp を保存しました。');
    } catch (e) { fail(e); }
    controls();
  });
  const exportSource=button('export','書き出す',()=>downloadFile(editor.value,'text/plain;charset=utf-8','main.cpp'));
  const binary=button('wasm','Wasm を書き出す',()=>downloadFile(choice.image,'application/wasm','main.wasm'));
  const run=button('run','実行',()=>start(false));
  run.className='dawn-primary';
  run.title='⌘ / Ctrl ＋ Enter';
  run.setAttribute('aria-keyshortcuts','Control+Enter Meta+Enter');
  const compare=button('compare','最適化を比較',()=>start(true));
  compare.title='入力を固定し、実行順を入れ替えて出力と時間を照合。条件を満たす小さい版を選びます。';
  const stop=button('stop','停止',()=>cancel('実行を停止しました。'));
  const paste=button('append','メモの末尾へ',()=>{
    try {
      if (!canApply()) return;
      notebook.append(choice.output,ticket);
      dialog.close();
    } catch (e) { fail(e); }
  });
  const swap=button('replace','選択を置換',()=>{
    try {
      if (!canApply() || !ticket?.selected) return;
      notebook.append(choice.output,ticket,true);
      dialog.close();
    } catch (e) { fail(e); }
  });
  function canApply() {
    return Boolean(ticket && choice?.image && choice.status===0 && choice.output && choice.textOutput);
  }
  const reread=button('reread','メモから',()=>{
    try { ticket=notebook.capture(); input.value=ticket.input; invalidate(); }
    catch (e) { fail(e); }
  });

  const dirty=()=>original!==undefined && editor.value!==(saved?.source??original);
  function notify(text,issue=false) {
    message.textContent=text;
    message.dataset.issue=String(issue);
  }
  const fail=e=>notify(e.message||'処理を完了できませんでした。',true);
  function downloadFile(value,type,name) {
    try {
      download(value,type,name);
      notify('書き出しを依頼しました。メモの画面で保存先を確認してください。');
    } catch (e) { fail(e); }
  }
  function controls() {
    const blocked=Boolean(active) || original===undefined;
    stop.hidden=!active;
    run.disabled=compare.disabled=blocked || !sourceBlob || !editor.value.trim();
    load.disabled=reset.disabled=exportSource.disabled=blocked;
    write.disabled=blocked || !dirty();
    paste.disabled=swap.disabled=!canApply();
    swap.hidden=!ticket?.selected;
    reread.textContent=ticket?.selected?'選択範囲から':'メモから';
    binary.disabled=!choice?.image;
    title.textContent=dirty()?'未保存':saved?'保存済み':'例';
    kitLine.hidden=Boolean(sourceBlob);
    reset.disabled||=editor.value===original;
  }
  function replace(value) {
    if (dirty() && !confirm('編集中の main.cpp を入れ替えますか？')) return;
    editor.value=value;
    editor.scrollTop=editor.scrollLeft=0;
    editor.setSelectionRange(0,0);
    invalidate();
    editor.focus();
  }
  function terminate() {
    clearTimeout(timer);
    worker?.terminate();
    worker=null;
    active=0;
  }
  function cancel(reason) {
    terminate();
    controls();
    notify(reason,true);
  }
  function position() {
    const prefix=editor.value.slice(0,editor.selectionStart);
    caret.textContent=prefix.split('\n').length+' 行  '+(prefix.length-prefix.lastIndexOf('\n'))+' 列';
  }
  function invalidate() {
    if (active) terminate();
    choice=null;
    race.replaceChildren();
    output.textContent='';
    size.textContent='';
    gutter.textContent=Array.from({length:editor.value.split('\n').length},(_,i)=>i+1).join('\n');
    gutter.scrollTop=editor.scrollTop;
    position();
    controls();
    notify(sourceBlob?'C++20  ·  Clang 23  ·  この端末で実行':'一度だけ開発キットを選んでください。');
  }
  function render(result) {
    choice=result;
    output.textContent=[result.output,result.stderr,result.diagnostics].filter(Boolean).join('\n');
    output.scrollTop=0;
    race.replaceChildren();
    for (const row of result.rows) {
      const line=node('div');
      const winner=row.level===result.level;
      const bytes=row.size ? row.size.toLocaleString('ja-JP')+' B' : '';
      line.dataset.selected=String(winner);
      const median=row.times?.length ? row.times.map(t=>t.toFixed(2)).join(' / ')+' ms' : '';
      line.append(node('strong','-O'+row.level),node('span',bytes),
        node('span',row.issue || median),node('span',winner?'選択':''));
      if (row.id) line.title='SHA-256  '+row.id;
      race.append(line);
    }
    size.textContent='終了 '+result.status;
    message.title='ソース  '+result.source+(result.id?'\nWasm  '+result.id:'');
    notify(!result.image?'採用できる実装がありません。出力を確認してください。':
      (result.exhausted?'同じ入力で全 5 設定を比較済み。':result.rows.length>1?'この入力で比較。':'')+
      ' -O'+result.level+'  ·  ビルドと実行 '+(result.elapsed/1000).toFixed(2)+' 秒',!result.image);
    controls();
  }
  function arm(id,running) {
    clearTimeout(timer);
    timer=setTimeout(()=>{
      if (active===id) cancel(running?'実行時間の上限に達しました。':'ビルドの時間上限に達しました。');
    },running?4000:45000);
  }
  async function start(tune) {
    if (active || run.disabled) return;
    invalidate();
    const id=++serial;
    active=id;
    controls();
    notify('準備中…');
    arm(id,false);
    try {
      let bytes;
      if (!worker) {
        bytes=await sourceBlob.arrayBuffer();
        if (active!==id) return;
        worker=new Worker(new URL('./worker.mjs',import.meta.url),{type:'module'});
        const current=worker;
        worker.onerror=e=>{ if (worker===current) cancel(e.message||'実行環境を起動できませんでした。'); };
        worker.onmessageerror=()=>{ if (worker===current) cancel('結果を受け取れませんでした。'); };
        worker.onmessage=({data})=>{
          if (worker!==current || data.id!==active) return;
          if (data.stage) {
            notify(data.stage+'…');
            arm(active,data.running);
            return;
          }
          clearTimeout(timer);
          active=0;
          if (data.error) {
            output.textContent=data.error;
            notify('実行を完了できませんでした。',true);
            controls();
          } else render(data.result);
        };
      }
      worker.postMessage({id,bytes,tune,source:editor.value,input:input.value},bytes?[bytes]:[]);
    } catch (e) { if (active===id) cancel(e.message); }
  }

  function build() {
    dialog=node('dialog',null,'dawn-window');
    dialog.id='cpp-studio';
    dialog.setAttribute('aria-label','C++ 工房');
    const bar=node('div',null,'toolbar');
    bar.append(open,load,reset,write,exportSource,node('span'),stop,compare,run);
    const panes=node('div',null,'cpp-panes');
    const left=node('section');
    const right=node('section');
    const code=node('div',null,'cpp-code');
    code.append(gutter,editor);
    const foot=node('div',null,'cpp-caption');
    foot.append(node('span','C++20   ·   UTF-8'),caret);
    left.append(caption('main.cpp',title),code,foot);
    const actions=node('div',null,'toolbar');
    actions.append(binary,paste,swap);
    right.append(caption('標準入力',reread),input,caption('出力',size),output,race,actions);
    panes.append(left,right);
    dialog.append(windowTitle('C++ 工房',()=>dialog.close()),kitLine,bar,panes,message);
    document.body.append(dialog);
    dialog.onclose=()=>{
      terminate();
      choice=null;
      ticket=null;
      input.value=output.textContent='';
    };
    addEventListener('hashchange',()=>{
      if (location.hash!=='#notes' && dialog.open) dialog.close();
    });
    editor.onscroll=()=>{ gutter.scrollTop=editor.scrollTop; };
    editor.onselect=editor.onclick=editor.onkeyup=position;
    editor.oninput=input.oninput=invalidate;
    dialog.onkeydown=e=>{
      if (e.isComposing || !(e.ctrlKey || e.metaKey) || e.altKey) return;
      const action={Enter:run,s:write,o:load}[e.key];
      if (!action) return;
      e.preventDefault();
      action.click();
    };
    controls();
  }
  async function prepare() {
    const [response,stored,blob]=await Promise.all([
      fetch(new URL('./summary.cpp',import.meta.url),{mode:'same-origin',redirect:'error'}),
      previous().catch(()=>null),kit().catch(()=>null)]);
    if (!response.ok) throw Error('集計の例を開けませんでした。');
    const sample=await response.text();
    if (stored && (typeof stored.source!=='string' || bytes(stored.source)>65536 ||
        typeof stored.id!=='string')) throw Error('保存ソースの形式を確認してください。');
    original=sample;
    saved=stored;
    sourceBlob=blob;
    editor.value=stored?.source??sample;
    editor.setSelectionRange(0,0);
    editor.scrollTop=editor.scrollLeft=0;
    editor.readOnly=false;
  }
  async function show() {
    if (!dialog) build();
    if (dialog.open) return;
    ticket=notebook.capture();
    input.value=ticket.input;
    dialog.showModal();
    if (original===undefined) {
      editor.readOnly=true;
      notify('開発環境を確認中…');
      try { await (initialising??=prepare()); }
      catch (e) { initialising=null; fail(e); return; }
    }
    invalidate();
    if (dialog.open) editor.focus();
  }
  return {show,dirty};
}
