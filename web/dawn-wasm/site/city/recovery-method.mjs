// A search method is a small program, not a stored circuit or an index
// into the candidates. Compile just its live terms into a fresh Wasm scorer.
// The eight parameters are properties of the current problem's seed.
import {problem,finish,demand} from './recovery-search.mjs';
import {proofChecks} from './morning-model.mjs';
import {assemble,repair} from './recovery-machine.mjs';
import * as adopted from './recovery-adopted.mjs';

const founder=Object.freeze([0,1,0,0,0,0,0,0]);
const training=[14,16,18,20,22,24,26,30];
const reserve=[15,19,21,23,25,27,29,31,32];
const trials=4;
export const epochLimit=12;

function compile(rule,encoder) {
  demand(Array.isArray(rule) && rule.length===8 && rule.every(x=>Number.isInteger(x) && Math.abs(x)<=31));
  const body=[0,0x41,0];
  rule.forEach((w,i)=>{
    if(w) body.push(0x20,i,0x41,w&127,0x6c,0x6a);
  });
  body.push(0x0b);
  const bytes=Uint8Array.from([0,97,115,109,1,0,0,0,
    1,13,1,0x60,8,...rule.map(()=>0x7f),1,0x7f,
    3,2,1,0,7,9,1,5,115,99,111,114,101,0,0,10,body.length+2,1,body.length,...body]);
  // For an adopted successor the preceding encoder must reconstruct the
  // exact compiler output. No executable is loaded from storage or the GPU.
  const image=encoder===undefined ? bytes : repair(encoder,bytes);
  const wasm=new WebAssembly.Instance(new WebAssembly.Module(image)).exports;
  return {bytes,score:wasm.score};
}

function offspring(parent,step,round,rejected) {
  const pool=[parent];
  const seen=new Set([...rejected,parent.join(',')]);
  function offer(rule) {
    const key=rule.join(',');
    if(rule.some(Boolean) && rule.every(x=>Math.abs(x)<=31) && !seen.has(key)) {
      seen.add(key);pool.push(rule);
    }
  }
  function mutate(base,amount) {
    for(let i=0;i<8;i++) {
      for(const delta of [-amount,amount,-base[i]]) {
        const child=base.slice();
        child[i]+=delta;
        offer(child);
      }
      for(const dir of [-1,1]) {
        const child=base.slice();
        child[i]+=amount;
        child[(i+1+round%7)%8]+=amount*dir;
        offer(child);
      }
    }
  }
  mutate(parent,step);
  // After a plateau, also explore finer changes. Multiplying all terms
  // preserves the ranking, then a unit edit moves by 1/step in that scale.
  if(step>1) mutate(parent.map(v=>v*step),1);
  return pool;
}

function shortlist(task,score,limit,gpu,offset) {
  const v=task.features, best=[], scores=[];
  for(let j=0,i=0;j<v.length;j+=8,i++) {
    const host=score(v[j],v[j+1],v[j+2],v[j+3],v[j+4],v[j+5],v[j+6],v[j+7]);
    const value=gpu ? gpu[offset+i] : host;
    demand(value===host);
    if(best.length===limit && value<=scores.at(-1)) continue;
    let k=best.length;
    while(k && value>scores[k-1]) k--;
    best.splice(k,0,i);
    scores.splice(k,0,value);
    if(best.length>limit) {best.pop();scores.pop();}
  }
  return best;
}

function attempt(task,indices,cache) {
  let best;
  for(const [place,i] of indices.entries()) {
    if(!cache.has(i)) cache.set(i,finish(task,i));
    const code=cache.get(i);
    if(!best || code.length<best.code.length) best={index:i,code,place:place+1};
  }
  return best;
}

async function compare(tasks,programs,active,ranker,stats) {
  const weights=Int32Array.from(programs.flat());
  const methods=programs.map((p,i)=>i===0?active:compile(p));
  const costs=methods.map(()=>({xors:0,positions:0}));
  for(const task of tasks) {
    const cache=new Map();
    const size=task.candidates.length;
    const scores=ranker ? await ranker.rank(task.features,weights) : null;
    if(ranker) {
      demand(scores instanceof Int32Array && scores.length===methods.length*size);
      stats.dispatches++;
      stats.gpuScores+=scores.length;
    }
    stats.scores+=size*methods.length;
    methods.forEach(({score},j)=>{
      const options=shortlist(task,score,trials,scores,j*size);
      const result=attempt(task,options,cache);
      costs[j].xors+=result.code.length/2;
      costs[j].positions+=result.place;
    });
  }
  return costs;
}
const better=(a,b)=>a.xors<b.xors || (a.xors===b.xors && a.positions<b.positions);
const series=depths=>depths.map(problem);

// Training compares equal search budgets. The reserve graphs cannot choose
// a challenger. They can veto one. The installed graph is kept out of both.
export async function evolve({epochs,allocation,resume=null,ranker=null,progress=()=>{}}) {
  demand(Number.isInteger(epochs) && epochs>0 && epochs<=epochLimit);
  demand(typeof allocation==='string' && /^(0[0-9]){3}$/.test(allocation));
  demand(!resume || (Number.isInteger(resume.epochs) && resume.epochs>0 && resume.epochs<=epochs &&
    proofChecks.sha256String(resume.hash)));
  const stats={dispatches:0,scores:0,gpuScores:0};
  const train=series(training),holdout=series(reserve),task=problem(adopted.depth);
  const history=[],rejected=new Set(),size=task.candidates.length,budget=128;
  let rule=founder,step=1,active=compile(rule),encoder=null;
  let result,hash,layout=allocation;
  const initial=attempt(task,shortlist(task,active.score,budget,null,0),new Map());
  let winner=initial;
  for(let n=0;n<epochs;n++) {
    // Regenerate the entire parent chain on CPU, then advance the restored
    // Wasm program. A receipt from another graph cannot seed a new search.
    const gpu=n<(resume?.epochs??0) ? null : ranker;
    const pool=offspring(rule,step,n,rejected);
    const losses=await compare(train,pool,active,gpu,stats);
    const best=losses.reduce((k,c,i)=>better(c,losses[k])?i:k,0);
    const [before,after=before]=await compare(holdout,best===0?[rule]:[rule,pool[best]],active,null,stats);
    let verdict=best===0?'plateau':'reserve';
    const parent=rule,previous=await proofChecks.evidenceHash(active.bytes);
    if(best!==0 && !better(before,after)) {
      const child=compile(pool[best],encoder);
      const scores=gpu ? await gpu.rank(task.features,Int32Array.from(pool[best])) : null;
      if(gpu) {
        demand(scores instanceof Int32Array && scores.length===size);
        stats.dispatches++;
        stats.gpuScores+=size;
      }
      stats.scores+=size;
      const found=attempt(task,shortlist(task,child.score,budget,scores,0),new Map());
      verdict='installed';
      if(found.code.length<task.plan.code.length && (found.code.length<winner.code.length ||
          (found.code.length===winner.code.length && found.place<=winner.place))) {
        encoder=assemble(found.code,layout);
        layout=encoder.policy;
        verdict='accepted';
        winner=found;
        active=child;
        rule=pool[best];
      }
    }
    const accepted=verdict==='accepted';
    if(!accepted && best!==0) rejected.add(pool[best].join(','));
    const method=await proofChecks.evidenceHash(active.bytes);
    const event={epoch:n+1,step,parent,previous,parentHash:hash??null,proposed:pool[best],child:rule,method,programs:pool.length,
      before:losses[0],after:losses[best],reserveBefore:before,reserveAfter:after,accepted,verdict,
      xors:winner.code.length/2,place:winner.place,allocator:layout};
    history.push(event);
    step=accepted?Math.max(1,step>>1):Math.min(16,step*2);
    result={version:1,source:adopted.source,depth:task.depth,epochs:n+1,history,rule,method,
      size,original:task.plan.code.length/2,budget,initial:initial.code.length/2,allocation,...winner};
    hash=await proofChecks.evidenceHash(JSON.stringify(result));
    if(n+1===resume?.epochs) demand(hash===resume.hash);
    if(n>=(resume?.epochs??0)) progress(event);
  }
  demand(encoder);
  return {result,hash,stats};
}
