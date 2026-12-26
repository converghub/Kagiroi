import {preview} from './pictures.mjs';
import {digest} from '../cpp/sdk.mjs';
import {checkInputs} from './format.mjs';
import {encodeArguments} from './x64/run.mjs';

// All input snapshots live in this dialog only.
// A new program or a close invalidates any unfinished file selection.
export function programInputs({element,button,current,changed,feedback}) {
  const root=element('section');
  root.id='foreign-options';
  root.setAttribute('aria-label','引数と入力ファイル');
  const toolbar=element('div',null,'toolbar');
  const entries=element('div'),list=element('div');
  entries.id='foreign-arguments';
  list.id='foreign-files';
  const pick=element('input');
  pick.type='file';
  pick.multiple=pick.hidden=true;
  pick.id='foreign-file-input';
  const add=button('引数を追加','add-arg',()=>append(''));
  const attach=button('入力ファイルを選ぶ…','attach',()=>pick.click());
  const note=element('span');
  const locale=element('input');
  locale.type='file';
  locale.hidden=true;
  locale.id='foreign-ctype';
  const chooseLocale=button('UTF-8 を追加…','locale',()=>{
    if (locked) return;
    if (!ctype) return locale.click();
    ctype=null;
    changed('文字の分類を標準の C に戻しました。');
  });
  chooseLocale.title='Debian 12 の glibc 2.36 に含まれる C.utf8 の LC_CTYPE を選びます。';
  toolbar.append(add,attach,chooseLocale,note,pick,locale);
  const hint=element('p');
  root.append(toolbar,entries,list,hint);
  let files=[],ctype=null,epoch=0,reading=false,locked=true;
  const args=()=>Array.from(entries.querySelectorAll('textarea'),n=>n.value);
  function append(value) {
    if (locked || entries.childElementCount>=31) return;
    const row=element('div',null,'row');
    const label=element('label');
    const input=element('textarea');
    input.rows=1;
    input.maxLength=4095;
    input.spellcheck=false;
    input.placeholder='空のままでも 1 個の引数です';
    input.value=value;
    input.oninput=()=>changed('引数が変わりました。');
    const remove=button('外す','',()=>{
      if (locked) return;
      const next=row.nextElementSibling??row.previousElementSibling;
      row.remove();
      changed('引数を外しました。');
      (next?.querySelector('textarea')??add).focus();
    });
    row.append(label,input,remove);
    entries.append(row);
    changed('スペースを含む文字列もそのまま渡します。');
    input.focus();
  }
  function render() {
    list.replaceChildren();
    for (const [i,file] of files.entries()) {
      const row=element('div',null,'row');
      const name=element('strong',file.name);
      name.dir='auto';
      name.title=file.name+'  ·  '+file.id;
      const pass=button('引数に追加','pass-'+i,()=>append(
        current().format.route==='win64'?file.name:'/input/'+file.name));
      const remove=button('外す','detach-'+i,()=>{
        if (locked) return;
        files=files.filter(f=>f!==file);
        render();
        changed('入力ファイルを外しました。引数は変更していません。');
        attach.focus();
      });
      pass.setAttribute('aria-label',file.name+' を引数に追加');
      remove.setAttribute('aria-label',file.name+' の読み取りを取り消す');
      const canvas=element('canvas');
      canvas.hidden=true;
      void preview(canvas,file.data,file.name);
      row.append(canvas,name,element('span',file.data.length.toLocaleString('ja-JP')+' B'),pass,remove);
      list.append(row);
    }
  }
  locale.onchange=async()=>{
    const file=locale.files[0];
    locale.value='';
    const app=current();
    if (!file || locked || !app || app.format.route!=='linux64') return;
    const job=++epoch;
    reading=true;
    changed('文字分類データを確認中…');
    try {
      if (file.size!==353616) throw Error('Debian 12 の C.utf8 に含まれる LC_CTYPE を選んでください。');
      const bytes=new Uint8Array(await file.arrayBuffer());
      const id=await digest(bytes);
      if (job!==epoch || current()!==app) return;
      if (id!=='e4b5576b19e40be5923b0eb864750d35944404bb0a92aa68d1a9b96110c52120')
        throw Error('LC_CTYPE の内容が対応版と一致しません。');
      checkInputs(app.format.route,app.image.length+bytes.length,app.libraries,files);
      ctype=bytes;
      reading=false;
      changed('次の実行から文字分類に C.utf8 を使います。');
    } catch(e) {
      if (epoch!==job) return;
      reading=false;
      changed('');
      feedback(e.message,true);
    }
  };
  pick.onchange=async()=>{
    const inputs=Array.from(pick.files);
    pick.value='';
    const app=current();
    if (!inputs.length || locked || !app || !['linux64','win64'].includes(app.format.route)) return;
    const job=++epoch;
    reading=true;
    changed('入力ファイルを読み込み中…');
    try {
      checkInputs(app.format.route,app.image.length+(ctype?.length??0),app.libraries,[...files,...inputs]);
      const staged=files.slice();
      for (const file of inputs) {
        const data=new Uint8Array(await file.arrayBuffer());
        if (data.length!==file.size) throw Error('読み込み中にファイルのサイズが変わりました。');
        const id=await digest(data);
        if (epoch!==job || current()!==app) return;
        staged.push({name:file.name,id,data});
      }
      files=staged;
      render();
      reading=false;
      changed('選んだコピーだけを読み取れます。「引数に追加」で名前を渡せます。');
    } catch(e) {
      if (epoch!==job) return;
      reading=false;
      changed('');
      feedback(e.message,true);
    }
  };
  function update(route,busy) {
    root.hidden=route!=='linux64' && route!=='win64';
    locked=busy || reading || root.hidden;
    chooseLocale.hidden=route!=='linux64' || !current()?.libraries.some(f=>f.name==='libc.so.6');
    chooseLocale.textContent=ctype?'C.utf8 を外す':'UTF-8 を追加…';
    chooseLocale.disabled=locked;
    attach.hidden=root.hidden;
    attach.disabled=locked || files.length===16;
    const values=args();
    add.disabled=locked || values.length>=31;
    for (const [i,row] of Array.from(entries.children).entries()) {
      const [label,input,remove]=row.children;
      label.textContent='引数 '+(i+1);
      input.id=label.htmlFor='foreign-arg-'+i;
      input.readOnly=locked;
      remove.id='foreign-unset-'+i;
      remove.setAttribute('aria-label',label.textContent+' を外す');
      remove.disabled=locked;
    }
    for (const b of list.querySelectorAll('button'))
      b.disabled=locked || (b.id.startsWith('foreign-pass-') && values.length>=31);
    note.textContent=values.length?values.length+' / 31':'';
    hint.hidden=!files.length;
    hint.textContent='読み取り専用　'+files.length+' / 16 個　·　合計 4 MiB まで';
    try { encodeArguments(values); return true; }
    catch(e) { note.textContent=e.message; return false; }
  }
  function reset() {
    epoch++;
    reading=false;
    files=[];
    ctype=null;
    pick.value=locale.value='';
    list.replaceChildren();
    entries.replaceChildren();
  }
  return {root,update,reset,get ctype(){return ctype;},get reading(){return reading;},get files(){return files;},args};
}
