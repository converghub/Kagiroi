// One generation of the local Dawn compiler. Only the parent is supplied.
// Every competing instruction sequence is derived from this very parent.
import {demand, readModule, same, join, sized, decode, u32} from './code.mjs';
import {survey, emit} from './discover.mjs';
import {inspect} from './proof.mjs';
import {exercise, match} from './exercise.mjs';
import {counter, meters, operations} from './profile.mjs';
import {permitted,pressure,verifyInput} from './pressure.mjs';
import {eligible,matchAdvice,preferred,summarize} from './partner.mjs';
import {costs,expand,selector,validInvitation} from './cards.mjs';
import {extended,pricing,search} from './genetics.mjs';

export const programs = ['kernel','orchestrator'];
export const workload = 768;
const strategy = ['calls','size','mixed'];
const each = fn => Object.fromEntries(programs.map(k=>[k,fn(k)]));
const median = items => [...items].sort((a,b)=>a-b)[items.length>>1];
const sum = items => items.reduce((x,y)=>x+y,0);
const hex = bytes => Array.from(bytes,b=>b.toString(16).padStart(2,'0')).join('');
const digest = async data => hex(new Uint8Array(await crypto.subtle.digest('SHA-256',data)));
export const identity = pair => digest(join(...programs.map(name=>sized(pair[name]))));
const compile = source => each(name=>new WebAssembly.Module(source[name]));
const length = pair => sum(programs.map(name=>pair[name].length));
const norm = n => Math.round(n*1000)/1000;
const compact = ({index,kind,width,at}) => [index, kind, width, at];
const codeOf = (name,change) => name+'/'+compact(change).join('/');
const benefit = row=>row.input ?? row.gain;
const order = (a,b) => benefit(b)-benefit(a) || b.gain-a.gain || b.saved-a.saved || a.index-b.index;
const smaller = (a,b) => b.saved-a.saved || order(a,b);

function select(rows,mode,plan) {
  // The profile predicts a precise dynamic cost for each edit. Never buy
  // a smaller body by taxing a different expression in the same program.
  const options = rows.filter(row=>eligible(row) && (row.gain>0 || mode==='size' || mode==='resident'));
  const cmp = mode==='resident' ? preferred(plan,order,smaller) : mode === 'calls' ? order : mode === 'size' ? smaller :
    (a,b)=>b.saved*benefit(b)-a.saved*benefit(a) || order(a,b);
  const limit = ({calls:4, size:8, mixed:6, resident:plan?.limit ?? 7})[mode];
  const result = [];
  for (const row of options.sort(cmp)) {
    if (!result.some(o=>o.index === row.index && o.name === row.name)) result.push(row);
    if (result.length === limit) break;
  }
  return result.sort((a,b)=>programs.indexOf(a.name)-programs.indexOf(b.name) || a.index-b.index);
}

function recipe(rows) {
  return rows.map(({name,...item})=>[name,...compact(item)]);
}
function scopeOf(changes) {
  return changes.some(row=>row[2]==='lift')?'lift':changes.some(row=>row[2]==='branch');
}
function reproduce(parsed, changes) {
  demand(Array.isArray(changes) && changes.length > 0 && changes.length <= 8);
  return each(name=>{
    const spec = changes.filter(row=>row[0] === name);
    if (!spec.length) return parsed[name].bytes;
    // Match against *current* observations before code emission. Persisted
    // bytes, offsets and compiler output never become executable inputs.
    const options = survey(parsed[name],scopeOf(spec)).offers;
    const selected = spec.map(([, ...item])=>{
      const offer = options.find(o=>JSON.stringify(compact(o)) === JSON.stringify(item));
      demand(offer);
      return offer;
    });
    return emit(parsed[name],selected);
  });
}

// Also exercised at the main-thread handoff. Decode every changed function
// from the candidate itself, and recover the parent by expansion.
export function difference(before, after, extend=false) {
  const edits = [];
  for (const name of programs) {
    if (same(before[name],after[name])) continue;
    const input = readModule(before[name]);
    for (const proof of inspect(before[name],after[name],extend)) {
      const fn = decode(input.bodies[proof.index]);
      const local = fn.locals.length;
      const expr = fn.bytes.subarray(proof.at[0],proof.at[0]+proof.width);
      edits.push({name,...proof,local,expression:hex(expr),
        define:hex([proof.kind==='entry' || proof.kind==='lift'?0x21:0x22,...u32(local)]),use:hex([0x20,...u32(local)])});
    }
  }
  demand(edits.length > 0 && edits.length <= 8);
  return edits;
}

export async function replayStep(before, record) {
  demand(record.parent === await identity(before));
  const after = reproduce(each(n=>readModule(before[n])), record.changes);
  const edits = difference(before,after,scopeOf(record.changes));
  demand(await identity(after) === record.id && JSON.stringify(recipe(edits)) === JSON.stringify(record.changes));
  return after;
}

function runCounted(parsed, sample, topology) {
  const pair = each(name => counter(parsed[name]));
  const counted = exercise(pair,topology,workload);
  match(sample,counted);
  return each(name=>operations(counted.exports[name]));
}

function measured(variant, topology, sample, traffic) {
  const result = exercise(variant.compiled, topology, workload);
  match(sample,result);
  const times={boot:norm(result.bootMs),work:norm(result.ms)};
  if (traffic) times.input=traffic.measure(variant.compiled);
  return times;
}

function report(record, base) {
  const clocks=record.typing ? ['boot','work','input'] : ['boot','work'];
  const samples = record.times.map(sequence => Object.fromEntries(clocks.map(name=>
    [name,median(sequence.map(x=>x[name]))])));
  const reasons = [];
  if (record !== base) {
    if (record.bytes >= base.bytes) reasons.push('bytes');
    if (record.steps >= base.steps) reasons.push('steps');
    for (const name of programs)
      if (record.totals[name] > base.totals[name]) reasons.push(name);
    if (record.profile.some(p=>p.gain<0)) reasons.push('expression');
    if (record.typing && record.typing.steps>=base.typing.steps) reasons.push('replies');
    for (const [index,sample] of samples.entries()) {
      for (const clock of clocks) {
        const control = base.samples[index][clock];
        if (sample[clock] > Math.max(control*1.15,control+1)) reasons.push(clock+'-'+index);
      }
    }
  }
  return {...record,samples,reasons};
}

async function describe(pair, sample, topology, parsed) {
  const totals = runCounted(parsed,sample,topology);
  return {id:await identity(pair),bytes:length(pair),totals,steps:sum(Object.values(totals)),times:[[],[]]};
}

// Only disposable computations run here. The same control is the first
// and last sample in every pair. Counted copies are never timed or adopted.
export async function proposals(parent, topology, skipped = [], progress = ()=>{}, task={}) {
  progress('read');
  const {width=0,faults=[],visiting}=task;
  const parsed = each(name=>readModule(parent[name]));
  const compiled = compile(parent);
  const control = exercise(compiled,topology,workload);
  const base = await describe(parent,control,topology,parsed);
  const traffic=width ? pressure(compiled,topology,width) : null;
  if (traffic) base.typing=traffic.describe(parsed);
  const lift=extended(task.search) && task.lift!==false;
  const extend=lift || visiting?.source[2].some(edit=>edit[2]===3)?'lift':
    extended(task.search) || Boolean(visiting?.source[2].some(edit=>edit[2]===2));
  const findings = each(name=>survey(parsed[name],extend));
  const metersByName = each(name=>meters(parsed[name],findings[name].offers));
  const observed = exercise(each(name=>metersByName[name].module),topology,workload);
  match(control,observed);
  const offers = programs.flatMap(name=>metersByName[name].sample(observed.exports[name]).map(row=>({...row,name})));
  if (traffic) traffic.profile(offers,metersByName);
  const inventory = each(name=>({
    functions:findings[name].scanned, instructions:findings[name].instructions,
    sites:metersByName[name].count, offers:findings[name].offers.length,
    moreWork:offers.filter(o=>o.name===name && (o.gain<0 || o.input<0 || o.idle<0)).length
  }));
  const evidence = {schema:'kagiroi.dawn.optimizer.v1', role:'diagnostic_fallback',
    acceptance_eligible:false, release_proof:false, direct_merge:false,
    inventory, workload, started:control.started, memory:control.memories.map(m=>m.length),
    replies:control.replies.length, base, candidates:[],skipped:[],winner:null};
  if (traffic || faults.length || visiting) {
    evidence.schema='kagiroi.dawn.optimizer.v2';
    if (visiting) {
      demand(!traffic && validInvitation(visiting) && visiting.source[0]===base.id &&
        !skipped.includes(visiting.source[1]));
      evidence.visiting=visiting;
    }
    if (traffic) evidence.traffic=traffic.specification;
    if (faults.length) {
      evidence.faults=faults;
      for (const fault of faults) {
        demand(skipped.includes(fault.id));
        evidence.skipped.push(fault.id);
      }
    }
  }
  const pool=offers.filter(x=>permitted(x,faults));
  if (task.observe) {
    demand(traffic && !task.consult && task.advice===undefined);
    task.observe(summarize(base.typing.totals,pool));
  }
  if (task.consult || task.advice!==undefined) {
    demand(traffic && !visiting && !(task.consult && task.advice!==undefined));
    const summary=summarize(base.typing.totals,pool);
    const idea=task.consult ? await task.consult(summary) : task.advice;
    evidence.advice=matchAdvice(idea,summary);
    evidence.schema=evidence.advice.limit?'kagiroi.dawn.optimizer.v4':'kagiroi.dawn.optimizer.v3';
    progress('advice',evidence.advice);
  }
  let ranked;
  if (task.search!==undefined) {
    demand(traffic && !visiting && !evidence.advice && !task.observe);
    progress('breed');
    const result=search(task.search,pool,pricing(parsed),base.id,width,task.prior);
    ranked=result.ranked;
    evidence.schema=lift?'kagiroi.dawn.optimizer.v6':'kagiroi.dawn.optimizer.v5';
    evidence.search={...result.audit,finalist:null};
  }
  progress('build');
  const versions = [{source:parent,compiled,record:base}];
  const smoke = exercise(compiled,topology,7);
  const fourth=visiting?'visitor':evidence.advice?'resident':ranked?'search':null;
  for (const mode of fourth?[...strategy,fourth]:strategy) {
    if (mode==='visitor') {
      // The local contenders always keep their places. When two cities
      // independently discovered identical bytes, measure that entry once.
      if (versions.length!==4 || versions.some(v=>v.record.id===visiting.source[1])) break;
    }
    if ((mode==='resident' || mode==='search') && versions.length!==4) break;
    let candidates = mode==='visitor' ? pool : pool.filter(row=>row.kind==='entry' || row.kind==='block');
    for (let i=0;i<1+skipped.length+strategy.length;i++) {
      const selected = mode==='search' ? ranked[i]?.rows ?? [] :
        mode==='visitor' ? expand(visiting.source[2],candidates) : select(candidates,mode,evidence.advice);
      if (!selected.length) break;
      const changes = recipe(selected);
      const source = each(name=>{
        const edits = selected.filter(o=>o.name === name);
        return edits.length ? emit(parsed[name],edits) : parent[name];
      });
      const id = await identity(source);
      if (mode==='visitor') demand(id===visiting.source[1]);
      if (skipped.includes(id) || versions.some(v=>v.record.id === id)) {
        if (skipped.includes(id)) evidence.skipped.push(id);
        if (mode==='search') continue;
        const first = selected[0];
        candidates = candidates.filter(o=>codeOf(o.name,o) !== codeOf(first.name,first));
        continue;
      }
      const patch = difference(parent,source,extend);
      demand(JSON.stringify(recipe(patch)) === JSON.stringify(changes));
      const compiled = compile(source);
      match(smoke,exercise(compiled,topology,7));
      const layout=each(n=>readModule(source[n]));
      const record = await describe(source,control,topology,layout);
      if (traffic) {
        record.typing=traffic.describe(layout);
        verifyInput(base.typing,record.typing,selected);
      }
      const delta = sum(selected.map(c=>c.gain));
      demand(base.steps-record.steps === delta);
      for (const name of programs) demand(base.totals[name]-record.totals[name] ===
        sum(selected.filter(o=>o.name === name).map(o=>o.gain)));
      if (mode==='search') {
        const {birth,bytes,work,input}=ranked[i];
        demand(base.bytes-record.bytes===bytes && delta===work && base.typing.steps-record.typing.steps===input);
        evidence.search.finalist={rank:i+1,birth,bytes,work,input};
      }
      Object.assign(record,{mode,parent:base.id,changes,patch,delta,
        profile:selected.map(({calls,total,gain,input,idle})=>traffic ?
          {calls,total,gain,input,idle}:{calls,total,gain})});
      versions.push({source,compiled,record});
      break;
    }
  }
  if (versions.length < (evidence.advice || ranked ? 5 : 4)) evidence.stop='insufficient_choices';
  else if (visiting) {
    const found=versions.find(v=>v.record.id===visiting.source[1])?.record;
    demand(found && found.profile.every(p=>p.gain>=0) &&
      JSON.stringify(found.patch.map(selector))===JSON.stringify(visiting.source[2]) &&
      JSON.stringify(costs(base,found))===JSON.stringify(visiting.report));
  }
  return {versions,evidence,control,traffic};
}

export async function race(parent, topology, skipped = [], progress = ()=>{},task={}) {
  const {versions,evidence,control,traffic}=await proposals(parent,topology,skipped,progress,task);
  // A portfolio can decline a whole contest before the timing loop.
  // It cannot remove a control, nominate a winner or supply prior timings.
  if (task.admit && !await task.admit(evidence,versions)) return {deferred:true};
  if (evidence.stop) return {evidence,source:null};
  const {base}=evidence;
  progress('check');
  const orderings = [versions,[...versions].reverse()];
  for (const row of orderings) for (const trial of row) measured(trial,topology,control,traffic);
  for (let i=0;i<5;i++) {
    for (const [order,row] of orderings.entries()) {
      for (const trial of row) trial.record.times[order].push(measured(trial,topology,control,traffic));
    }
    progress('round',i+1);
  }
  Object.assign(base,report(base,base));
  let winner = null, best = 0;
  for (const trial of versions.slice(1)) {
    const record = report(trial.record,base);
    evidence.candidates.push(record);
    if (record.reasons.length) continue;
    // All choices share the same denominator. Reward both actual dynamic
    // savings and bytes in the uncompressed code.
    const score = (traffic?base.typing.steps-record.typing.steps:record.delta) * (base.bytes-record.bytes);
    if (score > best) { best = score; winner = trial; }
  }
  evidence.winner = winner?.record.id ?? null;
  return {evidence,source:winner?.source ?? null};
}
