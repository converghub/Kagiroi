import {compile,evaluate} from './compiler.mjs';
import {digest} from './sdk.mjs';

// A program can be nondeterministic even without persistent I/O.
// Check raw bytes, including malformed UTF-8 and stderr, on every pass.
const same = (a,b)=>a.length===b.length && a.every((byte,i)=>byte===b[i]);
const median = xs=>xs.slice().sort((a,b)=>a-b)[Math.floor(xs.length/2)];
export const matches = (a,b)=>a.status===b.status && same(a.out,b.out) && same(a.err,b.err);
const encoder = new TextEncoder();
const text = bytes=>new TextDecoder('utf-8',{ignoreBOM:true}).decode(bytes);
function usable(bytes) {
  try { return !new TextDecoder('utf-8',{fatal:true}).decode(bytes).includes('\0'); }
  catch { return false; }
}

export function vote(rows) {
  const base = rows[0];
  if (base.issue) return null;
  let best = base;
  for (const row of rows.slice(1)) {
    if (row.issue) continue;
    if (row.times.some((t,i)=>t>base.times[i]*1.15 && t>base.times[i]+.2)) {
      row.issue='実行時間が増加';
      continue;
    }
    if (row.size<best.size) best=row;
  }
  return best;
}

// Require the same source AND same input. Compiled programs and user text
// live only for the duration of this sheet, never in the optimizer's log.
export function schedule(last,key) {
  const levels = ['1','2','z','3','0'];
  if (last?.key!==key) return {parent:'1',next:levels.slice(1,3),seen:[]};
  const {parent,seen} = last;
  return {parent,next:levels.filter(v=>!seen.includes(v)).slice(0,2),seen};
}

export async function compete(kit,source,input,tune,last,progress) {
  const key = await digest(encoder.encode(JSON.stringify([source,input])));
  const {parent,next,seen} = schedule(last,key);
  const levels = [parent,...(tune?next:[])];
  const entries = [];
  let reference;
  const start = performance.now();
  for (const level of levels) {
    const base = level===parent;
    let program;
    try {
      program = await compile(kit,source,level,stage=>progress(stage+'  ·  -O'+level,false));
    } catch (error) {
      if (base) throw error;
      entries.push({row:{level,issue:error.message.slice(0,512)}});
      continue;
    }
    const row = {level,id:program.id,size:program.image.length,times:[],issue:null};
    const duplicate = entries.find(e=>e.row.id===row.id);
    if (duplicate) {
      row.issue='-O'+duplicate.row.level+' と同一';
      entries.push({row});
      continue;
    }
    progress('実行中  ·  -O'+level,true);
    const result = evaluate(program,input);
    if (base) {
      reference=result;
      if (result.status!==0) row.issue='終了コード '+result.status;
    } else if (!matches(result,reference)) row.issue='結果が異なります';
    entries.push({program,row});
    if (base && row.issue) break;
  }
  const rows = entries.map(e=>e.row);
  const tested = tune && levels.length>1;
  if (tested && !rows[0].issue) {
    progress('順序を入れ替えて照合中',true);
    const observed = entries.map(()=>[[],[]]);
    for (let round=0;round<5;round++) {
      for (let order=0;order<2;order++) {
        for (let j=0;j<entries.length;j++) {
          const index=order ? entries.length-1-j : j;
          const {program,row} = entries[index];
          if (row.issue) continue;
          const trial = evaluate(program,input);
          if (!matches(trial,reference)) row.issue='結果が一定しません';
          observed[index][order].push(trial.elapsed);
        }
      }
    }
    rows.forEach((row,i)=>{ if (!row.issue) row.times=observed[i].map(median); });
  }
  const winner = vote(rows);
  const best = entries.find(e=>e.row===winner)?.program;
  const code = best??entries[0].program;
  const history = best && tested ? {key,parent:best.level,seen:[...new Set([...seen,...levels])]} : last;
  return {
    history,rows,level:best?.level??null,source:code.source,
    output:text(reference.out),textOutput:usable(reference.out),stderr:text(reference.err),status:reference.status,
    diagnostics:code.diagnostics,image:best?.image,id:best?.id,
    elapsed:performance.now()-start,exhausted:tune && !next.length
  };
}
