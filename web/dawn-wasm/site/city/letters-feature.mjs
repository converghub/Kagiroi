import { featureEnvelope, issueFeature, requireCard } from './letters-wire.mjs';
import { generate, instructions, seed, trial } from './letters-recovery.mjs';

const mismatch='この往復の送り主か親の復元手順が一致しません。';
const replay='すでに受け取ったか撤回された記録です。';
const changed='復元手順が変わりました。もう一度確認してください。';

// The public probe is reproducible locally. Its signature does not establish
// who ran it, where, or whether the other city is still using this version.
export async function verifyFeature(token,build) {
  const event=await featureEnvelope(token,build);
  const {program,reports}=event;
  let generated=seed;
  for (const row of instructions(program)) {
    generated=generate(generated);
    requireCard(instructions(generated).at(-1)===row,mismatch);
  }
  for (const [i,report] of reports.entries()) {
    const value=i===reports.length-1 ? program : program.slice(0,-2);
    const replay=await trial(build,value,report.challenge);
    requireCard(JSON.stringify(report)===JSON.stringify(replay),'欠損試験と復帰結果を再現できません。');
  }
  return event;
}

export function featureState(id) {
  return {id,latest:new Map(),runs:new Set(),head:null,own:null,peer:null,retired:false,outgoing:null};
}

// At most one active exchange. Only a local withdrawal uninstalls the local
// program. A peer withdrawal invalidates further derivation and re-export.
export function rememberFeature(state,event,token) {
  const {id,seq,kind,parent,program,reports,origin}=event;
  const local=id===state.id;
  const previous=state.latest.get(id);
  const last=previous?.seq ?? 0;
  requireCard(seq>last && (!local || seq===last+1),replay);
  for (const r of reports) requireCard(!state.runs.has(r.challenge),replay);
  if (kind==='withdraw') {
    const target=local?state.own:state.peer;
    // A withdrawal can overtake the sender's next file. Tie it to the
    // original proposal and the only possible alternating successor.
    if (!target) requireCard(!local && seq>1 && (seq>last+1 ||
      (previous.kind!=='withdraw' && parent===previous.digest && origin===previous.origin &&
        program===previous.program)),mismatch);
    else {
      const exact=seq===target.seq+1 && parent===target.digest && program===target.program;
      const overtook=!local && seq===target.seq+2 && state.head===state.own &&
        parent!==target.digest && program.slice(0,-2)===state.own.program;
      requireCard(target.id===id && origin===target.origin && (exact || overtook),mismatch);
    }
    if (local) {
      state.head=state.own=state.peer=null;
      state.retired=false;
      state.outgoing=token;
    } else if (target) {
      state.retired=true;
      state.outgoing=null;
    }
  } else {
    const {head,peer}=state;
    requireCard(!state.retired,mismatch);
    if (kind==='proposal') requireCard(!head && !state.own && !peer,mismatch);
    else {
      requireCard(head && head.digest===parent && head.id!==id &&
        head.origin===origin && (head.id===state.id)!==local && head.program===program.slice(0,-2),mismatch);
      const prior=local?state.own:peer;
      if (prior) requireCard(prior.id===id && seq===prior.seq+1,mismatch);
      else requireCard(head.kind==='proposal',mismatch);
      requireCard(reports[0].after===head.reports.at(-1).after &&
        reports[0].after===reports[1].before,mismatch);
    }
    state.head=event;
    if (local) { state.own=event; state.outgoing=token; }
    else state.peer=event;
  }
  state.latest.set(id,event);
  for (const r of reports) state.runs.add(r.challenge);
}

export function featureView(state) {
  const {own,peer,head,retired,outgoing}=state;
  return {own,peer,retired,outgoing,canAdvance:!retired && (!head ||
    (head===peer && instructions(head.program).length<8))};
}

// Approval is for one exact head. The observer and the generator each
// challenge the inherited program; no remote test can stand in for ours.
export async function changeFeature(state,owner,pair,action,input,expected) {
  const entries=[];
  async function add(token,local) {
    const event=await verifyFeature(token,owner.build);
    requireCard((event.id===owner.id)===local,'自分の街の復元手順は受け取れません。');
    rememberFeature(state,event,token);
    entries.push({event,token});
    return event;
  }
  if (input!==null) {
    const event=await add(input,false);
    if (action==='preview') return event;
    requireCard(event.digest===expected,changed);
    if (action==='record') {
      requireCard(event.kind==='result' || event.kind==='withdraw' ||
        (event.kind==='extension' && instructions(event.program).length===8),mismatch);
      return entries;
    }
    requireCard(action==='advance' && event.kind!=='withdraw',mismatch);
  }
  requireCard(pair && owner.id===state.id,'先に自分の街の署名鍵を用意してください。');
  const seq=(state.latest.get(owner.id)?.seq ?? 0)+1;
  if (action==='withdraw') {
    const target=state.own;
    requireCard(target && target.digest===expected,changed);
    await add(await issueFeature(owner,pair.privateKey,seq,'withdraw',target.digest,target.program,[],target.origin),true);
  } else {
    const {head}=state;
    requireCard(action==='advance' && featureView(state).canAdvance &&
      (head?.digest ?? null)===expected,changed);
    const inherited=head?.program ?? seed;
    const proposed=generate(inherited);
    const reports=[];
    if (head) reports.push(await trial(owner.build,inherited));
    reports.push(await trial(owner.build,proposed));
    const kind=!head?'proposal':head.kind==='extension'?'result':'extension';
    await add(await issueFeature(owner,pair.privateKey,seq,kind,expected,proposed,reports,head?.origin ?? null),true);
  }
  return entries;
}
