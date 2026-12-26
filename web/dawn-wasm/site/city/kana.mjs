import { kanaLearner } from './kana-learning.mjs';

// Optional, offline conversion for the vocabulary of Memory City. Native
// composition in the textarea always stays with the platform IME.
const dictionary=new Map([
  ['こうしん','更新 交信 行進 後進'],['かいぜん','改善'],['けんしょう','検証 懸賞 顕彰'],
  ['しんか','進化 真価 深化'],['へんかん','変換 返還'],['きおく','記憶'],['まち','街 町 待ち'],
  ['まつ','待つ 松'],['かく','書く 描く 各'],['みる','見る 観る 診る'],['けいそく','計測'],
  ['あみこむ','編み込む'],['あむ','編む'],['かぎろい','陽炎 かぎろい Kagiroi'],['でんのう','電脳'],
  ['ちゅうすう','中枢'],['かいろう','回廊'],['みち','道 未知 路'],['ひかり','光'],
  ['こはく','琥珀 コハク'],['しお','潮 塩 シオ'],['かんじ','漢字 感じ 幹事'],['かな','仮名 かな'],
  ['かくにん','確認'],['にほんご','日本語'],['にゅうりょく','入力'],['こうほ','候補'],
  ['せいのう','性能'],['きのう','機能 昨日'],['せだい','世代'],['しょだい','初代'],
  ['つうしん','通信'],['てんそう','転送'],['ふっきゅう','復旧'],['ふっき','復帰'],
  ['さいきどう','再起動'],['きどう','起動 軌道 機動'],['じかん','時間 次官'],['しょり','処理'],
  ['きろく','記録'],['きょうゆう','共有'],['かいはつ','開発'],['けってい','決定'],['しゅうせい','修正 習性'],
  ['かんきょう','環境'],['しょうにん','承認 証人 商人'],['さいよう','採用'],['けっか','結果'],
  ['かいし','開始 会誌'],['しゅうりょう','終了 修了'],['ほぞん','保存'],['みほぞん','未保存'],
  ['どくりつ','独立'],['そうさ','操作 捜査'],['どうさ','動作'],['じっけん','実験'],
  ['えがく','描く'],['びょうが','描画'],['がめん','画面'],['ぶんしょう','文章'],
  ['せかい','世界'],['きょうりょく','協力 強力'],['さぎょう','作業'],['じゅうにん','住人 十人'],
  ['はっけん','発見 発券'],['しけん','試験 私見'],['せいこう','成功 精巧'],['けいかく','計画'],
  ['きょう','今日 京'],['あした','明日'],['あたらしい','新しい'],['はやい','速い 早い'],
  ['にっき','日記'],['てがみ','手紙'],['とりけし','取消 取り消し'],['さいかい','再開 再会'],
  ['ちょうさ','調査'],['あんぜん','安全'],['せっけい','設計'],['しりょう','資料 試料'],
  ['せいり','整理 生理'],['へんしゅう','編集'],['きょうどう','共同 協働'],['きょういく','教育'],
  ['まど','窓'],['いどう','移動 異動'],['どうぐ','道具'],['へんこう','変更 偏向'],
  ['かだい','課題 過大'],['せつぞく','接続'],['そうしん','送信'],['じゅしん','受信 受診']
]);

// Bind numbered slots to this precise, public dictionary. Reordering it
// makes an old profile unavailable instead of moving counts to other words.
const groups=[...dictionary.values()].map(row=>row.split(' ')).filter(row=>row.length>1);
const tag=Array.from(JSON.stringify([...dictionary])).reduce((h,c)=>
  Math.imul(h^c.codePointAt(0),16777619)>>>0,2166136261);
const syllables=new Map();
for (const [lead,column] of Object.entries({
  '':'あいうえお',k:'かきくけこ',s:'さしすせそ',t:'たちつてと',n:'なにぬねの',h:'はひふへほ',
  m:'まみむめも',r:'らりるれろ',g:'がぎぐげご',z:'ざじずぜぞ',d:'だぢづでど',b:'ばびぶべぼ',p:'ぱぴぷぺぽ'
})) {
  for(let i=0;i<5;i++)syllables.set(lead+'aiueo'[i],column[i]);
  if(lead)for(let i=0;i<3;i++)syllables.set(lead+'y'+'auo'[i],column[1]+'ゃゅょ'[i]);
}
for(const [key,text] of Object.entries({shi:'し',chi:'ち',tsu:'つ',fu:'ふ',ji:'じ',
  ya:'や',yu:'ゆ',yo:'よ',wa:'わ',wo:'を',sha:'しゃ',shu:'しゅ',sho:'しょ',cha:'ちゃ',chu:'ちゅ',cho:'ちょ',
  ja:'じゃ',ju:'じゅ',jo:'じょ',nn:'ん',"n'":'ん','-':'ー'})) syllables.set(key,text);

export function candidates(raw) {
  const letters=raw.normalize('NFKC').trim().toLowerCase().replace(/[ァ-ヶ]/g,c=>String.fromCharCode(c.charCodeAt(0)-96));
  if(!letters || letters.length>48 || !/^[ぁ-ゖーa-z'-]+$/.test(letters)) return [];
  let kana='';
  for(let i=0;i<letters.length;) {
    const a=letters[i], b=letters[i+1];
    if(a==='n' && (!b || !/[aeiouyn']/.test(b) || b==='n' && /[aeiouy]/.test(letters[i+2]||''))) {
      kana+='ん';i++;continue;
    }
    if(a===b && /[bcdfghjkmpqrstvwxyz]/.test(a)){kana+='っ';i++;continue;}
    let n=Math.min(3,letters.length-i);
    while(n && !syllables.has(letters.slice(i,i+n))) n--;
    kana+=n?syllables.get(letters.slice(i,i+n)):a;
    i+=n||1;
  }
  const katakana=kana.replace(/[ぁ-ゖ]/g,c=>String.fromCharCode(c.charCodeAt(0)+96));
  return [...new Set([...(dictionary.get(kana)?.split(' ')??[]),kana,katakana,raw.trim()])];
}

export function choicesFor(raw,learner) {
  const normal=candidates(raw);
  const group=groups.findIndex(words=>words.every((w,i)=>normal[i]===w));
  if(group<0 || !learner) return {options:normal};
  const order=learner.order(group);
  return {options:[...order.map(i=>normal[i]),...normal.slice(order.length)],group,order};
}

export function learnKana(options) {
  return kanaLearner(groups.map(row=>row.length),tag,options);
}

// Keep the native edit buffer untouched until commit. DisplayOS receives
// every preview, in sequence. A renderer swap never owns this window.
export function kanaWindow({note,button,pane,reading,list,notice,editable,preview,learning,committed=()=>{}}) {
  let profile,anchor, options=[], selected=0, composing=false, last='';
  const active=()=>Boolean(anchor);
  const untouched=()=>editable() && note.value===anchor.value;

  function closeCandidates() {
    anchor=null;
    profile=null;
    options=[];
    last='';
    reading.value='';
    reading.removeAttribute('aria-activedescendant');
    reading.setAttribute('aria-expanded','false');
    list.replaceChildren();
    pane.hidden=true;
    // Chromium shares the undo stack across the page. Retire the reading's
    // editing session when the panel closes, keeping its listeners and ID.
    const parent=reading.parentNode, next=reading.nextSibling;
    reading.remove();
    parent.insertBefore(reading,next);
    button.setAttribute('aria-expanded','false');
    composing=false;
  }
  function cancel(focus=true) {
    if(!anchor)return;
    const saved=anchor;
    closeCandidates();
    if(focus) {
      note.focus({preventScroll:true});
      if(note.value===saved.value)note.setSelectionRange(saved.start,saved.end,saved.direction);
    }
    preview(null);
  }
  function choose(delta=0) {
    if(!anchor)return;
    if(!untouched()){cancel(false);return;}
    const total=options.length;
    if(total)selected=(selected+delta+total)%total;
    for(const [i,node] of Array.from(list.children).entries())
      node.setAttribute('aria-selected',String(i===selected));
    if(total)reading.setAttribute('aria-activedescendant','kana-'+selected);
    else reading.removeAttribute('aria-activedescendant');
    reading.setAttribute('aria-expanded',String(Boolean(total)));
    const text=options[selected];
    notice.textContent=text?'空白で次の候補、Enter で確定、Esc で中止':
      reading.value?'ひらがな・カタカナ・ローマ字で入力してください。':'例　こうしん、koushin、きおく';
    const next=text?anchor.value.slice(0,anchor.start)+text+anchor.value.slice(anchor.end):anchor.value;
    if(next.length>note.maxLength) {notice.textContent='メモの入力上限を超えます。';return;}
    preview(next);
  }
  function confirm() {
    if(!anchor || composing || !options.length)return;
    if(!untouched()){cancel(false);return;}
    const {value,start,end,direction}=anchor;
    const text=options[selected];
    const next=value.slice(0,start)+text+value.slice(end);
    if(next.length>note.maxLength)return;
    // A single native editing transaction retains browser undo and redo.
    const old=anchor;
    anchor=null;
    note.focus({preventScroll:true});
    note.setSelectionRange(start,end,direction);
    let accepted=false;
    try { accepted=document.execCommand('insertText',false,text); }
    catch { /* Retain the reading on platforms without an editing command. */ }
    if(!accepted && note.value===value) {
      anchor=old;
      preview(undefined);
      reading.focus({preventScroll:true});
      notice.textContent='このブラウザでは確定できません。中止して通常の変換を使ってください。';
      return;
    }
    // The actual native transaction must have inserted the intended
    // candidate. A preview, refusal, cancellation or free input never trains.
    const index=profile?.order?.[selected], group=profile?.group;
    closeCandidates();
    if(note.value!==next) preview(null);
    else if(accepted && index!==undefined) {
      learning?.remember(group,index);
      committed(index,selected);
    }
  }
  function refresh() {
    if(!anchor || composing || last===reading.value)return;
    last=reading.value;
    selected=0;
    profile=choicesFor(reading.value,learning);
    options=profile.options;
    list.replaceChildren(...options.map((text,i)=>{
      const node=document.createElement('button');
      node.type='button';
      node.id='kana-'+i;
      node.textContent=text;
      node.tabIndex=-1;
      node.setAttribute('role','option');
      node.onmousedown=e=>e.preventDefault();
      node.onclick=()=>{selected=i;confirm();};
      return node;
    }));
    choose();
  }
  function open() {
    if(active()) {cancel();return;}
    if(!editable())return;
    const start=note.selectionStart,end=note.selectionEnd;
    anchor={value:note.value,start,end,direction:note.selectionDirection};
    reading.value=end-start<=48 && candidates(note.value.slice(start,end)).length?note.value.slice(start,end):'';
    pane.hidden=false;
    button.setAttribute('aria-expanded','true');
    reading.focus();
    reading.select();
    preview(undefined);
    if(reading.value)refresh();
    else notice.textContent='例　こうしん、koushin、きおく';
  }
  button.addEventListener('click',open);
  pane.querySelector('[data-cancel]').onclick=()=>cancel();
  reading.addEventListener('compositionstart',()=>{composing=true;});
  reading.addEventListener('compositionend',()=>{composing=false;queueMicrotask(refresh);});
  reading.addEventListener('input',refresh);
  reading.addEventListener('keydown',e=>{
    if(e.isComposing||composing||e.ctrlKey||e.metaKey||e.altKey)return;
    if([' ','ArrowDown','ArrowUp'].includes(e.key)) {
      e.preventDefault();
      if(options.length)choose(e.key==='ArrowUp'||e.shiftKey?-1:1);
    } else if (e.key==='Enter') {e.preventDefault();confirm();}
    else if (e.key==='Escape') {e.preventDefault();e.stopPropagation();cancel();}
  });
  note.addEventListener('focus',()=>{if(anchor && !pane.hidden)cancel(false);});
  addEventListener('hashchange',()=>{
    if (!anchor) return;
    // Visiting the updater temporarily hides the notes window. Keep Dawn's
    // existing candidate nodes and native edit buffer until the user returns.
    if (!untouched()) { cancel(false); return; }
    if (location.hash==='#notes') reading.focus({preventScroll:true});
    else if (!/^#city(?:\/|$)/.test(location.hash)) cancel(false);
  });
  return {active,cancel};
}
