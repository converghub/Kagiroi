// No scene, preference or letter is a grant. Documents remain readable
// through their own immutable recipe even if the active plan is removed.
import { checkMorning,noteCircuit,proofChecks } from './morning-model.mjs';
import * as adopted from './recovery-adopted.mjs';
import { morningEdition } from './morning-edition.mjs';
import { openCircuit,requireCard,tokenLimit } from './letters-wire.mjs';
import { circuitReceipt } from './recovery-note.mjs';

export const planKey='kagiroi.dawn.note-circuit.v1';
let original;
export async function bundledPlan() {
  original??=checkMorning(morningEdition).then(async record=>{
    const latest=record.data.report.findLast(e=>e.action==='learn');
    requireCard(latest && latest.source===adopted.source && latest.generation===adopted.generation
      && latest.synthesis.circuit===adopted.circuit && latest.synthesis.equations===adopted.depth
      && latest.synthesis.allocation?.peak===adopted.registers);
    const choice=await guestPlan(latest);
    return Object.freeze({...choice,allocation:latest.synthesis.allocation.active});
  });
  return original;
}

// An external report is an untrusted selector. Only an independently
// reconstructible, checked recipe is eligible for an explicit choice.
export async function guestPlan(event) {
  requireCard(event?.action==='learn');
  const plan=noteCircuit(event.synthesis.equations);
  const receipt=await circuitReceipt(plan.depth);
  const circuit=await proofChecks.evidenceHash(Uint8Array.from(plan.code));
  requireCard(event.synthesis.circuit===circuit && event.synthesis.minimum===plan.minimum &&
    event.runs.at(-1).task==='boot' && event.runs.at(-1).joint===plan.joint &&
    event.runs.at(-1).recovered===receipt.evidence[0]);
  return Object.freeze({plan,serialized:JSON.stringify(['local',plan.depth,circuit]),generation:event.generation});
}

export async function letterPlan(token,build) {
  const city=await openCircuit(token,build);
  return Object.freeze({plan:noteCircuit(city.depth),serialized:JSON.stringify(['signed',token]),city});
}

export async function readPlan(value,build,signal) {
  if(value===null) return bundledPlan();
  requireCard(typeof value==='string' && value.length>0 && value.length<=tokenLimit+JSON.stringify(['signed','']).length);
  const fields=JSON.parse(value);
  requireCard(Array.isArray(fields) && JSON.stringify(fields)===value);
  if(fields[0]==='search-v1') {
    // Store only a selector and commitment. Rebuilding on CPU deliberately
    // still works after GPU removal or on a different hardware backend.
    const [,bundle,epochs,hash]=fields;
    requireCard(fields.length===4 && proofChecks.sha256String(build) && bundle===build &&
      proofChecks.sha256String(hash) && Number.isInteger(epochs) && epochs>0);
    const {runStudy,verifiedMachine}=await import('./recovery-study.mjs');
    const {plan,allocation}=await bundledPlan();
    const resume={epochs,hash};
    const {result}=await runStudy({epochs,allocation,resume},signal);
    const machine=verifiedMachine(result);
    return Object.freeze({plan,allocation,serialized:value,machine,method:result,resume});
  }
  if(fields[0]==='signed') {
    requireCard(fields.length===2);
    return letterPlan(fields[1],build);
  }
  requireCard(fields.length===3 && fields[0]==='local');
  const plan=noteCircuit(fields[1]);
  requireCard(fields[2]===await proofChecks.evidenceHash(Uint8Array.from(plan.code)));
  await circuitReceipt(plan.depth);
  return Object.freeze({plan,serialized:value});
}

export async function readPlanFile(file,build) {
  requireCard(file.size>0 && file.size<=tokenLimit,'復元手順の便りは'+tokenLimit/1024+' KiBまでです。');
  const raw=await file.arrayBuffer();
  requireCard(raw.byteLength===file.size);
  const token=new TextDecoder('utf-8',{fatal:true,ignoreBOM:true}).decode(raw);
  return letterPlan(token,build);
}
