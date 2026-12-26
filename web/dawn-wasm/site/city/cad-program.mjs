// The generated function receives only (shape bit, existed before, exists now).
// Positive and negative colours distinguish new and old geometry. No file,
// text, import, memory, dynamic code or external effect enters the program.
export const cadExample='CADの図面を比較して、前回から変更された部分を自動で赤く表示して。';
export const cadKey='kagiroi.dawn.dxf.v1';
export const shapes=['線分','円','円弧','ポリライン'];
export const colours=['赤','青','緑','橙'];
export const changes=['差分','追加','削除'];
const syntax='例「DXFの線分と円の追加だけを青く表示して」。線分・円・円弧・ポリライン、差分・追加・削除、赤・青・緑・橙を選べます。';
const check=(ok,message='図面比較の依頼・命令・許可範囲が一致しません。')=>{if(!ok) throw Error(message);};

export function isCadRequest(text) {
  return typeof text==='string' && text.length<=144 && !/[=＝]/.test(text) && /CAD|DXF|図面/i.test(text.normalize('NFKC'))
    && /比較|比べ|差分|変更|違い|追加|削除|変わった/.test(text);
}

// Only names from the vocabulary below reach the canonical request.
// Reject unknown qualifiers rather than dropping a user's constraint.
export function parseCad(text) {
  check(isCadRequest(text),syntax);
  const q=text.normalize('NFKC').toUpperCase().replace(/[\s、,。!！]/gu,'')
    .replace(/^(?:次からは?|今後は?|やっぱり|訂正:)?/,'')
    .replace(/(?:する|の)?(?:アプリ|ツール|道具)(?:を)?(?:作って|つくって|にして)?$/,'');
  const parts=q.match(/DXF|CAD|図面|枚|2|ファイル|新旧|前回|今回|以前|現在|前後|最新版|自動|比較|見比べ|比べ|差分|変更|違い|変わった|追加|削除|部分|箇所|場所|点|オレンジ|赤|青|緑|橙|色|ポリライン|折れ線|線分|直線|円弧|円|図形|すべて|全て|だけ|のみ|ハイライト|表示|強調|塗って|示して|見せて|教えて|ください|から|された|した|して|する|し|を|の|と|で|に|く|て|が|は|も|・/gu);
  check(parts && parts.join('')===q && /^(?:2枚の|前回と今回の|新旧の)?(?:CAD|DXF|図面)/u.test(q) &&
    /比較|比べ|差分|違い|変更|変わった|表示|示して|見せて|ハイライト|強調/.test(q) &&
    !/(?:追加|削除)(?:を)?(?:して|する|し$)/.test(q),syntax);
  const named=parts.map(word=>({折れ線:'ポリライン',直線:'線分',オレンジ:'橙'}[word]??word));
  const chosen=shapes.filter(x=>named.includes(x));
  const inks=colours.filter(x=>named.includes(x));
  const targets=changes.slice(1).filter(x=>named.includes(x));
  check(inks.length<=1 && (!chosen.length || !/[全す]べ?て/u.test(q)),syntax);
  const kinds=chosen.length?chosen:shapes;
  const colour=inks[0]??'赤', change=targets.length===1?targets[0]:'差分';
  const request='DXFの'+kinds.join('と')+'の'+change+'を'+colour+'で表示して';
  return {request,kinds,change,colour};
}

const block=bytes=>[bytes.length,...bytes];
export function compileCad(text) {
  const plan=parseCad(text), ink=2+colours.indexOf(plan.colour);
  const mask=plan.kinds.reduce((n,k)=>n|(1<<shapes.indexOf(k)),0);
  const added=plan.change==='削除'?0:ink;
  const removed=plan.change==='追加'?0:128-ink; // signed LEB128, one byte
  // existed ? (exists ? context : removed) : (exists ? added : hidden)
  // followed by the requested shape mask. Sections are all below 128 B.
  const body=[0,0x41,1,0x41,removed,0x20,2,0x1b,0x41,added,0x41,0,0x20,2,0x1b,
    0x20,1,0x1b,0x41,0,0x20,0,0x41,mask,0x71,0x1b,0x0b];
  const bytes=[0,97,115,109,1,0,0,0,
    1,...block([1,0x60,3,0x7f,0x7f,0x7f,1,0x7f]),3,...block([1,0]),
    7,...block([1,...block([...new TextEncoder().encode('paint')]),0,0]),
    10,...block([1,...block(body)])];
  return {plan,code:bytes.map(x=>x.toString(16).padStart(2,'0')).join('')};
}

// This reader uses the canonical Japanese request, not the generator's mask
// or syntax tree. Check every byte before instantiation and all 16 inputs
// against an independently evaluated truth table in the worker.
export function reviewCad({plan,code}) {
  check(typeof plan.request==='string' && plan.request.length<=100 && typeof code==='string' &&
    code.length<200 && /^(?:[0-9a-f]{2})+$/.test(code));
  const match=/^DXFの(.+)の(差分|追加|削除)を([赤青緑橙])で表示して$/u.exec(plan.request);
  check(match);
  const [request,list,change,colour]=match;
  const kinds=['線分','円','円弧','ポリライン'].filter(x=>list.split('と').includes(x));
  check(kinds.length && kinds.join('と')===list &&
    JSON.stringify({request,kinds,change,colour})===JSON.stringify(plan));
  const mask=kinds.reduce((m,k)=>m+({線分:1,円:2,円弧:4,ポリライン:8})[k],0);
  const ink=({赤:2,青:3,緑:4,橙:5})[colour];
  const bytes=Uint8Array.from(code.match(/../g),h=>Number.parseInt(h,16));
  let pos=0;
  const take=(...values)=>{for(const n of values) check(bytes[pos++]===n);};
  take(0,97,115,109,1,0,0,0,1,8,1,96,3,127,127,127,1,127,3,2,1,0,7,9,1,5,112,97,105,110,116,0,0);
  take(10,29,1,27,0,65,1,65,change==='追加'?0:128-ink,32,2,27,65,change==='削除'?0:ink,
    65,0,32,2,27,32,1,27,65,0,32,0,65,mask,113,27,11);
  check(pos===bytes.length);
  return bytes;
}

export function activateCad(program) {
  const bytes=reviewCad(program);
  const {paint}=new WebAssembly.Instance(new WebAssembly.Module(bytes)).exports;
  const {kinds,change,colour}=program.plan;
  for(const [index,kind] of shapes.entries()) {
    for(const old of [0,1]) for(const now of [0,1]) {
      let expected=0;
      if(kinds.includes(kind)) {
        if(old && now) expected=1;
        else if(now && change!=='削除') expected=2+colours.indexOf(colour);
        else if(old && change!=='追加') expected=-(2+colours.indexOf(colour));
      }
      check(paint(1<<index,old,now)===expected);
    }
  }
  return paint;
}

function grant(program) {
  reviewCad(program);
  return {request:program.plan.request,code:program.code,effect_class:'local_dxf_comparison',
    authorization_mode:'explicit_owner_approval',scope:'two_selected_dxf_files',
    evidence_root:cadKey,rollback_posture:'restore_previous_or_revoke'};
}

export function openCad(raw) {
  if(raw===null) return {revision:0,current:null,previous:null};
  check(typeof raw==='string' && raw.length<=2048);
  const {revision,current,previous}=JSON.parse(raw);
  check(Number.isSafeInteger(revision) && revision>0 && revision<Number.MAX_SAFE_INTEGER &&
    (previous===null)===(revision===1));
  const a=compileCad(current.request), b=previous===null?null:compileCad(previous.request);
  check(a.code!==b?.code && raw===JSON.stringify({revision,current:grant(a),previous:b && grant(b)}));
  return {revision,current:a,previous:b};
}

export function nextCad(raw,program) {
  const {revision,current}=openCad(raw);
  check(program && program.code!==current?.code,'同じ図面比較が配置されています。');
  const result=JSON.stringify({revision:revision+1,current:grant(program),previous:current && grant(current)});
  openCad(result);
  return result;
}
