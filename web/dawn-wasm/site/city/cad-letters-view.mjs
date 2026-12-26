import { downloadLetter } from './shell.mjs';
import { cadKey,openCad } from './cad-program.mjs';
import { cadSummary } from './cad-window.mjs';
import { requestFor } from './cad-letters.mjs';
import { cadEnvelope,requireCard } from './letters-wire.mjs';

function node(tag,text='',cls='') {
  const item=document.createElement(tag);
  item.textContent=text;
  item.className=cls;
  return item;
}

export function originOf(card,build) {
  const [module,result,same,added,removed]=card.report;
  const box=node('div','','craft-live');
  const details=node('div');
  details.hidden=true;
  details.id='cad-letter-identity';
  details.append(node('small','街の公開鍵の SHA-256'),node('code',card.id),
    node('small','配布世代'),node('code',build),
    node('small','Wasm の SHA-256'),node('code',module),
    node('small','見本結果の SHA-256'),node('code',result),
    node('small','便りの SHA-256'),node('code',card.digest));
  const toggle=node('button','署名と照合値を見る');
  toggle.type='button';
  toggle.setAttribute('aria-expanded','false');
  toggle.setAttribute('aria-controls',details.id);
  toggle.onclick=()=>{
    details.hidden=!details.hidden;
    toggle.textContent=details.hidden?'署名と照合値を見る':'照合値を閉じる';
    toggle.setAttribute('aria-expanded',String(!details.hidden));
  };
  box.append(node('strong',card.name+' の署名を確認しました'),
    node('small',card.request),
    node('small','送り主の見本　追加 '+added+'　削除 '+removed+'　一致 '+same),
    node('small','同じ配布世代の街です。署名は本人確認や利用許可を含みません。'),
    toggle,details);
  return box;
}

export function mountCadLetters(slot,{build,signal,writable,openAtlas,receive}) {
  // An unsigned standalone workshop has no release identity to bind.
  if(!build) return {refresh(){}};
  const row=node('div','','kwp-actions');
  const send=node('button','比較の手順を渡す');
  const load=node('button','図面比較の便りを開く');
  const details=node('div');
  const status=node('small');
  status.setAttribute('aria-live','polite');
  send.type=load.type='button';
  row.append(load,send);
  slot.append(row,details,status);
  let raw,pending;
  function check(expected) {
    requireCard(writable() && !signal.aborted,'編集できるタブで操作してください。');
    requireCard(raw===expected && localStorage.getItem(cadKey)===expected,'図面比較の版が変わりました。');
  }
  function close() {
    pending?.abort();
    pending=null;
    details.replaceChildren();
    status.textContent='';
  }
  function refresh() {
    let next;
    try {next=localStorage.getItem(cadKey);} catch {next=null;}
    if(next!==raw || !writable()) close();
    raw=next;
    send.hidden=raw===null;
    send.disabled=load.disabled=!writable() || !!pending;
  }
  send.onclick=()=>{
    try {
      const expected=raw;
      check(expected);
      const {current,revision}=openCad(expected);
      close();
      const summary=node('div','','craft-live');
      const approve=node('button','署名してファイルに保存');
      const cancel=node('button','やめる');
      approve.type=cancel.type='button';
      cancel.onclick=()=>{close();refresh();};
      approve.onclick=async()=>{
        if(pending || !details.contains(approve)) return;
        const task=pending=new AbortController();
        try {
          check(expected);
          refresh();
          approve.disabled=true;
          status.textContent='見本の2枚を検算しています。';
          const atlas=await openAtlas();
          task.signal.throwIfAborted();
          const token=await atlas.signCad(expected,task.signal);
          const card=await cadEnvelope(token,build);
          task.signal.throwIfAborted();
          check(expected);
          requireCard(card.id===atlas.id && requestFor(card.source)===current.plan.request);
          downloadLetter(token,card.name+'-図面比較');
          details.replaceChildren();
          status.textContent=card.name+' の署名付きファイルを作りました。相手の街で「図面比較の便りを開く」を選びます。';
        } catch(error) {
          if(!task.signal.aborted) status.textContent=error.message;
        } finally {
          if(pending===task) {pending=null;approve.disabled=false;refresh();}
        }
      };
      const actions=node('div','','kwp-actions');
      actions.append(approve,cancel);
      summary.append(node('strong','配置中の第'+revision+'版　'+cadSummary(current.plan)),
        node('small','ファイルには比較条件、見本試験の件数と照合値、配布世代と街の公開鍵・署名が入ります。'),
        node('small','依頼文、図面やファイル名、実行コード、利用許可は含みません。署名鍵はこのブラウザに保存します。'),
        actions);
      details.replaceChildren(summary);
      approve.focus();
    } catch(error) {status.textContent=error.message;}
  };
  load.onclick=()=>{
    if(pending || signal.aborted || !writable()) return;
    close();
    const field=node('input');
    field.type='file';
    field.accept='.kagiroi';
    field.onchange=()=>{
      const file=field.files[0];
      field.value='';
      if(file && !signal.aborted) receive(file);
    };
    field.click();
  };
  signal.addEventListener('abort',close,{once:true});
  return {refresh};
}
