// Only the fixed lexicon's group and candidate numbers have slots. There
// is no key made from typed or pasted text, and no new word can be stored.
// The counters can still reveal preferences. Persistence is opt-in.
export const learningKey='kagiroi.dawn.kana-choices.v1';
const invalid='この端末の学習記録を読めません。候補は辞書の順です。';
function validated(text,shape,tag) {
  if(text===null) return null;
  if(typeof text!=='string' || text.length>8192) throw Error(invalid);
  const [version,counts]=JSON.parse(text);
  if(version!==tag || JSON.stringify([version,counts])!==text || !Array.isArray(counts) ||
     counts.length!==shape.length || counts.some((row,i)=>!Array.isArray(row) ||
       row.length!==shape[i] || row.some(n=>!Number.isInteger(n) || n<0 || n>32)))
    throw Error(invalid);
  return counts;
}
export function kanaLearner(shape,tag,{writable,store,change=()=>{}}) {
  let raw,counts=null,reason='';
  const pack=next=>next===null?null:JSON.stringify([tag,next]);
  const issue=message=>{
    counts=null;
    reason=message;
    change();
  };
  const restore=()=>{
    raw=undefined;
    reason='';
    try {
      raw=store().getItem(learningKey);
      counts=validated(raw,shape,tag);
    } catch {issue(invalid);return;}
    change();
  };
  const persist=next=>{
    if(!writable())return false;
    try {
      const shelf=store();
      if(raw===undefined || raw!==shelf.getItem(learningKey)) {
        issue('別の画面で変更されました。学習を止めました。開き直して確認してください。');
        return false;
      }
      const text=pack(next);
      if(text===null) shelf.removeItem(learningKey);
      else shelf.setItem(learningKey,text);
      if(shelf.getItem(learningKey)!==text) throw Error();
      raw=text;
      counts=next;
      reason='';
    } catch {issue('学習記録を書き込めませんでした。設定を確認してください。');return false;}
    change();
    return true;
  };
  return {
    restore,
    inspect:()=>({enabled:counts!==null,stored:raw!=null,reason,available:raw!==undefined}),
    enable:()=>raw===null && persist(shape.map(n=>Array(n).fill(0))),
    clear:()=>raw!=null && persist(null),
    order(group) {
      const ranking=Array.from({length:shape[group]??0},(_,i)=>i);
      if(!counts || !counts[group])return ranking;
      const row=counts[group];
      const sorted=[...ranking].sort((i,j)=>row[j]-row[i] || i-j);
      // A single mistake should not change the candidate confirmed by
      // Enter. Use the normal order on ties or before repeated choices.
      if(row[sorted[0]]<2 || row[sorted[0]]===row[sorted[1]])return ranking;
      return [sorted[0],...ranking.filter(i=>i!==sorted[0])];
    },
    remember(group,index) {
      if(!counts || !Number.isInteger(group) || !Number.isInteger(index) ||
         !counts[group] || counts[group][index]===undefined || !writable()) return false;
      const next=counts.slice();
      const row=next[group];
      // Lose precision over time so yesterday's default can be displaced.
      next[group]=row.map(v=>Math.max(...row)===32?Math.floor(v/2):v);
      next[group][index]++;
      return persist(next);
    }
  };
}
