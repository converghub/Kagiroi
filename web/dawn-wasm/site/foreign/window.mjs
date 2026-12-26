import {windowTitle} from '../dawn-parts.mjs';
import {bundleConfig} from '../assets.mjs';
import {digest} from '../cpp/sdk.mjs';
import {programInputs} from './inputs.mjs';
import {binaryOutput} from './pictures.mjs';
import {checkInputs,checkLibraries,identify,limit} from './format.mjs';
import {inspectKex} from './kex.mjs';

function element(tag,text,cls) {
  const node=document.createElement(tag);
  if (text) node.textContent=text;
  if (cls) node.className=cls;
  return node;
}
function button(label,id,fn) {
  const b=element('button',label);
  b.type='button';
  b.id='foreign-'+id;
  b.onclick=fn;
  return b;
}
const names={interpreter:'逐次実行',jit:'自動変換',cached:'命令再利用',win32:'Win32 互換'};
const ms=n=>n.toLocaleString('ja-JP',{maximumFractionDigits:2})+' ms';

export function programs(trigger,fromNote,notebook,status) {
  const sheet=element('dialog',null,'dawn-window');
  sheet.id='foreign-window';
  sheet.setAttribute('aria-label','ファイルから実行');
  const pick=element('input');
  pick.type='file';
  pick.id='foreign-file';
  pick.hidden=true;
  const choose=button('ファイルを選ぶ','choose',()=>pick.click());
  const deps=element('input');
  deps.type='file';
  deps.id='foreign-libraries';
  deps.multiple=deps.hidden=true;
  const add=button('ライブラリを追加…','add',()=>deps.click());
  const collection=element('div');
  collection.id='foreign-collection';
  const format=element('span');
  format.id='foreign-format';
  const details=element('details'),facts=element('dl');
  const caption=element('summary');
  details.append(caption,facts);
  const filename=element('strong');
  filename.dir='auto';
  const line=element('div',null,'row');
  line.append(choose,filename,add);
  const stdin=element('textarea');
  stdin.id='foreign-input';
  stdin.maxLength=65536;
  stdin.spellcheck=false;
  stdin.placeholder='標準入力（省略可）';
  stdin.setAttribute('aria-label','標準入力');
  const consoleView=element('pre');
  consoleView.id='foreign-output';
  consoleView.tabIndex=0;
  consoleView.setAttribute('aria-label','出力');
  const summary=element('div');
  summary.id='foreign-metrics';
  const actions=element('div',null,'toolbar');
  const run=button('実行','run',()=>start(preferred));
  run.className='dawn-primary';
  const compare=button('変換を比較','compare',()=>start('compare'));
  const stop=button('停止','stop',()=>abort('停止しました。'));
  actions.append(format,stop,compare,run);
  const notice=element('p',null,'dawn-status');
  notice.id='foreign-status';
  notice.setAttribute('role','status');
  const intro='ELF と EXE は一時環境で実行します。KEX は ML-DSA-87 の開発署名を確認できます。';
  const lead=element('p',intro);
  const apply=element('div',null,'toolbar');
  apply.id='foreign-edit';
  const append=button('メモの末尾へ','append',()=>commit(false));
  const replace=button('選択を置換','replace',()=>commit(true));
  apply.append(element('span','標準出力を反映'),append,replace);
  const inputs=programInputs({element,button,current:()=>selected,feedback:say,
    changed(text) { clear(); if (text) say(text); }});
  const binary=binaryOutput(element,button);
  sheet.append(windowTitle('ファイルから実行',()=>sheet.close()),lead,pick,deps,line,collection,inputs.root,
    actions,stdin,binary.root,consoleView,apply,summary,details,notice);
  document.body.append(sheet);
  let selected,worker,timer,preferred,ticket,output,sequence=0,reading=false;
  function commit(swap) {
    if (!ticket || !output || worker || (swap && !ticket.selected)) return;
    try {
      notebook.append(output,ticket,swap);
      output=null;
      sheet.close();
    } catch (error) { say(error.message,true); }
  }

  function say(text,issue=false) {
    notice.textContent=text;
    notice.dataset.issue=String(issue);
  }
  function fact(label,text) {
    facts.append(element('dt',label),element('dd',text));
  }
  function update() {
    const route=selected?.ready?selected.format.route:null;
    const elf=route==='elf' || route==='linux64' || route==='win64';
    const win=route==='win32';
    const kind=selected?.format.route;
    const supports=kind==='linux64' || kind==='win64';
    add.hidden=!supports;
    add.textContent=kind==='win64'?'DLL を追加…':'共有ライブラリを追加…';
    deps.accept=kind==='win64'?'.dll':'';
    const busy=Boolean(worker)||reading||inputs.reading;
    const valid=inputs.update(route,busy);
    choose.disabled=add.disabled=busy;
    run.disabled=compare.disabled=busy||!valid;
    for (const b of collection.querySelectorAll('button')) b.disabled=busy;
    collection.hidden=!supports || !selected.libraries.length;
    stop.hidden=!worker;
    compare.hidden=!elf || (route==='elf' && selected.format.dynamic);
    compare.textContent=route==='linux64' || route==='win64' ? '再利用を比較' : '変換を比較';
    compare.title='同じ入力で2方式を各6回試し、終了状態と出力が一致した場合だけ比較します。';
    run.hidden=consoleView.hidden=!elf && !win;
    const count=selected?.unavailable?.length;
    caption.textContent=count?'未対応の関数 '+count+' 件（呼び出すと停止）と照合結果':'ファイルと照合結果';
    details.hidden=!facts.children.length;
    apply.hidden=!ticket || !output || Boolean(worker);
    replace.hidden=!ticket?.selected;
    stdin.hidden=!elf && !win && !(ticket && !selected && !worker);
    stdin.readOnly=busy;
    run.textContent=preferred ? names[preferred]+'で実行' : '実行';
  }
  function clear() {
    binary.clear();
    output=null;
    preferred=null;
    consoleView.textContent='';
    summary.replaceChildren();
    update();
  }
  function finish() {
    clearTimeout(timer);
    worker?.terminate();
    worker=null;
    update();
  }
  function abort(text) {
    finish();
    clear();
    say(text,true);
  }
  function show(result) {
    finish();
    const {status,instructions,compiled,elapsed,failures,report}=result;
    if (ticket && status===0 && result.textOutput && result.stdout &&
        !result.stderr && !result.unsupported?.length && !result.failures) output=result.stdout;
    consoleView.textContent=[result.stdout,result.stderr].filter(Boolean).join('\n');
    if (result.binary?.length) void binary.show(result.binary);
    consoleView.scrollTop=0;
    const path=names[result.mode??'win32'];
    const row=element('p',path+'  ·  '+instructions.toLocaleString('ja-JP')+' 命令  ·  '+
      (result.cacheHits!==undefined ? result.cacheHits.toLocaleString('ja-JP')+' 回再利用' :
        compiled===undefined ? result.apiCalls+' API 呼び出し' :
        compiled+' 区間を変換  ·  変換失敗 '+failures+' 件')+'  ·  '+ms(elapsed));
    summary.append(row);
    if (result.unsupported?.length)
      summary.append(element('p','未対応のシステムコール  '+result.unsupported.join(', ')));
    if (report) {
      preferred=report.choice;
      const table=element('table');
      const tr=table.insertRow();
      for (const label of ['中央値','順方向','逆方向']) tr.append(element('th',label));
      for (const mode of ['interpreter',report.cached?'cached':'jit']) {
        const r=table.insertRow();
        r.dataset.selected=String(mode===preferred);
        for (const text of [names[mode],...report[mode].map(ms)]) r.append(element('td',text));
      }
      summary.append(table);
      say('12 回の出力が一致。'+(preferred ? 'この入力では次も'+names[preferred]+'を使います。' :
        '両方の順序で明確な差が出るまで選択を保留します。'));
    } else say('終了コード '+status+'  ·  実行環境を閉じました。',status!==0);
    update();
  }
  function start(mode) {
    if (!selected || worker || reading || inputs.reading || (!selected.ready && mode!=='probe')) return;
    output=null;
    binary.clear();
    consoleView.textContent='';
    summary.replaceChildren();
    if (mode==='compare') preferred=null;
    try {
      const w=new Worker(new URL('./worker.mjs',import.meta.url),{type:'module'});
      worker=w;
      say('実行環境を準備中…');
      update();
      timer=setTimeout(()=>abort('時間上限に達したため、実行を停止しました。'),45000);
      w.onmessage=({data})=>{
        if (worker!==w) return;
        if (data.text) say(data.text);
        else if (data.error) abort(data.error);
        else if (mode==='probe' && data.result?.ready) {
          selected.ready=true;
          selected.unavailable=data.result.unavailable;
          for (const name of selected.unavailable) fact('未対応',name);
          finish();
          say(selected.summary);
        } else show(data.result);
      };
      w.onmessageerror=w.onerror=e=>{ if (w===worker) abort(e.message||'実行環境を起動できません。'); };
      const probe=mode==='probe';
      w.postMessage({image:selected.image,id:selected.id,libraries:selected.libraries,
        input:probe?'':stdin.value,mode,args:probe?[]:inputs.args(),files:probe?[]:inputs.files,ctype:probe?null:inputs.ctype});
    } catch (e) { abort(e.message); }
  }
  function probe(libraries) {
    selected.ready=false;
    selected.unavailable=[];
    selected.libraries=libraries;
    facts.replaceChildren();
    fact('サイズ',selected.image.length.toLocaleString('ja-JP')+' バイト');
    fact('SHA-256',selected.id);
    collection.replaceChildren();
    for (const [index,file] of libraries.entries()) {
      fact(file.name,file.id);
      const row=element('div',null,'row');
      const remove=button('外す','remove-'+index,()=>{
        if (!worker && !reading && selected?.libraries===libraries)
          probe(libraries.filter(f=>f!==file));
      });
      remove.setAttribute('aria-label',file.name+' を外す');
      row.append(element('strong',file.name),element('span',file.image.length.toLocaleString('ja-JP')+' B'),remove);
      collection.append(row);
    }
    clear();
    start('probe');
  }
  deps.onchange=async()=>{
    const files=Array.from(deps.files);
    deps.value='';
    if (!selected || reading || inputs.reading || worker || !files.length) return;
    const token=++sequence;
    reading=true;
    clear();
    say('ライブラリを確認中…');
    try {
      checkLibraries(selected.format.route,selected.image.length,[...selected.libraries,...files]);
      checkInputs(selected.format.route,selected.image.length+(inputs.ctype?.length??0),[...selected.libraries,...files],inputs.files);
      const libraries=selected.libraries.slice();
      for (const file of files) {
        const image=new Uint8Array(await file.arrayBuffer());
        if (image.length!==file.size) throw Error('読み込み中にファイルのサイズが変わりました。');
        const id=await digest(image);
        if (sequence!==token) return;
        libraries.push({name:file.name,id,image});
      }
      reading=false;
      probe(libraries);
    } catch (error) {
      if (sequence!==token) return;
      reading=false;
      update();
      say(error.message,true);
    }
  };
  stdin.oninput=()=>{
    if (!worker) { clear(); say('入力が変わりました。'); }
  };
  pick.onchange=async()=>{
    const file=pick.files[0];
    pick.value='';
    if (!file || worker || reading || inputs.reading) return;
    inputs.reset();
    const token=++sequence;
    selected=null;
    collection.replaceChildren();
    filename.textContent=file.name;
    if (!ticket) stdin.value='';
    format.textContent='';
    facts.replaceChildren();
    details.open=false;
    clear();
    say('形式を確認中…');
    try {
      if (file.size>limit) throw Error('32 MiB 以下のファイルを選択してください。');
      const image=new Uint8Array(await file.arrayBuffer());
      const [id,config]=await Promise.all([digest(image),bundleConfig('linux.json')]);
      const info=identify(image,{x64:config.x64?.profile==='x64-console-v1'});
      if (sequence!==token) return;
      format.textContent=info.format;
      fact('サイズ',file.size.toLocaleString('ja-JP')+' バイト');
      fact('SHA-256',id);
      if (info.route==='inspect') {
        details.open=true;
        const {signed,cas}=await inspectKex(image);
        if (sequence!==token) return;
        fact('イメージの SHA-256',signed);
        fact('署名範囲の SHA-256（CAS）',cas);
        say('開発署名と内容が一致。起動には Kagiroi 本体の検査と権限が必要です。');
      } else if (info.route) {
        if (info.route==='win32' && config.win32?.profile!=='pe32-console-v1')
          throw Error('この配布には Win32 互換ランナーがありません。');
        if (info.route==='elf' && !config.cpu) throw Error('Linux 端末を含む配布で開いてください。');
        const x64=info.route==='linux64' || info.route==='win64';
        const platform=info.route==='win32'?'Win32 コンソール':info.route==='win64'?'Win64 コンソール':
          info.dynamic?'Linux 共有ライブラリ':'Linux 静的リンク';
        selected={image,id,format:info,libraries:[],ready:!x64,summary:platform+'  ·  通信なし  ·  変更は実行中のみ'};
        if (x64) probe([]);
        else say(selected.summary);
      } else say(info.reason,true);
    } catch (e) { if (sequence===token) say(e.message,true); }
    update();
  };
  sheet.onclose=()=>{
    sequence++;
    selected=ticket=output=null;
    inputs.reset();
    reading=false;
    collection.replaceChildren();
    lead.textContent=intro;
    filename.textContent=stdin.value=format.textContent='';
    facts.replaceChildren();
    finish();
    clear();
  };
  addEventListener('hashchange',()=>{
    if (location.hash!==(ticket?'#notes':'#native') && sheet.open) sheet.close();
  });
  addEventListener('pagehide',()=>{ if (sheet.open) sheet.close(); });
  function open(source) {
    if (sheet.open) return;
    ticket=source;
    stdin.value=ticket?.input??'';
    lead.textContent=ticket ? (ticket.selected?'メモの選択範囲':'メモの全文')+
      'を標準入力に使います。出力を確認してからメモに反映できます。' : intro;
    say('ファイルを選ぶと形式と対象 CPU を確認します。');
    update();
    sheet.showModal();
    choose.focus();
  };
  trigger.onclick=()=>open(null);
  fromNote.onclick=()=>{
    try { open(notebook.capture()); }
    catch (error) { status.textContent=error.message; }
  };
  trigger.disabled=false;
}
