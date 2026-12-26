// A gene names one *observed* edit of a function in this parent. Neither
// the archive nor a proposal can supply Wasm bytes. Only finalists enter
// the ordinary expansion, execution and two-order timing test in race.mjs.
import {demand,u32} from './code.mjs';
import {eligible} from './partner.mjs';

export const searches=['weave','expanded','genetic-local','genetic'];
export const extended=method=>method==='expanded' || method==='genetic';
export const genetic=method=>method==='genetic-local' || method==='genetic';
const limit=8, epochs=12, batch=8, capacity=4;
const key=o=>o.index+(o.name==='kernel'?0:65536);
const sum=(xs,f)=>xs.reduce((n,x)=>n+f(x),0);
const best=(a,b)=>b.score-a.score || b.work-a.work || b.input-a.input || b.bytes-a.bytes || a.id-b.id;
const unique=rows=>{
  const seen=new Set();
  return rows.filter(o=>!seen.has(key(o)) && seen.add(key(o)));
};
const canonical=rows=>rows.sort((a,b)=>key(a)-key(b));
const order=[
  (a,b)=>b.input-a.input || b.saved-a.saved || b.gain-a.gain,
  (a,b)=>b.saved-a.saved || b.input-a.input || b.gain-a.gain,
  (a,b)=>b.gain-a.gain || b.input-a.input || b.saved-a.saved
];

// Do not add the body savings blindly. A shorter LEB length on a function
// or its code section changes the objective. Account for the exact layout
// produced by rewrite(), including an originally padded section.
export function pricing(parsed) {
  const layouts=new Map();
  for (const [name,{bodies,sections}] of Object.entries(parsed)) {
    const code=sections.get(10);
    const lengths=bodies.map(b=>b.bytes.length);
    const size=u32(bodies.length).length+sum(lengths,n=>n+u32(n).length);
    layouts.set(name,{lengths,size,original:code.end-code.start});
  }
  return rows=>{
    let saved=0;
    for (const [name,{lengths,size,original}] of layouts) {
      let next=size;
      for (const row of rows) if (row.name===name) {
        const n=lengths[row.index];
        next-=row.saved+u32(n).length-u32(n-row.saved).length;
      }
      if (next!==size) saved+=original-(1+u32(next).length+next);
    }
    return saved;
  };
}

function random(seed) {
  // Deterministic in all three JS engines. Only the parent and synthetic
  // load set the starting state. This is never used for signing.
  let state=seed || 0x9e3779b9;
  return n=>{
    state^=state<<13; state^=state>>>17; state^=state<<5;
    return (state>>>0)%n;
  };
}

// A cell represents a number of kernel edits and a number of captures
// across control flow. Preserve several trade-offs within each cell.
function retain(island,child) {
  const cell=island.cells.get(child.cell) ?? [];
  const covers=(a,b)=>a.input>=b.input && a.bytes>=b.bytes && a.work>=b.work;
  if (cell.some(other=>covers(other,child))) return false;
  const front=cell.filter(other=>!covers(child,other));
  front.push(child);
  if (front.length>capacity) {
    const distance=new Map(front.map(row=>[row,0]));
    for (const axis of ['input','bytes','work']) {
      front.sort((a,b)=>a[axis]-b[axis] || a.id-b.id);
      const range=front.at(-1)[axis]-front[0][axis];
      if (!range) continue;
      distance.set(front[0],Infinity);
      distance.set(front.at(-1),Infinity);
      for (let i=1;i<front.length-1;i++) {
        const gap=front[i+1][axis]-front[i-1][axis];
        distance.set(front[i],distance.get(front[i])+gap/range);
      }
    }
    front.sort((a,b)=>distance.get(b)-distance.get(a) || best(a,b)).pop();
    if (!front.includes(child)) return false;
  }
  island.cells.set(child.cell,front);
  return true;
}

function frontier(ranked) {
  let length=0, max=0;
  for (const row of [...ranked].sort((a,b)=>b.input-a.input || b.bytes-a.bytes)) {
    if (row.bytes>max) { length++; max=row.bytes; }
  }
  return length;
}

export function inherited(previous) {
  const search=previous?.search;
  if (search && genetic(search.method) && previous.winner &&
      previous.candidates.some(c=>c.mode==='search' && c.id===previous.winner))
    return search.next;
  return null;
}

export function checkWeights(weights) {
  demand(Array.isArray(weights) && weights.length===3 &&
    weights.every(x=>Number.isInteger(x) && x>=1 && x<=16));
}

export function search(method,pool,price,parent,width,prior=null) {
  demand(searches.includes(method) && /^[0-9a-f]{64}$/.test(parent));
  demand(Number.isInteger(width) && width>=1 && width<=8);
  const genes=pool.filter(o=>eligible(o) && (extended(method) || o.kind==='entry' || o.kind==='block'));
  const slots=new Map(genes.map((o,i)=>[o,i]));
  const visited=new Map();
  const audit={method,genes:genes.length};
  function evaluate(edits,birth) {
    const rows=canonical(unique(edits).slice(0,limit));
    const code=rows.map(o=>slots.get(o)).join('.');
    if (visited.has(code)) return visited.get(code);
    const input=sum(rows,o=>o.input),work=sum(rows,o=>o.gain),bytes=price(rows);
    const cell=sum(rows,o=>Number(o.name==='kernel'))*9+sum(rows,o=>Number(o.kind==='branch' || o.kind==='lift'));
    const child={rows,id:visited.size,cell,input,bytes,work,score:input*bytes,birth};
    demand(Number.isSafeInteger(child.score) && child.score>0 && Number.isSafeInteger(work));
    visited.set(code,child);
    return child;
  }
  const ready=genes.some(o=>o.input>0);
  if (!genetic(method)) {
    demand(prior===null);
    // Two controls. Fix the high-input sites before filling remaining
    // slots by size across both modules, or apply size to the wider pool.
    const hot=genes.filter(o=>o.input>0).sort(order[0]);
    const compact=[...genes].sort(order[1]);
    const edits=method==='weave'?[...hot,...compact]:compact;
    if (ready && unique(edits).slice(0,limit).some(o=>o.input>0)) evaluate(edits,0);
    return {audit,ranked:[...visited.values()]};
  }
  if (prior!==null) checkWeights(prior);
  const weights=prior ?? [4,4,4];
  const draw=random(Number.parseInt(parent.slice(0,8),16)^width);
  const pick=rows=>rows[draw(rows.length)];
  const attempts=[0,0,0],credits=[0,0,0];
  Object.assign(audit,{prior,epochs:ready?epochs:0,crossovers:0,mutations:0,migrations:0,
    attempts,credits,initial:0});
  const islands=order.map(rank=>{
    const tape=[...genes].sort(rank);
    return {rank,tape,leaders:unique(tape),cells:new Map(),high:0,stale:0};
  });
  const available=island=>[...island.cells.values()].flat();
  const tournament=rows=>[pick(rows),pick(rows),pick(rows)].sort(best)[0];
  const hot=genes.filter(o=>o.input>0).sort(order[0]);
  if (ready) for (const island of islands) {
    const leaders=island.leaders.slice(0,limit*3);
    for (let i=0;i<batch;i++) {
      // Diversify the initial populations. Keep one input site in each
      // individual even when the size leaders have no recorded activity.
      const selected=[pick(hot),...leaders.slice(0,1+i%4)];
      const rest=leaders.slice();
      while (rest.length && unique(selected).length<limit) selected.push(...rest.splice(draw(rest.length),1));
      const founder=evaluate(selected,0);
      retain(island,founder);
      island.high=Math.max(island.high,founder.score);
    }
    audit.initial=Math.max(audit.initial,island.high);
  }

  for (let epoch=1;epoch<=audit.epochs;epoch++) {
    // A stalled population imports a parent from another objective.
    // Snapshot all populations first so island order cannot move a child
    // through two generations in one epoch.
    const snapshots=islands.map(available);
    for (const [i,island] of islands.entries()) {
      const old=island.high;
      for (let j=0;j<batch;j++) {
        const a=tournament(snapshots[i]);
        const migrate=island.stale>=2 && j<batch/2;
        const other=migrate?(i+1+draw(2))%3:i;
        const b=pick(snapshots[other]);
        const fromA=a.rows.filter(()=>draw(2)),fromB=b.rows.filter(()=>draw(2));
        const crossed=unique([...fromA,...fromB,...a.rows,...b.rows]).slice(0,limit);
        if (crossed.some(x=>!a.rows.includes(x)) && crossed.some(x=>!b.rows.includes(x))) {
          audit.crossovers++;
          if (migrate) audit.migrations++;
        }
        let ticket=draw(sum(weights,x=>x));
        const op=weights.findIndex(w=>(ticket-=w)<0);
        attempts[op]++;
        // One random replacement, a directed insertion, or an alternative
        // implementation of the same function. A final hot-site repair
        // keeps the new combination eligible for the input exercise.
        // A one-exchange local search on the island's objective. Compare
        // the strongest missing function to the weakest member, without
        // evicting a stronger edit of that same function elsewhere.
        const weakest=crossed.reduce((i,o,j)=>island.rank(o,crossed[i])>0?j:i,0);
        const pos=op===1?weakest:draw(crossed.length);
        const site=key(crossed[pos]);
        const donor=op===0?pick(genes):op===1?island.leaders.find(o=>!crossed.includes(o)):
          island.tape.find(o=>key(o)===site && o!==crossed[pos]);
        const fresh=donor ?? pick(genes);
        const conflict=crossed.findIndex(o=>key(o)===key(fresh));
        const edits=crossed.slice();
        edits[conflict<0?pos:conflict]=fresh;
        if (!edits.some(o=>o.input>0)) edits.unshift(pick(hot));
        const child=evaluate(edits,epoch);
        const changed=child.rows.length!==crossed.length || child.rows.some(x=>!crossed.includes(x));
        if (changed) audit.mutations++;
        if (retain(island,child) && changed) credits[op]++;
        island.high=Math.max(island.high,child.score);
      }
      island.stale=island.high>old?0:island.stale+1;
    }
  }
  // Refine each island champion in its one-edit neighbourhood. A product
  // of two additive objectives need not be optimized by sorting the edits
  // by their individual products. Try the leading absent allele from each
  // objective in every legal slot. Bound a walk by the number of edits.
  audit.refined=0;
  if (ready) for (const island of islands) {
    let champion=available(island).sort(best)[0];
    for (let step=0;step<limit;step++) {
      let leader=champion;
      for (const {leaders} of islands) {
        const add=leaders.find(o=>!champion.rows.includes(o));
        if (!add) continue;
        const index=champion.rows.findIndex(o=>key(o)===key(add));
        for (let i=0;i<champion.rows.length;i++) {
          if (index!==-1 && index!==i) continue;
          const edits=champion.rows.with(i,add);
          if (!edits.some(o=>o.input>0)) continue;
          const candidate=evaluate(edits,epochs+1);
          if (best(candidate,leader)<0) leader=candidate;
        }
      }
      if (leader===champion) break;
      champion=leader;
      audit.refined++;
    }
  }
  // Only a selected winner can pass these mutation weights to the next
  // search. Smoothing leaves some budget for each operator after failure.
  audit.next=weights.map((w,i)=>Math.round((w+1+15*(credits[i]+1)/(attempts[i]+2))/2));
  const ranked=[...visited.values()].sort(best);
  audit.unique=ranked.length;
  audit.cells=islands.map(i=>i.cells.size);
  audit.frontier=frontier(ranked);
  return {audit,ranked};
}
