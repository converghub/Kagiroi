// A diagnostic portfolio for *disposable* local runs. Only a verified
// replay may enter it. Neither a repeated result nor an audit is a vote.
import assert from 'node:assert/strict';
import {receipt,replay,replayBranches,sha256,hex} from './exploration.mjs';
import {recheck} from '../site/compiler/evidence.mjs';
import {readModule} from '../site/compiler/code.mjs';
import {exercise,match} from '../site/compiler/exercise.mjs';
import {counter,operations} from '../site/compiler/profile.mjs';

const hash = parts=>sha256(JSON.stringify(parts));
const unique = xs=>[...new Set(xs)].sort();
const key = (build,id)=>build+'/'+id;
const controls = new Set(['calls','size','mixed']);
const units = ['kernel','orchestrator'];
const cost = row=>[row.bytes,...units.flatMap(unit=>
  [row.totals[unit],row.typing.totals[unit],row.typing.baseline[unit]])];

// A new experiment ID, prompt or variant name is not new behaviour.
// The measured workload and program providing the starting state matter.
// Launcher/compiler builds can differ: recheck() must first reproduce the
// exact inputs, proposed programs and vote with the current compiler.
function context(event) {
  const {base,traffic,workload,memory,replies,started} = event;
  return hash([base.id,workload,traffic.width,traffic.requests,memory,replies,started,cost(base)]);
}
const mechanisms = row=>unique(row.patch.map(({name,kind})=>name+'/'+kind));
const behavior = row=>hash([mechanisms(row),cost(row)]);

export function portfolio(records) {
  const buckets = new Map(), builds = new Map();
  const all = {reports:records.length,generations:0,proposals:0,unique:0,
    repeated_controls:0,repeated_other:0,without_candidates:0};
  for (const {build,id,events,index:offset=0} of records) {
    let perBuild = builds.get(build);
    if (!perBuild) {
      perBuild = {build,proposals:0,distinct:new Set(),controls:0,other:0};
      builds.set(build,perBuild);
    }
    for (const [index,event] of events.entries()) {
      all.generations++;
      const group = context(event);
      if (!buckets.has(group)) buckets.set(group,{outcomes:new Map(),patterns:new Set(),
        effects:new Set(),reasons:new Set(),origins:[],winners:[],empty:0});
      const bucket = buckets.get(group);
      bucket.origins.push({build,id,index:index+offset});
      if (!event.candidates.length) { bucket.empty++; all.without_candidates++; }
      if (event.winner) bucket.winners.push(event.winner);
      for (const proposal of event.candidates) {
        const standard = controls.has(proposal.mode);
        const stamp = hash([group,event.inventory,proposal.id]);
        perBuild.proposals++;
        if (perBuild.distinct.has(stamp)) perBuild[standard?'controls':'other']++;
        perBuild.distinct.add(stamp);
        all.proposals++;
        if (bucket.outcomes.has(proposal.id)) {
          all[standard?'repeated_controls':'repeated_other']++;
          assert.deepEqual(bucket.outcomes.get(proposal.id),cost(proposal));
        } else {
          bucket.outcomes.set(proposal.id,cost(proposal));
          all.unique++;
        }
        for (const pattern of mechanisms(proposal)) bucket.patterns.add(pattern);
        bucket.effects.add(behavior(proposal));
        for (const why of proposal.reasons) bucket.reasons.add(why);
      }
    }
  }
  const stats = {...all,contexts:buckets.size,builds:[...builds.values()].map(row=>
    ({...row,distinct:row.distinct.size})),sources:records.map(r=>key(r.build,r.id))};
  function screen(event,proposed) {
    const group = context(event);
    const old = buckets.get(group);
    const novel = proposed.filter(c=>!old?.outcomes.has(c.id));
    const fresh = novel.filter(c=>!old?.effects.has(behavior(c)));
    const added = unique(novel.flatMap(mechanisms)).filter(m=>!old?.patterns.has(m));
    // Never substitute an earlier measurement for a mandatory control.
    // Run the whole contest when anything new can be learned. Withhold
    // repetitions before timing and switch tasks, never install a past result.
    const reason = event.stop ? 'no_candidates' :
      !novel.length ? 'same_programs' :
      !fresh.length && !added.length && old.origins.length >= 2 ? 'same_effects' : null;
    return {context:group,reason,proposed:proposed.length,new_programs:novel.length,
      new_effects:fresh.length,new_mechanisms:added,prior_failures:unique(old?.reasons??[]),
      previous:old?.origins??[],winners:unique(old?.winners??[])};
  }
  return {stats,screen};
}

// Index immutable bytes once per invocation. A retired route is visible
// only as a historical reference, never as a parent or a negative result.
async function catalog(pack,ids,read) {
  assert(ids.length <= 256,'narrow the local archive before a portfolio run');
  const data=new Map(), local=new Map(), unverified=[], listed=new Set();
  for (const {id,build} of ids) {
    assert(typeof id==='string' && hex.test(id) && typeof build==='string' && hex.test(build));
    const path=key(build,id);
    assert(!listed.has(path),'duplicate archive namespaces');
    listed.add(path);
    const {text,card,legacy}=await read(id,build);
    const raw={text,card,legacy};
    const row=receipt(id,build,raw,pack.root);
    if (!row) continue;
    const {header,events,retired}=row;
    if (retired) {
      unverified.push({build,id,reason:'retired_signature'});
      continue;
    }
    data.set(path,raw);
    local.set(path,{id,build,events,header});
  }
  const seen=new Set();
  const load=(stamp,source)=>{
    const path=key(source,stamp);
    assert(data.has(path),'missing or retired portfolio ancestor');
    seen.add(path);
    return data.get(path);
  };
  return {local,seen,load,unverified};
}

// Count a shared ancestor once and check every chain at its leaf.
export async function verified(pack,ids,read) {
  const {local,seen,load,unverified}=await catalog(pack,ids,read);
  const referenced=new Set(),junctions=new Set();
  for (const {header,build} of local.values()) {
    if (!header.base) continue;
    const parent=key(header.from??build,header.base);
    if (referenced.has(parent)) junctions.add(parent);
    referenced.add(parent);
  }
  const tips=[...local.values()].filter(({id,build})=>!referenced.has(key(build,id)));
  await replayBranches(pack,tips,load,junctions);
  assert.equal(seen.size,local.size,'unverified portfolio branch');
  const result=portfolio([...local.values()]);
  result.stats.unverified=unverified;
  return result;
}

// The planner never sees these interleavings before it chooses a set
// of proposals. Re-run both ordinary and counted images, compare every
// reply, byte of memory and boot record, and forbid new work in either
// subsystem. These are independent audit inputs, not independent timing.
export function auditMix(topology,versions,width) {
  const checked = [];
  const images = versions.map(({compiled,record,source})=>({
    compiled,id:record.id,
    counted:Object.fromEntries(units.map(n=>[n,counter(readModule(source[n]))]))
  }));
  for (const fanout of [1,2,3,4,5,6,7,8]) {
    if (fanout === width) continue;
    const rounds = 17+fanout*13;
    let parent, reference;
    const counts = [];
    for (const {id,compiled,counted} of images) {
      const result = exercise(compiled,topology,rounds,fanout);
      const metered = exercise(counted,topology,rounds,fanout);
      reference ??= result;
      match(reference,result);
      match(result,metered);
      const steps = units.map(n=>operations(metered.exports[n]));
      parent ??= steps;
      const saved = steps.map((v,i)=>parent[i]-v);
      counts.push({id,steps,saved});
    }
    checked.push({fanout,rounds,counts});
  }
  return {checked,ok:checked.every(row=>row.counts.every(c=>c.saved.every(n=>n>=0)))};
}

// For a new round, the selected ancestry is still replayed in full.
// Siblings have *no* authority. Use their headers only as a lookup index.
// Rebuild the small set of matching contests at the verified parent before
// using them as negative evidence. Stop once the exclusion is proved.
export async function nearby(pack,prior,ids,read,event,proposed) {
  const selected = [];
  const report = ()=>portfolio(selected).screen(event,proposed);
  if (event.stop) return report();
  const pending = [];
  const effects = new Set(proposed.map(behavior));
  const same = new Set(proposed.map(c=>c.id));
  const {local,seen,load}=await catalog(pack,ids,read);
  for (const record of local.values()) {
    const {build,id}=record;
    for (const [index,older] of record.events.entries()) {
      if (older.base.id !== prior.head || context(older)!==context(event)) continue;
      if (!older.candidates.some(c=>effects.has(behavior(c)))) continue;
      pending.push({id,build,index,older,hits:older.candidates.map(c=>c.id)});
    }
  }
  while (pending.length) {
    const gain = row=>row.hits.filter(id=>same.has(id)).length;
    pending.sort((a,b)=>gain(b)-gain(a));
    const {id,build,index,older,hits} = pending.shift();
    // A matching event alone cannot exclude a new trial. First verify
    // its complete signed ancestry, then recheck at the selected parent.
    if (!seen.has(key(build,id))) await replay({...pack,build},id,load);
    await recheck(pack.founder,prior.pair,pack.topology,older,[]);
    selected.push({id,build,index,events:[older]});
    hits.forEach(h=>same.delete(h));
    const verdict = report();
    if (verdict.reason) return verdict;
  }
  return report();
}

// A signed losing branch remains visible. It never supplies a different
// program to the next contest. An empty search may be reopened on upgrade.
export function exhausted(history,upgraded) {
  if (history.length>=16) return 'lineage_limit';
  for (let i=history.length-1;i>=0;i--) {
    const event=history[i];
    if (event.winner) break;
    if (event.candidates.length || event.stop!=='insufficient_choices') return 'rejected_parent';
    if (!upgraded) return 'no_candidates';
  }
  return null;
}
