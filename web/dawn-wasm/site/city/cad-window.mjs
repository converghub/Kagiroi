import { cadKey, compileCad, nextCad, openCad, reviewCad } from './cad-program.mjs';
import { cadPreview, cadViewer } from './cad-draw.mjs';

function element(tag,text='',cls='') {
  const node=document.createElement(tag);
  node.textContent=text;node.className=cls;
  return node;
}
function button(label,fn) {
  const b=element('button',label);
  b.type='button';b.onclick=fn;
  return b;
}
function style() {
  if(document.querySelector('link[data-cad]')) return;
  const css=element('link');
  css.dataset.cad='';
  css.rel='stylesheet';css.href=new URL('./cad-window.css',import.meta.url);
  document.head.append(css);
}

function run(program,files,signal) {
  return new Promise((resolve,reject)=>{
    signal.throwIfAborted();
    reviewCad(program);
    const worker=new Worker(new URL('./cad-worker.mjs',import.meta.url),{type:'module'});
    const timer=setTimeout(()=>end(Error('比較を時間内に確認できませんでした。図面を小さくしてください。')),8000);
    const cancel=()=>end(signal.reason);
    function end(error,result) {
      signal.removeEventListener('abort',cancel);
      clearTimeout(timer);
      worker.terminate();
      if(error) reject(error);
      else resolve(result);
    }
    signal.addEventListener('abort',cancel,{once:true});
    worker.onmessage=({data})=>data?.result?end(null,data.result):end(Error(data?.error??'比較を中止しました。'));
    worker.onerror=worker.onmessageerror=()=>end(Error('図面比較の検証を開始できませんでした。'));
    try {worker.postMessage({program,files});} catch(error) {end(error);}
  });
}

// The offline letter path can only run the built-in pair, never user files.
export const trialCad=(program,signal)=>run(program,null,signal);
export const cadRights='選んだ2枚をこの端末で比較します。図面・ファイル名は保存も送信もしません。';
export const cadSummary=plan=>plan.kinds.join('・')+' ／ '+plan.change+'を'+plan.colour+'で表示';
const constraints='テキスト DXF 各8 MiB・2万図形まで。平面の線分、円、円弧、直線ポリライン（辺単位）が対象です。文字、ブロック、色、線種などは比較しません。';

function showWindow(program,sample,allowed,onFilter) {
  const dialog=element('dialog','','cad-window');
  dialog.setAttribute('aria-label','図面比較');
  dialog.dataset.colour=program.plan.colour;
  dialog.addEventListener('keydown',e=>e.stopPropagation());
  const bar=element('div','','cad-top');
  const title=element('div');
  title.append(element('h2','図面比較'),element('span',cadSummary(program.plan)));
  const exit=button('閉じる',close);
  bar.append(title,exit);
  const body=element('div','','cad-body');
  const picker=element('div','','cad-files');
  const status=element('div','','cad-info');
  status.setAttribute('role','status');
  const view=element('div');
  let controller;
  function clear() {
    controller?.abort();
    controller=new AbortController();
    view.replaceChildren();
    return controller.signal;
  }
  const fields=['前回の図面','今回の図面'].map((label,i)=>{
    const row=element('label');
    const input=element('input');
    input.type='file';input.accept='.dxf';input.autocomplete='off';
    input.setAttribute('aria-label',label);
    const file=element('span','DXF を選択');
    input.onchange=()=>{
      file.textContent=input.files[0]?.name??'DXF を選択';
      compare();
    };
    row.append(element('b','0'+(i+1)+'　'+label),file,input);
    picker.append(row);
    return {input,file};
  });
  function reset() {
    for(const {input,file} of fields) {
      input.value='';file.textContent='DXF を選択';
    }
    status.textContent='見本図面　2枚を選ぶと自動で比較します。';
    const signal=clear();
    view.append(cadViewer(sample,program.plan.change,()=>{},signal));
  }
  async function compare() {
    const signal=clear();
    const files=fields.map(({input})=>input.files[0]);
    if(!files.every(Boolean)) {
      status.textContent='もう1枚を選んでください。';
      return;
    }
    status.textContent='選んだ2枚を比較しています…';
    try {
      allowed();
      const result=await run(program,files,signal);
      if(signal.aborted) return;
      allowed();
      status.textContent='比較完了　閉じると図面の選択を解除します。';
      let used=false;
      view.append(cadViewer(result,program.plan.change,change=>{
        if(!used) {
          used=true;
          if(onFilter(change)) status.textContent='よく使う絞り込みを、街の「道具」に提案しました。';
        }
      },signal));
    } catch(error) { if(!signal.aborted) status.textContent=error.message; }
  }
  const row=element('div','','cad-row');
  row.append(status,button('選択を解除',reset));
  const limits=element('details','','cad-help');
  limits.append(element('summary','比較できる図形とファイルの取り扱い'),element('small',constraints+' '+cadRights));
  body.append(picker,row,view,limits);
  dialog.append(bar,body);
  // The native close event arrives on a later task. Release selections
  // synchronously even on pagehide, cancellation or a revoked grant.
  function close() {
    if(!dialog.isConnected) return;
    controller?.abort();
    for(const {input,file} of fields) {input.value='';file.textContent='';}
    view.replaceChildren();
    if(dialog.open) dialog.close();
    dialog.remove();
    removeEventListener('hashchange',close);
    removeEventListener('pagehide',close);
  }
  dialog.addEventListener('cancel',event=>{event.preventDefault();close();});
  dialog.addEventListener('close',close,{once:true});
  document.body.append(dialog);
  dialog.showModal();
  addEventListener('hashchange',close);
  addEventListener('pagehide',close);
  reset();
  return close;
}

// CAD and numeric tools have independent grants. No change to a drawing
// changes a saved recipe. Suggestions are based only on repeated manual
// display choices in this session and still require validation and approval.
export function mountCad(slot,dock,{signal,writable,propose,invalidate,onCad}) {
  const launcher=element('div');
  launcher.id='cad-dock';launcher.hidden=true;
  dock.after(launcher);
  let raw,state,verification,pending,close,priorFilter;
  const help=element('small');
  const actions=element('div','','kwp-actions');
  const installed=element('div','','cad-installed');
  const hint=element('div','','kwp-actions');
  slot.append(installed);
  const ensure=expected=>{
    if(signal.aborted || !writable()) throw Error('編集できるタブで操作してください。');
    if(raw!==expected || localStorage.getItem(cadKey)!==expected)
      throw Error('図面比較の版が変わりました。もう一度検算してください。');
  };
  const capture=fn=>async()=>{
    try {await fn();} catch(error) {if(!signal.aborted && error.name!=='AbortError') help.textContent=error.message;}
  };
  const revoke=button('図面比較と許可を消す',capture(()=>{
    ensure(raw);
    localStorage.removeItem(cadKey);
    refresh();
  }));
  function rememberFilter(change) {
    const repeat=change===priorFilter;
    priorFilter=change;
    if(!repeat || state.current.plan.change!=='差分') return false;
    const {kinds,colour}=state.current.plan;
    const request='DXFの'+kinds.join('と')+'の'+change+'だけを'+colour+'で表示して';
    hint.replaceChildren(element('small','このタブで2回続けて「'+change+'」を選びました。'),
      button('「'+change+'だけ」を依頼欄に入れる',capture(()=>{
        ensure(raw);propose(request,true);hint.replaceChildren();
      })),button('提案を閉じる',()=>hint.replaceChildren()));
    return true;
  }
  function access() {
    for(const node of [installed,launcher]) for(const b of node.querySelectorAll('button')) {
      b.disabled=!writable();
      b.title=b.disabled?'編集できるタブで操作してください。':'';
    }
  }
  function mount(sample) {
    const {current,previous,revision}=state, expected=raw;
    const open=capture(()=>{
      ensure(expected);
      close?.();
      close=showWindow(current,sample,()=>ensure(expected),rememberFilter);
    });
    const launch=button('図面比較を開く',open);
    const icon=button('図面比較',open);
    launcher.replaceChildren(icon);
    launcher.hidden=false;
    actions.replaceChildren(launch,button('依頼を直す',capture(()=>{
      ensure(expected);propose(current.plan.request);
    })));
    if(previous) actions.append(button('前の図面比較に戻す',capture(async()=>{
      ensure(expected);
      const result=await test(previous);
      ensure(expected);
      save({program:previous,sample:result,expected});
    })));
    actions.append(revoke);
    help.textContent='図面比較 第'+revision+'版　'+cadSummary(current.plan);
    access();
  }
  async function recheck(saved) {
    const expected=raw;
    verification=new AbortController();
    const checking=verification.signal;
    try {
      state=openCad(raw);
      style();
      help.textContent='図面比較の命令と見本を再確認しています。';
      const sample=saved?.raw===expected?saved.sample:await trialCad(state.current,checking);
      if(checking.aborted || expected!==localStorage.getItem(cadKey)) return;
      mount(sample);
      onCad?.(state.current.code,state.revision);
    } catch {
      if(!checking.aborted) {
        state=null;
        help.textContent='図面比較を検証できませんでした。起動を停止しました。';
      }
    }
  }
  function cancel() {pending?.abort();pending=null;}
  function refresh(saved) {
    let next;
    try {next=localStorage.getItem(cadKey);}
    catch {next=null;}
    if(next!==raw) {
      close?.();cancel();verification?.abort();
      if(raw!==undefined) invalidate();
      onCad?.(null);
      state=null;raw=next;priorFilter=null;
      launcher.hidden=true;launcher.replaceChildren();
      hint.replaceChildren();actions.replaceChildren(revoke);
      slot.hidden=next===null;
      if(next!==null) {
        installed.replaceChildren(help,actions,hint);
        recheck(saved);
      }
    }
    access();
  }
  async function test(program) {
    cancel();
    pending=new AbortController();
    return trialCad(program,pending.signal);
  }
  async function prepare(text) {
    const expected=raw;
    ensure(expected);
    style();
    const program=compileCad(text);
    const sample=await test(program);
    ensure(expected);
    return {program,sample,expected};
  }
  function preview({program,sample}) {
    const source=element('code',program.code);
    source.hidden=true;
    const inspect=button('生成した Wasm を見る',()=>{
      source.hidden=!source.hidden;
      inspect.textContent=source.hidden?'生成した Wasm を見る':'命令を閉じる';
    });
    return [element('p',cadSummary(program.plan)),cadPreview(sample,program.plan.change,pending.signal),
      element('small',constraints),element('small',cadRights),
      element('small','配置すると、比較条件・命令と許可を前版まで保存します。'),inspect,source];
  }
  function save({program,sample,expected}) {
    ensure(expected);
    const next=nextCad(raw,program);
    localStorage.setItem(cadKey,next);
    refresh({raw:next,sample});
  }
  addEventListener('storage',e=>{if(e.key===cadKey || e.key===null) refresh();},{signal});
  signal.addEventListener('abort',()=>{close?.();cancel();verification?.abort();launcher.remove();},{once:true});
  return {cancel,refresh,prepare,preview,save};
}
