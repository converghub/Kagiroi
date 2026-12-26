// A local workload shape has no text or addresses. Restrict a repair
// to an alternative that does not reuse the edits in the affected part.
// A trap attributes the failing call, not necessarily the cause.
import {demand} from './code.mjs';
import {editCount,exercise,match} from './exercise.mjs';
import {counter,operations} from './profile.mjs';

const each=f=>({kernel:f('kernel'),orchestrator:f('orchestrator')});
const subtract=(a,b)=>each(n=>a[n]-b[n]);
const counts=result=>each(name=>operations(result.exports[name]));

export function restrictions(rows,parent) {
  const faults=[];
  for (const row of rows) {
    if (row.state!=='returned' || row.returned.reason!=='automatic' || row.evidence.base.id!==parent)
      continue;
    const {part}=row.returned.receipt;
    const {winner,candidates}=row.evidence;
    const failed=candidates.find(r=>r.id===winner);
    const changes=failed.changes.filter(x=>x[0]===(part==='kernel'?'kernel':'orchestrator'));
    faults.push({id:winner,avoid:(changes.length?changes:failed.changes).map(edit=>edit.slice(0,2))});
  }
  return faults;
}

export function permitted(offer,faults) {
  return !faults.some(f=>f.avoid.some(([n,index])=>offer.name===n && offer.index===index));
}

export function request(width) {
  demand(Number.isInteger(width) && width>=1 && width<=8);
  return {width,requests:editCount};
}

// Always subtract an independent idle startup. A change which helps
// initialization cannot hide a more expensive reply path.
export function pressure(compiled,topology,width) {
  const specification=request(width);
  const idle=exercise(compiled,topology,0);
  const reference=exercise(compiled,topology,0,width);
  const read=source=>{
    const empty=exercise(source,topology,0);
    const full=exercise(source,topology,0,width);
    match(idle,empty);
    match(reference,full);
    return {empty,full};
  };
  const measure=source=>{
    const run=exercise(source,topology,0,width);
    match(reference,run);
    return Math.round(run.ms*1000)/1000;
  };
  const describe=parsed=>{
    const {empty,full}=read(each(n=>counter(parsed[n])));
    const baseline=counts(empty);
    const totals=subtract(counts(full),baseline);
    demand(totals.kernel>0 && totals.orchestrator>0);
    return {baseline,totals,steps:totals.kernel+totals.orchestrator};
  };
  function profile(offers,meters) {
    const {empty,full}=read(each(n=>meters[n].module));
    const samples=each(n=>{
      const before=meters[n].sample(empty.exports[n]);
      const after=meters[n].sample(full.exports[n]);
      return after.map(({gain},i)=>({idle:before[i].gain,input:gain-before[i].gain}));
    });
    const at=each(()=>0);
    for(const offer of offers) Object.assign(offer,samples[offer.name][at[offer.name]++]);
  }
  return {specification,measure,describe,profile};
}

export function verifyInput(before,after,selected) {
  for(const name of ['kernel','orchestrator']) {
    for(const [metric,scope] of [['idle','baseline'],['input','totals']]) {
      const expected=selected.filter(x=>x.name===name).reduce((sum,item)=>sum+item[metric],0);
      demand(expected>=0 && before[scope][name]-after[scope][name]===expected);
    }
  }
}
