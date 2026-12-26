import { action, detail, el, label, node, para, row, title } from './shell.mjs';
import { assignmentText, people } from './residents-journal.mjs';
import { adviceSource } from '../assets.mjs';

function field(id, name, value, readOnly) {
  const box=node('textarea');
  box.id='city-'+id;
  box.value=value;
  box.readOnly=readOnly;
  box.spellcheck=false;
  box.autocapitalize='off';
  box.autocomplete='off';
  box.setAttribute('aria-label',name);
  if(!readOnly) {
    box.maxLength=100;
    box.placeholder='KGA1-…';
  }
  return box;
}

function localSetup(helper) {
  const command=node('code','python3 -I -S kagiroi-advice.py --model "/path/to/model.gguf"');
  const setup=[];
  if(helper) {
    const source=node('pre',helper.source);
    source.tabIndex=0;
    const hash=node('code','SHA-256  '+helper.hex);
    setup.push(detail('相談用ファイルの中身',hash,source), action('save-helper','相談用の Python ファイルを保存'));
  } else setup.push(action('load-helper','初回のみ ・ 相談用ツールを確認'));
  return [
    node('h3','1　端末で相談を始める'),
    para('Python 3.10以降、llama-completion と、手元にある信頼できるQwen互換のGGUFを使います。'),
    ...setup,
    para('保存先で次のコマンドを実行します。引用符の中をモデルの絶対パスに置き換えてください。'),command,
    node('h3','2　相談票を端末に貼る')
  ];
}

function responseFile(answer,canWrite) {
  const picker=node('input'), load=node('button','回答をテキストから読む','city-button');
  picker.type='file';
  picker.accept='.txt,text/plain';
  picker.hidden=true;
  load.type='button';
  load.disabled=!canWrite;
  load.onclick=()=>picker.click();
  const status=node('p');
  status.setAttribute('role','status');
  picker.onchange=async()=>{
    const [file]=picker.files;
    if (!file) return;
    picker.value='';
    status.textContent='';
    load.disabled=true;
    answer.value='';
    answer.dispatchEvent(new Event('input',{bubbles:true}));
    try {
      if (!file.size || file.size>100) throw Error();
      const text=new TextDecoder('utf-8',{fatal:true}).decode(await file.arrayBuffer());
      if (!answer.isConnected || answer.value) return;
      answer.value=text;
      answer.dispatchEvent(new Event('input',{bubbles:true}));
      status.textContent='回答を確認して「案を読み取る」を押してください。';
    } catch {
      status.textContent='100バイト以内のUTF-8の回答を選んでください。';
    } finally { load.disabled=!canWrite; }
  };
  return [picker, load, status];
}

export function showTicket({ticket,helper,answer},canWrite) {
  const when=new Date(ticket.expires*1000).toLocaleTimeString('ja-JP',{hour:'2-digit',minute:'2-digit'});
  const recipient=people[ticket.recipient];
  const text=recipient ? assignmentText(ticket) : ticket.paper;
  const paper=field('paper','AIに渡す相談票',text,true);
  const reply=field('answer','相談票への回答',answer,false);
  const copy=node('button','相談票をコピー','city-button');
  copy.type='button';
  copy.onclick=async()=>{
    paper.focus({preventScroll:true}); paper.select();
    try { await navigator.clipboard.writeText(text); copy.textContent='コピーしました'; }
    catch { copy.textContent='選択した相談票をコピーしてください'; }
  };
  const save=node('button','相談票を保存','city-button');
  save.type='button';
  save.onclick=()=>download(text,'kagiroi-'+ticket.recipient+'.txt');
  el('challenge').replaceChildren(label((recipient?'手渡し':'LOCAL AI')+' / '+when+' まで・1回限り'),
    title(recipient?recipient.name+'に相談する':'自分のAIに聞く'),
    para('この街から自動送信はしません。測定の集計値、過去の案の番号、照合番号と期限を渡します。メモの内容は含みません。'),
    ...(recipient ? [
      node('h3','1　'+recipient.name+'に相談票を渡す'),
      para('宛名と役割を含む相談票です。内容を確認し、相手に全文を渡してください。アカウントには接続していません。')
    ] : localSetup(helper)),
    paper,recipient?row(copy,save):copy,
    node('h3',recipient?'2　届いた回答をここに貼る':'3　端末の回答をここに貼る'),reply,
    ...(recipient ? responseFile(reply,canWrite) : []),
    para('この回答からは、3種類の診断と3つの描画案の番号だけを読み取ります。本人確認や採用は行いません。'),
    row(action('accept-ticket','案を読み取る',true,!canWrite),action('drop-ticket','相談票を閉じる')));
}

export async function issueTicket(residents, model) {
  const ticket=await residents.ticket(model.survey);
  Object.assign(model,{ticket,helper:null,answer:''});
}

export async function loadHelper(model) {
  try {model.helper=await adviceSource();}
  catch {throw Error('この配布向けのツールを確認できません。手元に検証済みのツールがある場合はそのまま相談票を使えます。');}
}

function download(text,name) {
  const link=node('a');
  const url=URL.createObjectURL(new Blob([text],{type:'text/plain;charset=utf-8'}));
  link.href=url;
  link.download=name;
  link.click();
  setTimeout(()=>URL.revokeObjectURL(url),15000);
}

export function saveHelper({helper}) {
  download(helper.source,'kagiroi-advice.py');
}

export function closeTicket(model) {
  model.ticket?.close();
  Object.assign(model,{ticket:null,helper:null,answer:''});
}
