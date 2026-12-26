// A presentation layer for an offline diagnostic. The private physical
// pages and the broker record were checked when the report was exported.
// This reader checks every displayed source link, order and score;
// it has no authority to boot, approve, execute or publish a program.
const proofText = new TextEncoder();
function consistent(value, detail='記録の内容を照合できません。') {
  if (!value) throw Error(detail);
}
const whole=(n,lo=0,hi=Number.MAX_SAFE_INTEGER)=>Number.isSafeInteger(n)&&n>=lo&&n<=hi;
const sha256String=value=>typeof value==='string' && /^[a-f0-9]{64}$/.test(value);
const sameValue=(a,b)=>JSON.stringify(a)===JSON.stringify(b);
async function evidenceHash(text) {
  return Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256',typeof text==='string'?proofText.encode(text):text)),
    b=>b.toString(16).padStart(2,'0')).join('');
}

function morningScore(test,base,site) {
  consistent(test.hz===base.hz && test.total>=test.ticks[0]+test.ticks[1]);
  if (test.rss>base.rss+65536 || 2*test.gap>Math.max(134,3*base.gap)) return 65535;
  return Math.min(65534,Math.max(Math.ceil(test.ticks[site]*1000/base.ticks[site]),
    Math.ceil(test.total*1000/base.total)));
}

function sourceOrder(text) {
  const plan=text.match(/\nkagiroi_transfer_plan:\nmovz x0, #(\d+)\nret\n/);
  if (!plan) { consistent(text.startsWith('// KGLS1 ')); return [0,0]; }
  const order=Number(plan[1]);
  consistent(whole(order,1,65535) && (order&255)<=17 && (order>>8)<=17);
  return [order&255,order>>8];
}

// The browser can check both the assembly and the choices without loading
// any code from the report. A difference is ambiguous if every data bit and
// parity bit that can distinguish it has been lost.
const patterns=Array.from({length:255},(_,i)=>i+1);
const bitCount=[0,...patterns.map(x=>x.toString(2).replaceAll('0','').length)];
const separates=(v,k)=>bitCount[v&k]%2;
const stages=[];
function stage(depth) {
  consistent(whole(depth,0,64));
  while(stages.length<=depth) {
    const prev=stages.at(-1);
    const rows=prev?[...prev.rows,prev.next]:[];
    const losses=patterns.map(d=>[d,rows.filter(k=>separates(d,k)).length]);
    const eligible=rows.length<8 ? losses.filter(([,lost])=>!lost):losses;
    const weights=eligible.map(([d,lost])=>bitCount[d]+lost);
    const peers=eligible.filter((_,i)=>weights[i]===Math.min(...weights)).map(([d])=>d);
    const problem=peers[0];
    const options=patterns.filter(k=>separates(problem,k)).map(k=>[k,peers.filter(d=>separates(d,k)).length]);
    options.sort(([a,x],[b,y])=>y-x || bitCount[a]-bitCount[b] || a-b);
    const solved=patterns.filter(m=>!losses.some(([d,n])=>!n && (m&d)===d)).length;
    let joint=0;
    if (rows.length>8) {
      const before=prev.rows;
      for (const d of patterns) {
        const available=before.filter(k=>!separates(d,k));
        if (!patterns.some(m=>(m&d)===m && !separates(m,prev.next) &&
            !available.some(k=>separates(m,k)))) joint++;
      }
    }
    stages.push({rows,problem,next:options[0][0],solved,joint});
  }
  return stages[depth];
}

const hasCircuit = source=>source.startsWith('// KGLS3 ') || allocated(source);
const lanes=Array.from({length:8},(_,i)=>1<<i);
const byte=n=>n.toString(16).padStart(2,'0');

// The third implementation reconstructs the guest schedules from the
// required linear forms, never by evaluating text imported in a letter.
function schedule(rows,method) {
  const known=new Set(lanes), output=[];
  const join=(a,b)=>{
    const id=a^b;
    consistent(known.has(a) && known.has(b) && id>0);
    if(!known.has(id)){
      known.add(id);
      output.push(Math.min(a,b),Math.max(a,b));
    }
    return id;
  };
  if(method<2) {
    const walk=method?[...lanes].reverse():lanes;
    for(const goal of rows) {
      let at=[...known].sort((a,b)=>bitCount[a^goal]-bitCount[b^goal] || a-b)[0];
      for(const bit of walk) if((at^goal)&bit) at=join(at,bit);
      consistent(at===goal);
    }
  } else {
    const groups=rows.map(mask=>lanes.filter(bit=>bit&mask));
    for(;;) {
      const freq=new Map();
      for(const group of groups) for(const a of group) for(const b of group) if(a<b) {
        const key=(a<<8)|b;
        freq.set(key,(freq.get(key)??0)+1);
      }
      if(!freq.size) break;
      const [[key]]=[...freq].sort(([a,na],[b,nb])=>nb-na || a-b);
      const a=key>>8,b=key&255, result=join(a,b);
      for(const g of groups) if(g.includes(a) && g.includes(b)) {
        g.splice(g.indexOf(a),1);
        g.splice(g.indexOf(b),1);
        g.push(result);
      }
    }
  }
  consistent(rows.every(r=>known.has(r)));
  return output;
}

function recoveryCircuit(depth) {
  consistent(whole(depth,8,32));
  const model=stage(depth);
  if(model.codec) return model.codec;
  const {rows}=model;
  const direct=rows.reduce((total,row)=>total+bitCount[row]-1,0);
  const programs=[0,1,2].map(i=>schedule(rows,i));
  const alternatives=programs.map(p=>p.length/2);
  const selected=alternatives.indexOf(Math.min(...alternatives));
  consistent(alternatives[selected]<direct);
  const code=programs[selected];
  const values=new Uint8Array(256);
  const distances=patterns.map(delta=>{
    for(const bit of lanes) values[bit]=Number(Boolean(bit&delta));
    for(let i=0;i<code.length;i+=2){
      const a=code[i],b=code[i+1];
      values[a^b]=values[a]^values[b];
    }
    consistent(rows.every(row=>values[row]===separates(row,delta)));
    return bitCount[delta]+rows.reduce((n,k)=>n+values[k],0);
  });
  const line='// circuit '+[direct,...alternatives,selected,code.map(byte).join('')].join(' ');
  model.codec={direct,alternatives,selected,code,distances,line};
  return model.codec;
}

// A priority program controls the next search. Rebuild the eligible
// programs and all destructive writes from the unscheduled circuit.
const allocated=text=>text.startsWith('// KGLS4 ');
function rulePair(text) {
  if (!allocated(text)) return null;
  const rules=text.match(/^\/\/ layout ([0-9a-f]{6}) ([0-9a-f]{6}) /m);
  consistent(rules);
  return rules.slice(1);
}
export function compileLayout(rows,code,previous) {
  const inherited=previous.match(/../g).map(k=>parseInt(k,16));
  const head=inherited.filter(Boolean);
  consistent(head.length===new Set(head).size && inherited.every((v,i)=>v<=9 && (!v || head[i]===v)));
  const policies=new Map();
  const add=order=>{
    const policy=order.slice(0,3);
    policies.set(policy.map(byte).join('').padEnd(6,'0'),policy);
  };
  add(head);add([]);
  for(let k=1;k<=9;k++){
    const tail=head.filter(t=>t!==k);
    add([k,...tail]);
    if(tail.length) add([tail[0],k,...tail.slice(1)]);
  }
  const gates=[];
  const height=new Uint16Array(256);
  for(let i=0;i<code.length;i+=2) gates.push([code[i],code[i+1]]);
  for(const [a,b] of gates.toReversed()){
    for(const r of [a,b]) height[r]=Math.max(height[r],1+height[a^b]);
  }
  function trial(policy) {
    const uses=new Uint16Array(256);
    for(const r of code) uses[r]++;
    const slots=[], order=[], values=lanes.slice();
    const pending=new Set(gates.keys());
    let area=0;
    while(pending.size) {
      const releases=r=>Number(!rows.includes(r) && uses[r]===1);
      let best,chosen;
      for(const index of pending) {
        const [a,b]=gates[index],id=a^b;
        if(!values.includes(a) || !values.includes(b)) continue;
        const scores=[0,releases(a)+releases(b),Number(!rows.includes(id)),Number(rows.includes(id)),
          height[id],uses[id],-uses[a]-uses[b],index,bitCount[a&b],-bitCount[id]];
        const rank=policy.map(rule=>scores[rule]);
        // Iteration order breaks a tie in favour of the original compiler.
        const first=best?.findIndex((value,i)=>value!==rank[i]);
        if(!best || first>=0 && rank[first]>best[first]) {
          best=rank;chosen=index;
        }
      }
      consistent(pending.delete(chosen));
      const pair=gates[chosen];
      order.push(chosen);
      slots.push(...pair.map(name=>values.indexOf(name)));
      for(const r of pair) {
        if(--uses[r]===0 && !rows.includes(r)) values[values.indexOf(r)]=0;
      }
      const dest=values.includes(0)?values.indexOf(0):values.length;
      values[dest]=pair[0]^pair[1];slots.push(dest);
      area+=values.filter(Boolean).length;
    }
    const outputs=rows.map(row=>values.indexOf(row));
    consistent(!outputs.includes(-1) && values.length<=64);
    return {peak:values.length,area,order:order.map(byte).join(''),slots:slots.map(byte).join(''),
      outputs:outputs.map(byte).join('')};
  }
  let winner,active,inCost,plain;
  for(const [key,policy] of policies) {
    const plan=trial(policy);
    if(key===previous) inCost=[plan.peak,plan.area];
    if(key==='000000') plain=[plan.peak,plan.area];
    if(!winner || plan.peak<winner.peak || plan.peak===winner.peak && plan.area<winner.area) {
      winner=plan;active=key;
    }
  }
  return {previous,active,programs:policies.size,inherited:inCost,original:plain,...winner};
}
function actualLayout(text) {
  const depth=rowCount(text);
  return compileLayout(stage(depth).rows,recoveryCircuit(depth).code,rulePair(text)[0]);
}
function layoutLine(plan) {
  return '// layout '+[plan.previous,plan.active,plan.programs,plan.peak,plan.area,
    plan.order,plan.slots,plan.outputs].join(' ');
}

// A portable plan is a finite selection. Rebuild it independently on each
// device and never give an importer a reference to a cached schedule.
export function noteCircuit(depth) {
  const {rows,joint}=stage(depth);
  const {direct,code,distances}=recoveryCircuit(depth);
  return Object.freeze({depth,direct,joint,minimum:Math.min(...distances),
    rows:Object.freeze([...rows]),code:Object.freeze([...code])});
}

async function checkSynthesis(event,prior) {
  const {synthesis:s,program}=event;
  const depth=rowCount(program), {problem,next}=stage(rowCount(prior));
  consistent(hasCircuit(program) && depth===rowCount(prior)+1 && prior.startsWith('// KGLS')
    && !prior.startsWith('// KGLS1 ') && sameValue(sourceOrder(program),sourceOrder(prior))
    && sameValue(hint(program),hint(prior)));
  const {direct,alternatives,selected,code,distances}=recoveryCircuit(depth);
  consistent(!allocated(prior) || allocated(program));
  if(allocated(program)) {
    const expected=actualLayout(program);
    consistent(hasCircuit(prior) && expected.previous===(rulePair(prior)?.[1]??'000000')
      && s?.allocation && Object.keys(s.allocation).length===Object.keys(expected).length
      && Object.entries(expected).every(([k,v])=>sameValue(v,s.allocation[k])));
  } else consistent(s && !('allocation' in s));
  consistent(s && Object.keys(s).length===(allocated(program)?11:10) && s.problem===problem && s.added===next && s.equations===depth
    && s.direct===direct && sameValue(s.alternatives,alternatives) && s.selected===selected
    && s.used_parent===hasCircuit(prior) && s.minimum===Math.min(...distances)
    && s.circuit===await evidenceHash(Uint8Array.from(code))
    && s.distances===await evidenceHash(Uint8Array.from(distances)),'復元式と改善の記録が一致しません。');
}

const rowCount=text=>text.match(/^\/\/ xor /gm)?.length??0;
function hint(text) {
  const match=text.match(/\n\/\/ search (\d+) (\d)\n/);
  return match?[Number(match[1]),Number(match[2])]:[0,0];
}
function matchesRecovery(run,source) {
  const {solved,joint}=stage(rowCount(source));
  consistent(run.recovered===solved && run.joint===joint);
}
async function validateProgram(text,digest,n,parent,fault=false) {
  consistent(typeof text==='string' && text.length<=4000 && await evidenceHash(text)===digest);
  const [header]=text.split('\n');
  consistent(/^\/\/ KGLS[1234] [a-f0-9]{64} [a-f0-9]{16}$/.test(header)
    && (!parent || header.split(' ')[2]===parent));
  const modern=!header.startsWith('// KGLS1'),order=sourceOrder(text);
  const {rows}=stage(rowCount(text));
  consistent(modern ? rows.length>=1 : rows.length<=8);
  const body=[0xd2800000+32*n,0xd65f03c0];
  const lines=[header,'kagiroi_body_version:','movz x0, #'+n,'ret','kagiroi_count_read:'];
  if (rows.length<2 || fault) {
    lines.push('movz x2, #'+Number(fault));body.push(0xd2800002+32*Number(fault));
  }
  lines.push('add x0, x0, x1');body.push(0x8b010000);
  if (!rows.length || fault) { lines.push('add x0, x0, x2');body.push(0x8b020000); }
  lines.push('ret');body.push(0xd65f03c0);
  while (body.length<6) { lines.push('nop');body.push(0xd503201f); }
  if (modern) {
    const [center,step]=hint(text), op=order[0]+order[1]*256;
    consistent(whole(center,1,17) && order.includes(center) && whole(step,1,6));
    lines.push('kagiroi_transfer_plan:','movz x0, #'+op,'ret','// search '+center+' '+step);
    body.push(0xd2800000+32*op,0xd65f03c0);
  }
  for(const row of rows) lines.push('// xor '+row.toString(16).padStart(2,'0'));
  if(hasCircuit(text)) lines.push(recoveryCircuit(rows.length).line);
  if(allocated(text)) lines.push(layoutLine(actualLayout(text)));
  const bytes=body.flatMap(x=>[0,8,16,24].map(i=>(x>>>i)&255));
  lines.push('// object '+bytes.map(x=>x.toString(16).padStart(2,'0')).join(''),'');
  consistent(text===lines.join('\n'));
  return order;
}

const settings=Array.from({length:17},(_,i)=>i+1);
function untouched(order,mask) {
  return [0,1].map(s=>settings.filter(n=>order[s]!==n && !(mask[s] & 1<<n)));
}
function expectedOrder(event,source,excluded) {
  const {site,runs}=event;
  const cost=runs[0].ticks;
  const order=sourceOrder(source), options=untouched(order,excluded);
  const sites=[0,1].filter(s=>options[s].length>=3);
  sites.sort((a,b)=>Number(!order[b])-Number(!order[a]) || cost[b]-cost[a]);
  consistent(site===sites[0]);
  let [center,step]=hint(source);
  if (!center) { center=Math.max(5,Math.min(14,23-Math.clz32(cost[site])));step=4; }
  const values=[center,17,center-step,center+step,...settings];
  const sequence=[...new Set(values)].filter(k=>options[site].includes(k));
  if ('advice' in event) {
    const card=event.advice;
    consistent(card && card.schema==='kagiroi.transfer.advice.v1' && Object.keys(card).length===4
      && card.parent===runs[0].source && Array.isArray(card.participants)
      && whole(card.participants.length,1,5) && whole(card.choice,0,card.participants.length-1));
    const actors=new Set();
    for (const participant of card.participants) {
      const {actor,exponent}=participant;
      consistent(Object.keys(participant).length===2 && !actors.has(actor)
        && ['human','muse','claude','codex','local'].includes(actor)
        && sites.some(s=>options[s].includes(exponent)));
      actors.add(actor);
    }
    const k=card.participants[card.choice].exponent;
    if (sequence.indexOf(k)>=2) sequence[2]=k;
    const index=sequence.slice(0,3).indexOf(k);
    consistent(event.adviceIndex===(index<0?null:index));
  }
  return {sequence:sequence.slice(0,3),step:Math.ceil(step/2)};
}

// Rebuild StorageOS journal occupancy from the request order, including
// the save that can rotate the journal in the middle of a recovery.
// Every race participant branches from the same parent volume.
function storageStep(run,parent) {
  const media=run.media;
  const fits=(n,f)=>100+n*144+f*96<=65536;
  if (!media) {
    consistent(parent===null && !('media' in run));
    return null;
  }
  const {generation,records,files,writes,rotations}=media;
  const stop=['panic','stall'].includes(run.task);
  const study=['measure','observe'].includes(run.task);
  const repair=run.task==='repair';
  const expected=run.task==='boot'?4:stop?9:repair?8:7;
  consistent(Object.keys(media).length===5 && whole(generation,writes+1) && writes===expected
    && whole(files,1) && whole(records,files,generation) && fits(records,files) && fits(files+1,files)
    && Array.isArray(rotations));
  const plan=study && !run.branch;
  const additions=run.task==='boot'?[]:stop?[3,6]:repair?[3,5]:
    plan && parent?.files===files?[]:[study?4:3];
  let tx=generation-writes, count=parent?.records??tx, live=files-additions.length;
  consistent(whole(live,1) && fits(count,live) && (!parent ||
    parent.generation===tx && parent.files===live));
  let at=0;
  for (let step=1;step<=writes;step++) {
    tx++;
    if (additions.includes(step)) live++;
    if (fits(count+1,live)) count++;
    else {
      const row=rotations[at++];
      consistent(row && Object.keys(row).length===4 && row.generation===tx && row.files===live
        && row.previous===count && row.records===live+1);
      count=live+1;
    }
  }
  consistent(count===records && at===rotations.length);
  return media;
}

function checkStandby(d) {
  const peer=d.standby;
  consistent(['panic','stall'].includes(d.task) && peer && Object.keys(peer).length===13);
  const n=d.cold,target=d.transitions[0].generation;
  const line=to=>('storage evolve '+n+' '+to+' u').length+17;
  const intro=line(n)+line(target)+1+'echo kagiroi 000000 1'.length;
  consistent(peer.protected===72 && peer.protected===d.replayed && peer.concurrent===12
    && peer.mirrored===intro+peer.protected+peer.concurrent+line(n)
    && whole(peer.handoff_ns) && whole(peer.first_input_ns,peer.handoff_ns)
    && whole(peer.edit_ns,peer.first_input_ns) && whole(peer.saved_ns,peer.edit_ns)
    && whole(peer.ahead_ns,1) && whole(peer.frames,3) && peer.blinks===0
    && whole(peer.gap,1) && whole(peer.maxGap,peer.gap) && Array.isArray(peer.advancing)
    && peer.advancing.length===3 && peer.advancing.every(x=>whole(x,2)));
}

function checkRun(d,seen) {
  consistent(typeof d.id==='string' && /^[a-f0-9]{16}$/.test(d.id) && !seen.has(d.id)
    && [d.source,d.proof,d.check].every(sha256String) && whole(d.cold,1,65535)
    && whole(d.active,1,65535) && whole(d.first,1) && whole(d.ready,d.first+1)
    && whole(d.rss,1) && whole(d.recovered,0,255) && whole(d.joint,0,255));
  seen.add(d.id);
  if ('standby' in d) checkStandby(d);
  if (d.task==='boot') {
    consistent(d.cold===d.active && !d.transitions);
    return;
  }
  consistent(whole(d.frames,2) && d.blinks===0 && whole(d.processes,2) && whole(d.gap,1)
    && whole(d.maxGap,d.gap) && whole(d.rollbacks,0,1) && Array.isArray(d.transitions)
    && d.transitions.at(-1)?.generation===d.active
    && d.transitions.filter(t=>t.recovered).length===d.rollbacks);
  for (const t of d.transitions)
    consistent(whole(t.generation,1,65535) && typeof t.recovered==='boolean'
      && (whole(t.microseconds,1) || whole(t.restoreUs,1)));
  if (['observe','measure'].includes(d.task)) {
    consistent(whole(d.branch,0,3) && whole(d.hz,1,2**32-1) && whole(d.total,1,2**42)
      && Array.isArray(d.ticks) && d.ticks.length===2 && d.ticks.every(x=>whole(x,1,2**32-1))
      && d.total>=d.ticks[0]+d.ticks[1] && d.rollbacks===0 && d.transitions.length===1
      && Math.abs(d.transitions[0].microseconds-d.total*1e6/d.hz)<=1);
    consistent(Array.isArray(d.offsets) && d.offsets.length===5
      && d.offsets.every((v,i)=>whole(v,i?d.offsets[i-1]:0,d.total))
      && d.offsets[1]-d.offsets[0]===d.ticks[0] && d.offsets[4]-d.offsets[3]===d.ticks[1]);
  }
}

async function checkRound(event,source,digest,excluded,high) {
  const {runs,site,offers,winner,scores,parent,generation}=event;
  const won=winner!==null;
  consistent(whole(site,0,1) && Array.isArray(offers) && offers.length===3 && new Set(offers).size===3
    && whole(event.problem,1,255) && (winner===null || whole(winner,0,2))
    && runs.length===(won?11:9) && runs[0].task==='observe'
    && runs[0].source===digest && runs[0].cold===parent
    && sameValue(runs[0].order,sourceOrder(source)) && Array.isArray(event.excluded)
    && event.excluded.length===2 && event.excluded.every(n=>whole(n,0,262142) && !(n&1)));
  const a=runs.slice(1,5), b=runs.slice(5,9).reverse();
  const reference=runs[0].active;
  consistent(reference===high+2 && runs[0].branch===0 && sameValue(event.excluded,excluded)
    && event.problem===stage(rowCount(source)).problem);
  matchesRecovery(runs[0],source);
  const {sequence,step}=expectedOrder(event,source,excluded);
  for (const group of [a,b]) for (const [i,d] of group.entries()) {
    consistent(d.task==='measure' && d.branch===i && d.hz===runs[0].hz && d.active===reference
      && d.cold===(i ? reference-1:parent) && d.active>d.cold);
  }
  const selected=[];
  const values=new Set();
  for (let i=0;i<=3;i++) {
    const A=a[i], B=b[i];
    consistent(A.source===B.source && sameValue(A.order,B.order)
      && A.joint===B.joint && A.recovered===B.recovered);
    if (!i) {
      consistent(A.source===digest && sameValue(A.order,runs[0].order));
      matchesRecovery(A,source);
      continue;
    }
    const order=await validateProgram(offers[i-1],A.source,A.cold,digest);
    consistent(rulePair(offers[i-1])?.[0]===rulePair(source)?.[1]);
    consistent(hasCircuit(offers[i-1])===hasCircuit(source) && sameValue(A.order,order) && order[site]!==runs[0].order[site]
      && !(event.excluded[site] & (1<<order[site]))
      && order[1-site]===runs[0].order[1-site] && !values.has(order[site]));
    consistent(order[site]===sequence[i-1] && sameValue(hint(offers[i-1]),[order[site],step])
      && rowCount(offers[i-1])===rowCount(source)+1
      && offers[i-1].split('\n')[0]===offers[0].split('\n')[0]);
    values.add(order[site]);
    matchesRecovery(A,offers[i-1]);
    excluded[site]|=1<<order[site];
    const pair=[morningScore(A,a[0],site),morningScore(B,b[0],site)];
    consistent(sameValue(pair,scores[i-1]));
    if (Math.max(...pair)<=950) selected.push([pair[0]+pair[1],Math.max(...pair),i-1]);
  }
  selected.sort((a,b)=>a[0]-b[0] || a[1]-b[1] || a[2]-b[2]);
  consistent(scores.length===3 && (selected[0]?.[2]??null)===winner,'候補の採否と計測値が一致しません。');
  if (won) {
    consistent(event.program===offers[winner] && event.source===a[winner+1].source
      && generation===reference-1 && runs[9].task==='adopt' && runs[9].rollbacks===0
      && runs[9].transitions.length===1
      && runs[9].cold===parent && runs[9].active===generation && runs[9].source===event.source
      && runs[9].recovered===a[winner+1].recovered && runs[9].joint===a[winner+1].joint);
  } else consistent(!('program' in event));
}

export async function checkMorning(envelope) {
  consistent(typeof envelope?.content==='string' && envelope.content.length<=1024*1024
    && sha256String(envelope.digest) && await evidenceHash(envelope.content)===envelope.digest,
    '報告ファイルが変わっています。');
  const {history=[],...latest}=JSON.parse(envelope.content);
  consistent(Array.isArray(history) && history.length<32);
  const periods=[...history,latest], owners=new Set(), seen=new Set(), selectors=new Set();
  const data={...latest,report:[]};
  const {generation,initial,initialDigest,initialExcluded,initialHigh}=periods[0];
  Object.assign(data,{generation,initial,initialDigest,initialExcluded,initialHigh});
  let prior=null;
  const inventions=[], origins=[];
  for (const [i,span] of periods.entries()) {
    consistent(!('history' in span) && !selectors.has(span.selected));
    selectors.add(span.selected);
    if (prior) {
      const last=data.report.at(-1);
      consistent(span.build===periods[i-1].build+1 && span.inherited?.selector===periods[i-1].selected
        && span.inherited.archive===last.archive && span.inherited.image===last.kernel
        && span.initialDigest===last.source && span.generation===last.generation
        && span.initialHigh===prior.high && sameValue(span.initialExcluded,prior.excluded)
        && span.report[0].date>=last.date,'親世代と今回の記録がつながりません。');
    } else consistent(!('inherited' in span));
    prior=await verifyPeriod(span,seen,owners);
    for (const invention of prior.editions) inventions.push({...invention,index:invention.index+data.report.length});
    for (const event of span.report) {origins.push(i);data.report.push(event);}
  }
  let medium=null;
  for (const {runs} of data.report) {
    for (const run of runs) {
      const next=storageStep(run,medium);
      if (!['observe','measure'].includes(run.task)) medium=next;
    }
  }
  return {data,id:envelope.digest,inventions:inventions.reverse(),boots:seen.size,
    excluded:prior.excluded,high:prior.high,periods,origins};
}

const calendarDate=s=>{
  if (typeof s!=='string' || !/^\d{4}-\d\d-\d\d$/.test(s)) return false;
  const t=Date.parse(s+'T00:00:00Z');
  return Number.isFinite(t) && new Date(t).toISOString().startsWith(s);
};

async function verifyPeriod(data,seen,owners) {
  consistent(data.schema==='kagiroi.dawn.morning.v2' && data.role==='diagnostic_fallback'
    && data.acceptance_eligible===false && data.release_proof===false && data.direct_merge===false
    && whole(data.build,1,32)
    && [data.upstream,data.selected,data.initialDigest].every(sha256String)
    && whole(data.files,1) && whole(data.changes) && whole(data.generation,1,65535)
    && Array.isArray(data.report) && data.report[0]?.action==='boot');
  consistent(whole(data.initialHigh,data.generation,65534)
    && Array.isArray(data.initialExcluded) && data.initialExcluded.length===2
    && data.initialExcluded.every(n=>whole(n,0,262142) && !(n&1)));
  const excluded=data.initialExcluded.slice();
  let high=data.initialHigh;
  let source=data.initial,digest=data.initialDigest,prior=data.generation,at='';
  await validateProgram(source,digest,prior);
  const editions=[];
  for (const [index,event] of data.report.entries()) {
    const {action,date,took,parent,generation,runs,program}=event;
    consistent(['boot','repair','round','panic','stall','learn'].includes(action)
      && calendarDate(date) && date>=at && whole(took,0,31*86400000)
      && parent===prior && whole(generation,prior,65535) && Array.isArray(runs)
      && [event.owner,event.kernel,event.archive,event.source].every(sha256String) && !owners.has(event.owner));
    at=date; owners.add(event.owner);
    consistent(('advice' in event)===('adviceIndex' in event)
      && (!('advice' in event) || (action==='round' && !event.exhausted))
      && (!('exhausted' in event) || (action==='round' && event.exhausted===true))
      && ('synthesis' in event)===(action==='learn')
      && ('patch' in event)===('program' in event));
    for (const run of runs) checkRun(run,seen);
    if (action==='round') {
      if (event.exhausted===true) consistent(runs.length===0 && !program &&
        untouched(sourceOrder(source),excluded).every(set=>set.length<3));
      else {
        await checkRound(event,source,digest,excluded,high);
        high++;
      }
    } else if (action==='boot') {
      consistent(runs.length===1 && !program);
    } else if (action==='learn') {
      const live=runs[0];
      high++;
      consistent(generation===high && runs.length===2 && live.task==='learn' && live.cold===parent
        && live.active===generation && live.source===event.source && live.transitions.length===1
        && live.rollbacks===0 && whole(live.transitions[0].microseconds,1) && typeof program==='string');
      await checkSynthesis(event,source);
    } else if (action==='repair') {
      const d=runs[0];
      if (Object.hasOwn(event,'background')) {
        const receipt=event.background;
        consistent(whole(receipt?.before,1) && receipt.before===receipt.after && receipt.check===d.check);
      }
      consistent(runs.length===2 && d.task==='repair' && d.cold===parent && d.active===generation
        && d.source===event.source && d.rollbacks===1 && d.transitions.length===3
        && sameValue(d.transitions.map(t=>t.generation),[generation-1,parent,generation])
        && d.transitions[1].recovered && d.transitions.every(t=>whole(t.microseconds,1))
        && whole(event.expected,1) && event.observed===event.expected+1
        && typeof event.failed==='string' && event.failed.includes('\nmovz x2, #1\n')
        && typeof program==='string' && !program.includes('\nmovz x2, #1\n'));
      high+=2;
      consistent(sameValue(rulePair(program),rulePair(source)) && sameValue(rulePair(event.failed),rulePair(source)));
      consistent(hasCircuit(program)===hasCircuit(source) && hasCircuit(event.failed)===hasCircuit(source)
        && generation===high && sameValue(sourceOrder(program),sourceOrder(source))
        && sameValue(hint(program),hint(source)) && rowCount(program)===rowCount(source)
        && sameValue(sourceOrder(event.failed),sourceOrder(source)) && sameValue(hint(event.failed),hint(source))
        && rowCount(event.failed)===rowCount(source));
      await validateProgram(event.failed,await evidenceHash(event.failed),generation-1,digest,true);
    } else {
      consistent(runs.length===2 && runs[0].task===action && runs[0].rollbacks===1
        && runs[0].cold===parent && runs[0].active===parent && whole(runs[0].replayed,1)
        && runs[0].transitions.length===2 && runs[0].transitions[0].generation===high+1
        && runs[0].transitions[1].recovered && whole(runs[0].transitions[1].restoreUs,1)
        && runs[0].source===digest && !program);
      high++;
      matchesRecovery(runs[0],source);
    }
    if (program!==undefined) {
      consistent(generation>prior && sha256String(event.patch) && event.source!==digest);
      await validateProgram(program,event.source,generation,digest);
      editions.push({kind:action==='learn'?'codec':action==='repair'?'repair':event.site?'backup':'receipt',
        generation,id:event.source,index});
    } else consistent(prior===generation && digest===event.source);
    if (!(action==='round' && program===undefined)) {
      const cold=runs.at(-1);
      matchesRecovery(cold,program??source);
      consistent(cold.task==='boot' && cold.cold===generation && cold.source===event.source
        && (!program || cold.recovered===runs.at(-2).recovered && cold.joint===runs.at(-2).joint));
    }
    prior=generation;source=program??source;digest=event.source;
  }
  return {editions,excluded,high};
}

export function morningTotals(events) {
  const trials=events.filter(item=>item.action==='round' && !item.exhausted);
  const installed=trials.filter(item=>item.program);
  const repairs=events.filter(item=>item.action==='repair');
  const runs=events.flatMap(item=>item.runs);
  return {attempts:trials.length*3, adopted:installed.length, rejected:trials.length*3-installed.length,
    repairs:repairs.length,restored:runs.reduce((n,d)=>n+(d.rollbacks||0),0),
    boots:runs.length, frames:runs.reduce((n,d)=>n+(d.frames||0),0)};
}

export const proofChecks=Object.freeze({evidenceHash,consistent,whole,sha256String,sameValue});
