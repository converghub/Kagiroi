// The only movable data are names of reproducible compiler transformations
// and deterministic costs. All fields come from locally selected recipes.
import {checkBuild,compilerEnvelope,issueCompiler,readToken,requireCard,tokenLimit} from '../city/letters-wire.mjs';

const schema='kagiroi.city.compiler-route.v2';
export const pathLimit=16*tokenLimit+128;
const digest=/^[a-f0-9]{64}$/;
export function selector({name,index,kind,width,at}) {
  const form=['block','entry','branch','lift'].indexOf(kind);
  requireCard(['kernel','orchestrator'].includes(name) && form>=0);
  return [Number(name==='orchestrator'),index,form,width,at[0],at.length];
}
export const costs=(before,after)=>[before.bytes,before.totals.kernel,before.totals.orchestrator,
  after.bytes,after.totals.kernel,after.totals.orchestrator];

export function expand(edits,offers) {
  return edits.map(site=>{
    const found=offers.filter(o=>JSON.stringify(selector(o))===JSON.stringify(site));
    requireCard(found.length===1,'手元のコードに同じ変更箇所がありません。');
    return found[0];
  });
}

export async function packagePath(owner,privateKey,rows,signal) {
  const decisions=rows.filter(row=>row.state==='selected').map(({receipt,evidence})=>{
    requireCard(receipt?.to===evidence.winner && receipt.from===evidence.base.id);
    return evidence;
  });
  return signDecisions(owner,privateKey,decisions,signal);
}

// A standalone experiment has no installation receipt. It signs a recipe,
// never an installation. The recipient reprofiles the entire chain.
export async function signDecisions(owner,privateKey,lineage,signal) {
  requireCard(lineage.length>0 && lineage.length<=16);
  const letters=[schema],tip=lineage.at(-1).winner;
  let previous=null,last=null;
  for (const [i,row] of lineage.entries()) {
    signal.throwIfAborted();
    const {winner,base,candidates}=row;
    const chosen=candidates.find(c=>c.id===winner);
    requireCard(chosen && chosen.parent===base.id && (!last || last===base.id) && !chosen.reasons.length);
    const token=await issueCompiler(owner,privateKey,[i+1,lineage.length,tip,previous],
      [base.id,winner,chosen.patch.map(selector)],costs(base,chosen));
    const local=await compilerEnvelope(token,owner.build);
    requireCard(local.id===owner.id);
    previous=local.digest;
    last=winner;
    letters.push(token);
  }
  signal.throwIfAborted();
  const text=JSON.stringify(letters);
  requireCard(text.length<=pathLimit);
  return text;
}

export async function readPath(text,build) {
  checkBuild(build);
  requireCard(typeof text==='string' && text.length>0 && text.length<=pathLimit);
  const content=JSON.parse(text);
  requireCard(Array.isArray(content) && content.length>=2 && content.length<=17 &&
    content[0]===schema && JSON.stringify(content)===text);
  const tokens=content.slice(1);
  const route=[],seen=new Set();
  for (const [i,token] of tokens.entries()) {
    const step=await compilerEnvelope(token,build);
    const [n,total,tip,previous]=step.route;
    const [parent,id]=step.source;
    if (!i) seen.add(parent);
    requireCard(total===tokens.length && i+1===n && !seen.has(id));
    if (i) requireCard(step.id===route[0].id && tip===route[0].route[2] &&
      previous===route.at(-1).digest && parent===route.at(-1).source[1] &&
      step.report.slice(0,3).every((v,p)=>v===route.at(-1).report[p+3]));
    seen.add(id);
    route.push(Object.freeze({...step,token}));
  }
  return Object.freeze(route);
}

export async function openPath(file,build) {
  requireCard(Number.isSafeInteger(file?.size) && file.size>0 && file.size<=pathLimit);
  const data=await file.arrayBuffer();
  requireCard(data.byteLength===file.size);
  const text=new TextDecoder('utf-8',{fatal:true,ignoreBOM:true}).decode(data);
  return {text,route:await readPath(text,build)};
}

export async function invitation(token,build) {
  const step=await compilerEnvelope(token,build);
  return {token,digest:step.digest,city:step.id,name:step.name,source:step.source,report:step.report};
}

export function validInvitation(note) {
  try { if (readToken(note?.token)!==note.token) return false; }
  catch { return false; }
  return typeof note.digest==='string' && digest.test(note.digest) &&
    typeof note.city==='string' && digest.test(note.city) && Array.isArray(note.source) &&
    Array.isArray(note.report) && typeof note.name==='string' && note.name.length<=24;
}
