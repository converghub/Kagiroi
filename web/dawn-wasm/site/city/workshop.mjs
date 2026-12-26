import { compileTool, draftFormula, parseTool, portableRequest, suggestions } from './craft-program.mjs';
import { cadExample, isCadRequest, parseCad } from './cad-program.mjs';
import { cadRights, cadSummary, mountCad } from './cad-window.mjs';
import { readCadLetter, reproduceCad } from './cad-letters.mjs';
import { mountCadLetters, originOf } from './cad-letters-view.mjs';
import { loadHelper, saveHelper } from './consultation.mjs';
import { reviewTool } from './craft-review.mjs';
import { key, layoutProposal, nextTool, openTools, suggestTool } from './craft-store.mjs';
import { verifyRecipe } from './letters-wire.mjs';
import { stages, watchWait } from './timing.mjs';

const make=(tag,text='',css='')=>{
  const n=document.createElement(tag);
  n.className=css;
  n.textContent=text;
  return n;
};
const action=(label,onClick)=>{
  const b=make('button',label);
  b.type='button';
  b.onclick=onClick;
  return b;
};
const group=(...nodes)=>{
  const row=make('div','','kwp-actions');
  row.append(...nodes);
  return row;
};
const rights=plan=>plan.fields.length?'読み取りのみ · '+plan.names.join('・')+' の合計時間（ミリ秒）':
  '手入力のみ · '+plan.names.join('、')+'。OS データは読みません。';
const format=new Intl.NumberFormat('ja-JP',{maximumSignificantDigits:10});

function toolView(program,documentId,order) {
  const {plan}=program;
  const host=make('section','','craft-live');
  host.id=documentId;
  const result=make('output','');
  result.setAttribute('aria-label',plan.title+'の計算結果');
  const detail=make('small');
  const fields=make('div','','craft-values');
  const show=values=>{
    result.classList.remove('craft-alert');
    try {
      const {n,alert}=program.run(values);
      result.textContent=format.format(n)+(alert?'　上限を超えました':'');
      result.classList.toggle('craft-alert',alert);
    } catch(error) { result.textContent=error.message; }
  };
  if (!plan.fields.length) {
    const inputs=[];
    for (const index of order??plan.names.keys()) {
      const name=plan.names[index];
      const label=make('label',name);
      const field=make('input');
      field.setAttribute('aria-label',name);
      field.type='number';
      field.step='any';
      field.inputMode='decimal';
      field.autocomplete='off';
      field.addEventListener('input',()=>show(inputs.map(x=>x.valueAsNumber)));
      label.append(field);
      fields.append(label);
      inputs[index]=field;
    }
    result.textContent='数値を入力してください。';
    detail.textContent='入力した数値は保存しません。';
  } else detail.textContent='更新の計測を待っています。';
  host.append(make('b',plan.title),fields,result,detail);
  return {host,read({rows,sequence}) {
    const values=plan.fields.map(id=>rows.find(r=>r.stage===id)?.total);
    const waiting=plan.names.filter((_,i)=>values[i]===undefined);
    fields.replaceChildren(...rows.map(r=>make('span',stages[r.stage]+' '+format.format(r.total)+' ms')));
    detail.textContent='更新 #'+sequence+(plan.limit!==null?' ・ 上限 '+plan.limit:'');
    if (!waiting.length) show(values);
    else {
      result.classList.remove('craft-alert');
      result.textContent=waiting.join('、')+' の計測待ち';
    }
  }};
}

export function mountWorkshop(container,dock,{build,writable,openAtlas,signal,onCad}) {
  const details=make('details','','craft');
  const summary=make('summary','小さなアプリを作る');
  const body=make('div','','kwp-form');
  const label=make('label','アプリへの依頼');
  const input=make('textarea');
  input.maxLength=144;
  input.autocomplete='off';
  input.spellcheck=false;
  input.value=suggestions[0];
  input.rows=2;
  label.append(input);
  const preview=make('div','','craft-preview');
  const message=make('p');
  message.setAttribute('role','status');
  const trace=make('small');
  const installed=make('div');
  const drawings=make('div');
  const mail=make('div');
  const origin=make('div');
  let incoming=null;
  function clearOrigin() {
    incoming=null;
    origin.replaceChildren();
    if(message.nextSibling===preview) preview.after(message);
  }
  const share=make('div');
  const example=make('select');
  example.setAttribute('aria-label','アプリの例');
  ['面積の計算','税込額の計算','待ち時間の警告','取得時間の割合','CAD 図面の比較'].forEach((name,i)=>{
    const option=make('option',name);
    option.value=String(i);
    example.append(option);
  });
  let raw, state, staged, author='owner', parent=null, revision=0, stop, suggestStop;
  const check=()=>{if(signal.aborted || !writable()) throw Error('編集できるタブで操作してください。');};
  const capture=fn=>async(...args)=>{
    try { await fn(...args); }
    catch(error) { if(!signal.aborted) message.textContent=error.message; }
  };
  function inspect() {
    cad.cancel();
    staged=null;
    approve.disabled=true;
    preview.replaceChildren();
    message.textContent='';
    const drawing=isCadRequest(input.value);
    askModel.hidden=drawing;
    if(drawing) {
      assisted.hidden=true;
      askModel.setAttribute('aria-expanded','false');
    }
    try {
      if(drawing) {
        preview.append(make('p',cadSummary(parseCad(input.value))),make('small',cadRights));
        return;
      }
      const layout=layoutProposal(raw,input.value);
      if (layout) {
        preview.append(make('p','入力する順番　'+layout.labels.join(' → ')),
          make('small','式と読み取り範囲はそのままです。'));
        return;
      }
      const parsed=parseTool(input.value);
      preview.append(make('p',parsed.request),make('small',rights(parsed)));
    } catch(error) {message.textContent=error.message;}
  }
  function change() {
    ++revision;
    clearOrigin();
    suggestStop?.();
    author='owner';
    trace.textContent=parent?'受け取った式を、この街で変更しています。':'';
    inspect();
  }
  input.addEventListener('input',change);
  example.onchange=()=>{input.value=[...suggestions,cadExample][Number(example.value)];parent=null;change();};
  async function generateDrawing() {
    const id=++revision,text=input.value,letter=incoming;
    suggestStop?.();
    inspect();
    message.textContent='見本の2枚を別のワーカーで比較しています。';
    try {
      const drawing=await cad.prepare(text);
      if(letter) await reproduceCad(letter,drawing);
      if(signal.aborted || id!==revision || text!==input.value) return;
      check();
      preview.replaceChildren(...cad.preview(drawing));
      staged={drawing,raw,text,letter};
      message.textContent=letter ? letter.name+' の便りと、この街で作った Wasm・16通りの判定・見本の結果が一致しました。配置には許可が必要です。' :
        'Wasm の全命令、16通りの判定、見本図面の差分を照合しました。まだ登録していません。';
      approve.disabled=false;
      if(letter) message.scrollIntoView({block:'center'});
    } catch(error) {
      if(!signal.aborted && id===revision && error.name!=='AbortError') {
        message.textContent=error.message;
        if(letter) message.scrollIntoView({block:'center'});
      }
    }
  }
  function generate() {
    check();
    if(isCadRequest(input.value)) return generateDrawing();
    const layout=layoutProposal(raw,input.value);
    const compiled=layout?.compiled??compileTool(input.value);
    reviewTool(compiled);
    const plan=compiled.plan;
    staged={compiled,raw,text:input.value,author,parent,layout};
    preview.replaceChildren(make('p',plan.request),make('small',rights(plan)));
    if (!plan.fields.length) {
      preview.append(make('small','試運転 ・ 許可前に値を入れて、意図した計算か確かめてください。'),
        toolView(compiled,'city-trial-app',layout?.order).host);
    }
    message.textContent=(layout?'入力欄を並べ替え、':'Wasm を生成し、')+compiled.checks+
      '組の値で検算しました。式と命令も照合しました。まだ登録していません。';
    approve.disabled=false;
  }
  const buildButton=action('生成して検算',capture(generate));
  const assisted=make('div','','craft-assist');
  assisted.id='city-assisted';
  assisted.hidden=true;
  const kit={};
  const setup=make('div');
  const toolInfo=action('相談ツールを照合して中身を見る',capture(async()=>{
    await loadHelper(kit);
    if (signal.aborted) return;
    const source=make('pre',kit.helper.source);
    source.tabIndex=0;
    setup.replaceChildren(make('code','SHA-256  '+kit.helper.hex),source,
      group(action('相談ツールを保存',()=>saveHelper(kit))));
  }));
  setup.append(group(toolInfo));
  const askModel=action('手元のAIに式を頼む',()=>{
    assisted.hidden=!assisted.hidden;
    askModel.setAttribute('aria-expanded',String(!assisted.hidden));
  });
  askModel.setAttribute('aria-controls',assisted.id);
  askModel.setAttribute('aria-expanded','false');
  const draft=make('textarea');
  draft.maxLength=146;
  draft.rows=2;
  draft.autocomplete='off';
  draft.spellcheck=false;
  draft.setAttribute('aria-label','手元のAIが作った式');
  draft.placeholder='例　体積=縦*横*高さ';
  draft.addEventListener('input',()=>{
    ++revision;
    clearOrigin();
    cad.cancel();
    suggestStop?.();
    staged=null;
    approve.disabled=true;
    preview.replaceChildren();
    message.textContent='';
  });
  const accept=action('式を読み取って検算',capture(()=>{
    check();
    const value=draftFormula(draft.value);
    ++revision;
    clearOrigin();
    suggestStop?.();
    parent=null;
    author='assisted';
    input.value=value;
    inspect();
    trace.textContent='端末から貼り付けた式です。生成元は未確認です。式を直すと自分の版になります。';
    draft.value='';
    assisted.hidden=true;
    askModel.setAttribute('aria-expanded','false');
    generate();
    preview.querySelector('#city-trial-app').scrollIntoView({block:'center'});
  }));
  assisted.append(make('small','依頼は端末の中だけで処理します。Python 3.10以降、llama-completion と信頼できる Qwen 互換の GGUF が必要です。'),
    setup,make('small','保存先でモデルの絶対パスを指定します。'),
    make('code','python3 -I -S kagiroi-advice.py --tool --model "/path/to/model.gguf"'),
    make('small','端末で「箱の縦、横、高さから体積を知りたい」のように入力し、返ってきた式だけを貼り付けます。'),
    draft,group(accept));
  const suggest=action('この更新から警告を提案',capture(()=>{
    check();
    const id=++revision;
    suggestStop?.();
    suggestStop=watchWait(Object.keys(stages),capture(({rows})=>{
      suggestStop();
      if (id!==revision || signal.aborted) return;
      check();
      input.value=suggestTool(rows);
      clearOrigin();
      author='resident';
      parent=null;
      trace.textContent='端末内で待ち時間の長い工程を選び、今回の合計に25%の余裕を持たせた上限です。';
      inspect();
    }));
  }));
  function replace(next,expected) {
    check();
    if(localStorage.getItem(key)!==expected) throw Error('別の画面で道具が変わりました。開き直してください。');
    if(next===null) localStorage.removeItem(key);
    else localStorage.setItem(key,next);
    refresh();
  }
  const approve=action('許可して配置',capture(()=>{
    if (!staged || staged.text!==input.value || raw!==staged.raw) throw Error('先に検算してください。');
    if(staged.drawing) {
      if(staged.letter!==incoming) throw Error('便りが変わりました。もう一度検算してください。');
      cad.save(staged.drawing);
      message.textContent='図面比較を Dawn に配置しました。街を出ても使えます。';
      return;
    }
    const {compiled,author,parent}=staged;
    replace(staged.layout?.next??nextTool(raw,compiled,author,parent),raw);
    message.textContent='Dawn に配置しました。街を出ても使えます。';
  }));
  approve.className='kwp-save';
  approve.disabled=true;
  const restore=action('前のアプリに戻す',capture(()=>{
    replace(nextTool(raw,null),raw);
    message.textContent='前の版の式と読み取り範囲へ戻しました。';
  }));
  const remove=action('アプリと許可を消す',capture(()=>{
    replace(null,raw);
    input.value=suggestions[0];
    parent=null;
    change();
    message.textContent='保存した式と前版を消し、計測の購読も解除しました。';
  }));
  const send=action('道具のリンクを作る',capture(async()=>{
    check();
    const source=raw, target=state.current;
    const text=portableRequest(target.record.request);
    const ledger=await openAtlas();
    if(raw!==source || localStorage.getItem(key)!==source) throw Error('共有する版が変わりました。');
    const author=['resident','assisted'].includes(target.record.author)?target.record.author:'owner';
    const token=await ledger.signRecipe(text,author,target.record.parent);
    const verified=await verifyRecipe(token,build);
    if (signal.aborted || raw!==source || verified.id!==ledger.id || verified.request!==text) return;
    check();
    const url=new URL('../index.html',import.meta.url);
    url.hash='city/tool/'+token;
    const box=make('textarea');
    box.setAttribute('aria-label','道具の共有リンク');
    box.readOnly=true;
    box.value=url.href;
    box.onclick=()=>box.select();
    share.replaceChildren(make('small',ledger.name+' の署名付き。式の定数・上限と仮名の公開鍵が含まれます。入力内容やメモは含みません。'),make('p',text),box);
  }));
  body.append(make('p','計算アプリ、待ち時間の警告、CAD 図面の比較を作れます。例を選び、依頼を変えて試してください。'),
    example,label,group(askModel),assisted,origin,group(buildButton,approve),preview,message,drawings,mail,group(suggest),
    make('small','提案を押すと、この更新の工程別の合計時間だけを一度読みます。提案は端末内で作ります。'),
    trace,installed,group(restore,remove,send),
    make('small','共有リンクを作るときに、この街の署名鍵をブラウザに保存します。リンクには式の定数と上限が残ります。'),share);
  details.append(summary,body);
  container.replaceChildren(details);

  const cad=mountCad(drawings,dock,{signal,writable,onCad,
    invalidate(){
      letters.refresh();
      if(staged?.drawing || incoming) {++revision;clearOrigin();inspect();}
    },
    propose(text,fromUse){
      parent=null;
      input.value=text;
      example.value=String(suggestions.length);
      change();
      trace.textContent=fromUse?'このタブで選んだ表示方法を提案しています。図面は参照していません。':
        '配置中の比較条件です。変更後に、もう一度検算して許可してください。';
      input.focus();
    },
  });
  async function receiveCad(file) {
    check();
    const id=++revision;
    suggestStop?.();
    // A rejected file must not erase a local request in progress.
    if(incoming) input.value='';
    clearOrigin();
    inspect();
    message.textContent='便りの署名と配布世代を照合しています。';
    try {
      const letter=await readCadLetter(file,build);
      if(id!==revision || signal.aborted) return;
      check();
      parent=null;
      author='owner';
      trace.textContent='';
      incoming=letter;
      example.value=String(suggestions.length);
      input.value=letter.request;
      inspect();
      preview.before(message);
      origin.append(originOf(letter,build));
      message.textContent='「生成して検算」で、この街でも同じ結果になるか確かめてください。';
      origin.scrollIntoView({block:'start'});
      buildButton.focus({preventScroll:true});
    } catch {
      if(id!==revision || signal.aborted) return;
      clearOrigin();
      message.textContent='図面比較の便り、署名、配布世代を確認できないため、受け取りませんでした。';
      message.scrollIntoView({block:'center'});
    }
  }
  const letters=mountCadLetters(mail,{build,signal,writable,openAtlas,receive:capture(receiveCad)});
  function refresh() {
    cad.refresh();
    letters.refresh();
    let next;
    try { next=localStorage.getItem(key); }
    catch { message.textContent='このタブではアプリを保存できません。';return; }
    if(raw!==next) {
      ++revision;
      clearOrigin();
      stop?.(); stop=null;
      suggestStop?.();
      raw=next;
      state=null;
      dock.replaceChildren();dock.hidden=true;
      installed.replaceChildren();
      share.replaceChildren();
      draft.value='';
      assisted.hidden=true;
      askModel.setAttribute('aria-expanded','false');
      trace.textContent='';
      parent=null;author='owner';
      staged=null;
      try {
        state=openTools(next);
        if(state.current) {
          const {compiled,record}=state.current;
          const {plan}=compiled;
          input.value=plan.request;
          parent=record.parent;
          const here=toolView(compiled,'city-user-app',record.order);
          const desktop=toolView(compiled,'personal-app',record.order);
          const drawer=make('details','','kwp-drawer');
          drawer.append(make('summary','道具 ・ '+plan.title),desktop.host);
          dock.append(drawer);
          dock.hidden=false;
          const who={visitor:'別の街で署名された式',resident:'端末内で提案した式',assisted:'端末から転記した式・生成元未確認',owner:'自分の式'}[record.author];
          installed.append(make('small','第'+state.revision+'版 ・ '+who),here.host);
          if(!plan.fields.length && plan.names.length>1) {
            const last=plan.names[record.order?.at(-1)??(plan.names.length-1)];
            installed.append(make('small','入力順の変更は「次から'+last+'を先頭にして」と依頼できます。'));
          }
          if(record.parent) installed.append(make('small','参照した便り '+record.parent.slice(0,16)));
          if(plan.fields.length) stop=watchWait(plan.fields,report=>{here.read(report);desktop.read(report);});
          if(state.previous) installed.append(make('small','前版に戻すと「'+state.previous.compiled.plan.title+'」になります。'+rights(state.previous.compiled.plan)));
        }
        inspect();
      } catch { message.textContent='保存された道具の検査に失敗しました。起動を停止しています。'; }
    }
    const disabled=!writable();
    if(disabled && incoming) {
      ++revision;
      cad.cancel();
      staged=null;
      preview.replaceChildren();
      message.textContent='編集権限が戻ったら、もう一度生成して検算してください。';
    }
    approve.disabled=disabled || !staged;
    buildButton.disabled=suggest.disabled=accept.disabled=disabled;
    restore.disabled=disabled || !state?.previous;
    send.disabled=disabled || !state?.current;
    remove.disabled=disabled || raw===null;
  }
  async function receive(token) {
    const id=++revision;
    clearOrigin();
    cad.cancel();
    preview.replaceChildren();
    details.open=true;
    details.scrollIntoView({block:'start'});
    suggestStop?.();
    trace.textContent='署名を確認中です。';
    staged=null;approve.disabled=true;
    try {
      const card=await verifyRecipe(token,build);
      if(id!==revision || signal.aborted) return;
      author='visitor';
      parent=card.digest;
      input.value=card.request;
      inspect();
      trace.textContent=card.name+' から届いた式です。'+(card.author==='resident'?'提案元は端末内の探索。':card.author==='assisted'?'送り主が端末から転記した式です。生成元は未確認です。':'')+
        (card.parent?'元の便り '+card.parent.slice(0,16)+'。':'')+'この街で生成・検算し、許可するまで動きません。';
      message.textContent='署名を確認しました。本人確認や利用許可は含みません。';
    } catch {
      if(id!==revision || signal.aborted) return;
      trace.textContent='';message.textContent='署名か配布世代が一致しないため、受け取りませんでした。';
    }
  }
  addEventListener('storage',event=>{if(event.key===key || event.key===null) refresh();},{signal});
  signal.addEventListener('abort',()=>{stop?.();suggestStop?.();container.replaceChildren();dock.replaceChildren();dock.hidden=true;},{once:true});
  refresh();
  return {refresh,receive};
}
