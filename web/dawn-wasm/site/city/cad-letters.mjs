// The exchange is deliberately independent of drawing coordinates and DXF
// metadata. Only the shape selector, change selector and colour can travel.
import { changes,colours,compileCad,reviewCad,shapes } from './cad-program.mjs';
import { cadEnvelope,requireCard,tokenLimit } from './letters-wire.mjs';

const same=(a,b)=>JSON.stringify(a)===JSON.stringify(b);
const digest=async bytes=>Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256',bytes)),
  byte=>byte.toString(16).padStart(2,'0')).join('');

export function requestFor([mask,delta,ink]) {
  const list=shapes.filter((_,index)=>mask&(1<<index)).join('と');
  return 'DXFの'+list+'の'+changes[delta]+'を'+colours[ink]+'で表示して';
}

// Each caller supplies the output of a fresh worker running the fixed pair.
// Project a finite matrix of per-kind counts before hashing. Neither a
// property of a File nor a point, handle, layer, or free-text field is read.
export async function cadReceipt(program,sample) {
  const bytes=reviewCad(program);
  const {kinds,change,colour}=program.plan;
  const source=Object.freeze([kinds.reduce((m,k)=>m|(1<<shapes.indexOf(k)),0),
    changes.indexOf(change),colours.indexOf(colour)]);
  requireCard(requestFor(source)===program.plan.request);
  const matrix=[
    [sample.same,0,[2,8,1,9]],
    [sample.added,1,[1,2,1,3]],
    [sample.removed,-1,[1,2,1,3]]
  ].map(([rows,sign,counts])=>{
    requireCard(Array.isArray(rows) && rows.length<=20);
    const view=shapes.map((kind,i)=>{
      const amount=kinds.includes(kind) &&
        !(sign===1 && change==='削除' || sign===-1 && change==='追加') ? counts[i] : 0;
      const style=sign ? sign*(2+source[2]) : 1;
      const total=rows.filter(row=>row.kind===(1<<i) &&
        (sign?row.style===style:row.style===undefined)).length;
      requireCard(total===amount,'見本の図形または表示方法が一致しません。');
      return [total,style];
    });
    requireCard(view.reduce((n,[total])=>n+total,0)===rows.length);
    return view;
  });
  const totals=matrix.map(row=>row.reduce((n,[total])=>n+total,0));
  const result=new TextEncoder().encode(JSON.stringify(['dxf-sample.v1',matrix]));
  const report=Object.freeze([await digest(bytes),await digest(result),...totals]);
  return Object.freeze({source,report});
}

export async function readCadLetter(file,build) {
  requireCard(Number.isSafeInteger(file?.size) && file.size>0 && file.size<=tokenLimit,
    '図面比較の便りは'+tokenLimit/1024+' KiBまでです。');
  // Preserve a possible BOM so token canonicality rejects it.
  const bytes=await file.arrayBuffer();
  requireCard(bytes.byteLength===file.size);
  const token=new TextDecoder('utf-8',{fatal:true,ignoreBOM:true}).decode(bytes);
  const card=await cadEnvelope(token,build);
  const request=requestFor(card.source);
  return Object.freeze({...card,request});
}

export async function reproduceCad(card,{program,sample}) {
  const {source,report}=await cadReceipt(program,sample);
  requireCard(same(card.source,source) && same(card.report,report) &&
    program.code===compileCad(card.request).code,
    'この街で再生成した命令か見本の結果が便りと違うため、配置を止めました。');
}
