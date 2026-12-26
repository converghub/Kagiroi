// Project only the last approved comparison into a transportable claim.
// The four digests identify public modules. Paths, task names, inputs, the
// updater's bytes and any authority to install a program stay on this device.
import { requireCard, transferHint } from './letters-wire.mjs';
import { availableModules } from './updater-pool.mjs';
import { resolveOffer } from './update-links.mjs';
import { matchingWidth } from './updater-builder.mjs';

const scope=new URL('../',import.meta.url).pathname;
const checked=(ok)=>requireCard(ok,'元の提案から派生した設定を採用し、初めての4課題で再検証してください。');
const same=(a,b)=>JSON.stringify(a)===JSON.stringify(b);
const micros=n=>Math.round(1000*n);

function paired(row, tasks, generate) {
  // Do not derive success from a stored verdict alone. In particular,
  // a recovered single failure in a round is not twelve successes.
  const budget=row.budget;
  checked(budget.scope==='per_attempt' && budget.samples===6 && budget.rounds===2 &&
    budget.ms===6000 && budget.requests===32 && budget.bytes===4194304 && budget.maxConcurrent===4);
  checked(row.cases.length===4 && row.rounds.length===2 &&
    same(tasks,row.cases.map(c=>c.digest)));
  const order=generate?['base','before','after']:['before','after'];
  checked(same(row.rounds[0].order,order) && same(row.rounds[1].order,order.reverse()));
  for (const side of ['before','after']) {
    const total=row[side];
    checked(total.solved===4 && total.total===4 && total.interventions===0 && total.patches===0);
    for (const entry of row.cases) {
      const samples=entry.attempts[side];
      checked(samples.length===12 && samples.every(item=>item.solved===1 &&
        Number.isFinite(item.ms) && item.ms>=0 && item.ms<=budget.ms &&
        Number.isSafeInteger(item.requests) && item.requests>0 && item.requests<=budget.requests &&
        Number.isSafeInteger(item.bytes) && item.bytes>0 && item.bytes<=budget.bytes));
      const children=entry.children[side];
      checked(children.length===(generate?12:0) &&
        children.every(hash=>typeof hash==='string' && /^[a-f0-9]{64}$/.test(hash)));
    }
    for (const round of row.rounds) {
      const times=round[side+'Samples'];
      checked(times.length===6 && times.every(n=>Number.isFinite(n) && n>=0) &&
        round[side]===micros(times.reduce((a,b)=>a+b,0))/1000);
    }
    checked(micros(total.totalMs)===row.rounds.reduce((n,r)=>n+micros(r[side]),0));
  }
  return row.rounds.map(r=>[micros(r.before),micros(r.after)]);
}

export async function projectReturn(build,source,branch,manifest,state) {
  checked(scope.split('/').at(-2)===build && source?.kind==='offer' && source.hint &&
    branch?.kind==='offer' && branch.origin?.letter===source.digest && branch.hint);
  const {active,previous,training,history,used}=state;
  checked(state.pending===false && state.evaluating===null && !state.proposal &&
    state.approvedAt>0 && active.source==='peer' && active.effect_class==='web_module_delivery' &&
    active.authorization_mode==='explicit_owner_approval' && active.scope===scope &&
    active.rollback_posture==='restore_previous_on_failure');
  const row=history.at(-1);
  checked(row.rolledBack===false && row.source==='peer' &&
    row.role==='diagnostic_fallback' && row.release_proof===false && row.acceptance_eligible===false &&
    row.generation===state.comparison && row.generation===active.generation &&
    row.hash===active.hash && row.previous===previous.generation &&
    row.parent===previous.hash && row.parent===active.parent &&
    training.selected===row.hash && training.parent===row.parent &&
    training.candidates.filter(x=>x.source==='peer' && x.hash===row.hash && x.complete===true).length===1);
  for (const reference of [training.from,active.from,row.from]) resolveOffer([branch],reference,active.plan);
  checked(same(transferHint(previous.plan),source.hint) && row.width===active.width &&
    await matchingWidth(previous.plan,previous.hash)===previous.width &&
    await matchingWidth(active.plan,active.hash)===active.width);
  const parents=history.filter(r=>r.generation===row.previous);
  checked(parents.length===1 && parents[0].rolledBack===false && parents[0].hash===row.parent &&
    parents[0].width===previous.width && history.filter(r=>r.generation===row.generation).length===1);
  const tasks=row.cases.map(c=>c.digest);
  checked(tasks.length===4 && new Set(tasks).size===4 && used.length===new Set(used).size &&
    same(tasks,used.slice(-4)) && history.slice(0,-1).every(r=>r.cases.every(c=>!tasks.includes(c.digest))));
  const pool=new Map(availableModules(manifest,used.slice(0,-4)).map(([name,item])=>[name,item.integrity]));
  checked([row,row.delivery].every(r=>r.cases.every(c=>pool.get(c.name)===c.digest)));
  return {branch:branch.digest,previous:row.previous,generation:row.generation,
    parent:row.parent,result:row.hash,tasks,
    generate:paired(row,tasks,true),deliver:paired(row.delivery,tasks,false)};
}
