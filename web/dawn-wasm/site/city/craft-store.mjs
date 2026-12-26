import { compileTool, draftFormula } from './craft-program.mjs';
import { stages } from './timing.mjs';
import { reviewTool } from './craft-review.mjs';

export const key='kagiroi.dawn.workshop.v1';
function ensure(ok) { if (!ok) throw Error('保存した道具の式か許可範囲が一致しません。削除して作り直せます。'); }

// Cold restoration always starts from a constrained expression. Only the
// writer can issue a new grant. Neither a shared link nor a suggestion
// counts as approval, even if it contains the same expression.
function grant(compiled,author,parent,order=undefined) {
  reviewTool(compiled);
  const {plan,fingerprint}=compiled;
  ensure(['owner','resident','visitor','assisted'].includes(author) &&
    (author!=='assisted' || draftFormula(plan.request)===plan.request) &&
    (parent===null || (typeof parent==='string' && /^[0-9a-f]{64}$/.test(parent))) &&
    (author!=='visitor' || parent!==null));
  if (order!==undefined) {
    ensure(!plan.fields.length && Array.isArray(order) && order.length===plan.names.length &&
      new Set(order).size===order.length && order.every(i=>Number.isInteger(i) && i>=0 && i<order.length) &&
      order.some((i,n)=>i!==n));
  }
  return {request:plan.request,code:fingerprint,author,parent,...(order===undefined?{}:{order}),
    effect_class:'local_numeric_tool',authorization_mode:'explicit_owner_approval',
    scope:[...plan.fields],evidence_root:key,rollback_posture:'restore_previous_or_revoke'};
}

function reopen(record) {
  const compiled=compileTool(record.request,record.code);
  const rebuilt=grant(compiled,record.author,record.parent,record.order);
  ensure(JSON.stringify(record)===JSON.stringify(rebuilt));
  return {record:rebuilt,compiled};
}

export function openTools(raw) {
  if (raw===null) return {revision:0,current:null,previous:null};
  ensure(typeof raw==='string' && raw.length<8192);
  const {revision,current,previous}=JSON.parse(raw);
  ensure(Number.isSafeInteger(revision) && revision>0 && revision<Number.MAX_SAFE_INTEGER);
  ensure((previous===null)===(revision===1));
  ensure(JSON.stringify({revision,current,previous})===raw);
  return {revision,current:reopen(current),previous:previous===null?null:reopen(previous)};
}

export function nextTool(raw,compiled,author,parent) {
  const state=openTools(raw);
  const current=compiled ? grant(compiled,author,parent) : state.previous?.record;
  if (!current) throw Error('前の道具がありません。');
  const previous=state.current?.record??null;
  if (current.request===previous?.request && (compiled || JSON.stringify(current.order)===JSON.stringify(previous.order)))
    throw Error('いま使っている道具と同じ式です。');
  const next=JSON.stringify({revision:state.revision+1,current,previous});
  openTools(next);
  return next;
}

// A correction is local to the approved tool. Never save a prompt, input
// values, or a model identity. Sharing still exports only the expression.
export function layoutProposal(raw,text) {
  if (typeof text!=='string' || text.length>144) return null;
  const match=/^(?:次からは?|今後は?|訂正)?(?:、)?(.+?)を(先頭|最初|最後)に(?:して|移して|並べて)[。！!]?$/u.exec(text.trim());
  if (!match) return null;
  const state=openTools(raw);
  const prior=state.current;
  if (!prior || prior.record.scope.length) throw Error('先に手入力で使うアプリを配置してください。');
  const {record,compiled}=prior;
  const names=compiled.plan.names;
  const index=names.indexOf(match[1].normalize('NFKC'));
  if (index<0) throw Error('いまのアプリにその入力欄はありません。');
  const old=record.order??names.map((_,i)=>i);
  const order=old.filter(i=>i!==index);
  if (match[2]==='最後') order.push(index);
  else order.unshift(index);
  if (order.every((n,i)=>old[i]===n)) throw Error('すでにその順番です。');
  const changed=order.some((n,i)=>n!==i)?order:undefined;
  const current=grant(compiled,record.author,record.parent,changed);
  const next=JSON.stringify({revision:state.revision+1,current,previous:record});
  openTools(next);
  return {next,compiled,order,labels:order.map(i=>names[i])};
}

// On explicit request, choose a monitor from this update's measured
// counters. Permit a two-stage monitor when neither stage dominates.
export function suggestTool(rows) {
  const measured=rows.filter(r=>Object.hasOwn(stages,r.stage) && r.count>0 &&
    Number.isFinite(r.total) && r.total>0).sort((a,b)=>b.total-a.total);
  if (!measured.length) throw Error('まだ計測値がありません。更新や描画を試してください。');
  const pair=measured.slice(0,measured[1]?.total>=measured[0].total*.4?2:1);
  const budget=Math.min(999999999,Math.max(1,Math.ceil(pair.reduce((sum,row)=>sum+row.total,0)*1.25)));
  return '更新の待ち時間='+pair.map(row=>stages[row.stage]).join('+')+'が'+budget+'ミリ秒を超えたら教えて';
}
