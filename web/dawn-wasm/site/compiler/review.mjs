// Reproduction consumes only local boot modules and a journal of recipes.
// No executable content comes from the log.
import {demand} from './code.mjs';
import {recheck} from './evidence.mjs';
import {history,lastId,validate} from './journal.mjs';
import {identity,programs,proposals,workload} from './race.mjs';
import {restrictions} from './pressure.mjs';
import {invitation,readPath} from './cards.mjs';
import {exercise,match} from './exercise.mjs';

export async function review(root,topology,s,progress=()=>{},build) {
  const id=await identity(root);
  await validate(s,id,build);
  demand(!s.pending);
  const known=new Map([[id,root]]);
  let tested=0;
  for (const {row,index,excluded} of history(s)) {
    progress(index+1);
    const parent=known.get(row.evidence.base.id);
    demand(parent);
    const faults=restrictions(s.rows.slice(0,index),row.evidence.base.id);
    const source=await recheck(root,parent,topology,row.evidence,excluded,faults,build);
    if (source && ['selected','returned'].includes(row.state)) known.set(row.evidence.winner,source);
    tested+=row.evidence.candidates.length;
  }
  const active=lastId(s);
  demand(known.has(active));
  return {active,attempts:s.rows.length,programs:tested};
}

// The importer only receives fixed selectors. Before any offer to the
// user, match the entire linked path to the local origin, profile each
// parent and recompute each cost and child digest in fresh instances.
export async function inspectPath(root,topology,text,build,report=()=>{}) {
  const route=await readPath(text,build);
  demand(route[0].source[0]===await identity(root));
  const make=pair=>Object.fromEntries(programs.map(n=>[n,new WebAssembly.Module(pair[n])]));
  const control=exercise(make(root),topology,workload);
  let parent=root;
  for (const [i,letter] of route.entries()) {
    report(i+1,route.length);
    const visiting=await invitation(letter.token,build);
    const {versions,evidence}=await proposals(parent,topology,[],undefined,{visiting});
    const child=versions.find(v=>v.record.id===letter.source[1]);
    demand(!evidence.stop && child && child.record.parent===letter.source[0]);
    match(control,exercise(child.compiled,topology,workload));
    parent=child.source;
  }
  return {tip:await identity(parent),length:route.length,stamp:route.at(-1).digest};
}
