import {label as adviceName} from './partner.mjs';
import {action,detail,el,label,node,para,reading,row,title} from '../city/shell.mjs';
import {dayJst} from '../city/usage-trace.mjs';

const fmt=n=>n.toLocaleString('ja-JP');
const preference={calls:'演算優先',size:'容量優先',mixed:'両立',visitor:'旅人',resident:'共同案',search:'遺伝探索'};

// The day of a return can differ from the day of the adoption. Keep both
// observations. The net change is relative to the implementation in use
// at the beginning of that day, and may well be negative.
export function journalDays(rows) {
  const days=new Map();
  const day=(ms,index)=>{
    const key=dayJst(ms);
    if (!days.has(key)) days.set(key,{key,attempts:0,adopted:0,recovered:0,returned:0,
      steps:0,bytes:0,indices:new Set()});
    const data=days.get(key);
    data.indices.add(index);
    return data;
  };
  for (const [i,r] of rows.entries()) {
    const {at,evidence:e}=r;
    const current=day(at,i);
    current.attempts+=e.candidates.length;
    if (!r.receipt) continue;
    const pick=e.candidates.find(c=>c.id===e.winner);
    const bytes=e.base.bytes-pick.bytes;
    current.adopted++;
    current.steps+=pick.delta;
    current.bytes+=bytes;
    if (r.returned) {
      const retired=day(r.returned.at,i);
      retired.returned++;
      retired.steps-=pick.delta;
      retired.bytes-=bytes;
      if (r.returned.reason==='automatic') retired.recovered++;
    }
  }
  return [...days.values()].sort((a,b)=>b.key-a.key);
}

// The map distinguishes active operations in this local tool from
// named residents. Neither list creates a consent, identity or invitation.
export function trades({ready,rows}) {
  if (!ready || !rows.length) return [];
  const members=[['研究者',5],['建築家',1],['職人',7],['審査員',0],['司書',3]];
  if (rows.some(r=>r.returned?.reason==='automatic')) members.push(['医師',5]);
  if (rows.some(r=>r.evidence.visiting)) members.push(['旅人',4]);
  return members.map(([name,district])=>({name,district}));
}

export function showAtelier(view,item) {
  if (!view?.ready || item?.kind!=='compiler') return false;
  const {id,generation}=item;
  const record=view.rows.find(r=>r.state==='selected' && r.evidence.winner===id);
  if (!record) return false;
  const e=record.evidence;
  const choice=e.candidates.find(c=>c.id===id);
  const full=view.rows[0].evidence.base;
  const section=el('challenge'), jobs=el('result');
  const visited=Object.values(e.inventory);
  const locations=visited.reduce((sum,part)=>sum+part.sites,0);
  const count=choice.patch.reduce((sum,p)=>sum+p.at.length,0);
  el('exhibit').hidden=true;
  section.replaceChildren(label('WEB DAWN  /  計算工房  '+String(generation).padStart(2,'0')),
    title(view.id===id?'いま動く実装':'引き継いだ実装'),
    para('第'+generation+'世代で '+count+' か所の式をまとめました。親と同じ起動とアプリ操作を再現した結果です。'),
    reading('直前からの削減',fmt(choice.delta)+' 命令'),
    reading('起動版からの削減',fmt(full.steps-choice.steps)+' 命令'),
    reading('コードの縮小',fmt(full.bytes-choice.bytes)+' B'),
    row(action('record',e.candidates.length+'案の差分を開く',true),action('note','メモで続ける')));
  const tasks=[
    ['研究者',fmt(locations)+' 地点で式の評価回数を計測'],
    ['建築家','演算と容量から3案を設計'],
    ['職人',preference[choice.mode]+'の '+choice.patch.length+' 関数を再構成'],
    ['審査員','出力と全メモリを照合し、順逆で判定'],
    ['司書','再生成手順と除外案を端末内に保存']
  ];
  const faults=view.rows.filter(r=>r.returned?.reason==='automatic');
  if (faults.length) tasks.push(['医師',faults.length+' 回復帰し、失敗した案を除外']);
  if (e.search) tasks.push(['遺伝探索',fmt(e.search.unique)+' 通りの予測から4案目を構築']);
  if (e.advice) tasks.push(['共同研究',adviceName(e.advice)+'を重視']);
  if (e.visiting) tasks.push(['旅人','受け取った変更をこの端末で再試験']);
  jobs.replaceChildren(label('工程  /  この端末で実行'),...tasks.map(([name,what])=>reading(name,what)),
    detail('計測の範囲',para('制御命令を除く実行数です。サービス6件の応答を再現し、アプリの生成と終了を '+
      e.workload+' 回繰り返しました。実機の速度やアプリ全体の負荷は含みません。'),
      node('code',id.slice(0,16))));
  return true;
}
