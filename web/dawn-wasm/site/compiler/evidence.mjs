// The selection reader needs no timers. Rebuild each proposal from the
// approved parent, check the counts and both orders, and repeat the vote.
// Neither a stored winner nor a worker-supplied Wasm buffer selects code.
import {demand,readModule} from './code.mjs';
import {exercise,match} from './exercise.mjs';
import {counter,operations} from './profile.mjs';
import {permitted,pressure,request,verifyInput} from './pressure.mjs';
import {validateAdvice} from './partner.mjs';
import {checkWeights,extended,genetic,searches} from './genetics.mjs';
import {costs,invitation,selector,validInvitation} from './cards.mjs';
import {difference,identity,programs,proposals,replayStep,workload} from './race.mjs';

const whole = n=>Number.isSafeInteger(n) && n > 0;
const equal = (a,b)=>JSON.stringify(a) === JSON.stringify(b);
const pairSize = source=>source.kernel.length+source.orchestrator.length;
function checkTiming(row, base) {
  const clocks=row.typing?['boot','work','input']:['boot','work'];
  const reading = x=>equal(Object.keys(x).sort(),[...clocks].sort());
  demand(Array.isArray(row.times) && Array.isArray(row.samples) &&
    row.times.length === 2 && row.samples.length === 2 && row.samples.every(reading));
  const reasons = [];
  if (base && row.bytes >= base.bytes) reasons.push('bytes');
  if (base && row.steps >= base.steps) reasons.push('steps');
  if (base) {
    for (const name of programs)
      if (row.totals[name] > base.totals[name]) reasons.push(name);
    if (row.profile.some(p=>p.gain<0)) reasons.push('expression');
    if (row.typing && row.typing.steps>=base.typing.steps) reasons.push('replies');
  }
  for (let i=0;i<2;i++) {
    const order = row.times[i];
    demand(Array.isArray(order) && order.length === 5 && order.every(reading));
    for (const name of clocks) {
      const readings = order.map(s=>s[name]);
      demand(readings.every(n=>Number.isFinite(n) && n >= 0 && n <= 60000));
      const median = readings.sort((a,b)=>a-b)[2];
      demand(median === row.samples[i][name]);
      if (base) {
        const reference = base.samples[i][name];
        if (median > reference+1 && median > reference*1.15)
          reasons.push(name+'-'+i);
      }
    }
  }
  demand(equal(row.reasons,reasons));
  return !reasons.length;
}

export function decide(event) {
  const {base,candidates} = event;
  const lift=event.schema==='kagiroi.dawn.optimizer.v6' && extended(event.search?.method);
  const version=lift?'v6':event.search!==undefined?'v5':event.advice?.limit?'v4':event.advice!==undefined?'v3':
    event.traffic || event.faults || event.visiting?'v2':'v1';
  if (event.search!==undefined) {
    const s=event.search;
    demand(s && searches.includes(s.method) && event.traffic && event.advice===undefined &&
      event.visiting===undefined && Number.isSafeInteger(s.genes) && s.genes>=0);
    if (genetic(s.method)) {
      if (s.prior!==null) checkWeights(s.prior);
      checkWeights(s.next);
    }
    if (event.stop) demand(s.finalist===null);
    else {
      const last=candidates[3],f=s.finalist;
      demand(last && f && whole(f.rank) && f.rank<=4+event.skipped.length &&
        Number.isInteger(f.birth) && f.birth>=0 && f.birth<=(s.epochs??0)+1 &&
        base.bytes-last.bytes===f.bytes && base.typing.steps-last.typing.steps===f.input &&
        base.steps-last.steps===f.work);
    }
  }
  if (event.visiting) demand(validInvitation(event.visiting) && !event.traffic &&
    event.visiting.source[0]===base.id);
  if (event.advice!==undefined) {
    demand(event.traffic && !event.visiting);
    validateAdvice(event.advice,base.typing.totals);
  }
  if (event.traffic) demand(equal(event.traffic,request(event.traffic.width)));
  if (event.faults) demand(Array.isArray(event.faults) && event.faults.length>0 &&
    event.faults.every(f=>event.skipped.includes(f.id) && Array.isArray(f.avoid) &&
      f.avoid.length>0 && f.avoid.length<=8 && f.avoid.every(([name,index])=>
        programs.includes(name) && Number.isSafeInteger(index) && index>=0)));
  demand(event.schema === 'kagiroi.dawn.optimizer.'+version && event.workload === workload &&
    event.role === 'diagnostic_fallback' && event.acceptance_eligible === false &&
    event.release_proof === false && event.direct_merge === false &&
    event.memory.length === 2 && event.memory.every(whole) && event.started === 6 && whole(event.replies));
  demand(whole(base.bytes) && base.bytes <= 1048576 && whole(base.steps) && base.steps <= 1e9);
  if (event.stop === 'insufficient_choices') {
    demand(candidates.length === 0 && event.winner === null);
    return null;
  }
  const modes=['calls','size','mixed'];
  if (event.search) modes.push('search');
  if (event.advice) {
    modes.push('resident');
    if (event.advice.limit) demand(candidates[3]?.patch?.length<=event.advice.limit);
  }
  if (event.visiting) {
    if (candidates.length===4) modes.push('visitor');
    const [,id,edits]=event.visiting.source;
    const found=candidates.find(row=>row.id===id);
    demand(found && equal(found.patch.map(selector),edits) &&
      equal(costs(base,found),event.visiting.report) &&
      (candidates.length===4)===(found.mode==='visitor'));
  }
  demand(!event.stop && equal(candidates.map(c=>c.mode),modes));
  const ids = new Set();
  let winner = null, best = 0;
  for (const row of [base,...candidates]) {
    demand(/^[0-9a-f]{64}$/.test(row.id) && !ids.has(row.id));
    ids.add(row.id);
    demand(whole(row.totals.kernel) && whole(row.totals.orchestrator) &&
      row.steps === row.totals.kernel+row.totals.orchestrator);
    demand(Boolean(row.typing)===Boolean(event.traffic));
    if (row.typing) {
      const {steps,totals,baseline}=row.typing;
      demand(whole(steps) && steps<=1e9 && steps===totals.kernel+totals.orchestrator &&
        programs.every(n=>whole(totals[n]) && whole(baseline[n])));
    }
    if (row === base) { checkTiming(row,null); continue; }
    demand(row.parent === base.id && whole(row.bytes) && row.bytes < base.bytes &&
      row.delta === base.steps-row.steps && row.profile.length === row.patch.length &&
      row.profile.length === row.changes.length && row.profile.length > 0 && row.profile.length <= 8 &&
      row.profile.every(p=>Number.isSafeInteger(p.gain) && Number.isSafeInteger(p.calls) && p.calls>=0 &&
        Number.isSafeInteger(p.total) && p.total>=0));
    for (const name of programs) {
      const benefit = row.profile.reduce((n,p,i)=>n+(row.patch[i].name === name ? p.gain : 0),0);
      demand(base.totals[name]-row.totals[name] === benefit);
    }
    demand(row.patch.every(edit=>permitted(edit,event.faults ?? []) &&
      (row.mode==='visitor' || (edit.kind!=='branch' && edit.kind!=='lift') ||
        row.mode==='search' && (lift || edit.kind==='branch' && extended(event.search.method)))));
    if (row.typing) {
      demand(row.profile.every(p=>Number.isSafeInteger(p.input) && p.input>=0 &&
        Number.isSafeInteger(p.idle) && p.idle>=0));
      verifyInput(base.typing,row.typing,row.profile.map((p,i)=>({...p,name:row.patch[i].name})));
    }
    if (checkTiming(row,base)) {
      const score = (row.typing ? base.typing.steps-row.typing.steps : base.steps-row.steps)*(base.bytes-row.bytes);
      if (score > best) { winner = row; best = score; }
    }
  }
  demand((winner?.id ?? null) === event.winner);
  return winner;
}

export async function reproduce(parent,event) {
  demand(await identity(parent) === event.base.id && pairSize(parent) === event.base.bytes);
  const winner = decide(event);
  let selected = null;
  for (const row of event.candidates) {
    const source = await replayStep(parent,row);
    const proof=row.mode==='visitor' || row.mode==='search' && event.schema==='kagiroi.dawn.optimizer.v6'?
      'lift':row.mode==='search';
    demand(pairSize(source) === row.bytes && equal(difference(parent,source,proof),row.patch));
    if (row === winner) selected = source;
  }
  return selected;
}

// Reprofile the actual parent, rebuild all alternatives (including
// losers) and recount them. Raw elapsed times are local observations:
// validate both complete series and their decision, never claim they
// were independently reproduced by a second clock.
export async function recheck(root,parent,topology,event,excluded,faults=[],build) {
  const visiting=event.visiting ? await invitation(event.visiting.token,build) : null;
  const {evidence,versions}=await proposals(parent,topology,excluded,undefined,
    {width:event.traffic?.width,faults,visiting,advice:event.advice,
      search:event.search?.method,prior:event.search?.prior,lift:event.schema==='kagiroi.dawn.optimizer.v6'});
  const selected=await reproduce(parent,event);
  const timed=(record,observed)=>({...record,times:observed.times,
    samples:observed.samples,reasons:observed.reasons});
  if (!evidence.stop) {
    evidence.base=timed(evidence.base,event.base);
    evidence.candidates=versions.slice(1).map(({record},i)=>timed(record,event.candidates[i]));
    evidence.winner=event.winner;
  }
  demand(equal(evidence,event));
  if (selected) confirm(root,parent,selected,topology,event);
  return selected;
}

// Independent cold validation. Execute the ordinary image, the parent
// and the selected program with identical disposable inputs. The two
// additional counted images measure the selected path on this boot.
export function confirm(root, parent, selected, topology, event) {
  const make = (pair, measured=false) => Object.fromEntries(programs.map(name=>[name,
    measured ? counter(readModule(pair[name])) : new WebAssembly.Module(pair[name])]));
  const reference = exercise(make(root),topology,workload);
  const traffic=event.traffic ? pressure(make(root),topology,event.traffic.width) : null;
  const winner = decide(event);
  demand(winner && event.replies === reference.replies.length &&
    equal(event.memory,reference.memories.map(m=>m.length)));
  for (const [bytes,record] of [[parent,event.base],[selected,winner]]) {
    const result = exercise(make(bytes),topology,workload);
    match(reference,result);
    if (traffic) {
      traffic.measure(make(bytes));
      const layout=Object.fromEntries(programs.map(name=>[name,readModule(bytes[name])]));
      demand(equal(traffic.describe(layout),record.typing));
    }
    const counted = exercise(make(bytes,true),topology,workload);
    match(reference,counted);
    for (const name of programs) demand(operations(counted.exports[name]) === record.totals[name]);
  }
}
