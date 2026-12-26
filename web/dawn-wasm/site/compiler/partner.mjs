// A resident suggests how to rank expressions. No message carries executable
// edits or work data. Cold reconstruction has no access to the consultation.
import {demand} from './code.mjs';

const targets=['kernel','orchestrator'];
const fields=targets.flatMap(n=>[n,n+'Sites',n+'Gain']);
const shape=(obj,keys)=>obj && typeof obj==='object' && !Array.isArray(obj) &&
  Object.keys(obj).length===keys.length && keys.every(k=>Object.hasOwn(obj,k));
export const focus={kernel:'カーネル',orchestrator:'OrchestratorOS',both:'両方'};
export const priority={input:'入力の応答',space:'容量',balance:'応答と容量'};
const valid=plan=>Object.hasOwn(focus,plan.focus) && typeof plan.focus==='string' &&
  Object.hasOwn(priority,plan.priority) && typeof plan.priority==='string';
export const engines={mlx:'Ollama MLX',dflash2:'Ollama DFlash2',strata:'Strata',omlx:'oMLX'};
export const onDevice=request=>request==='apple' || request==='qwen4';
export const partnerName=p=>p.actor==='apple'?'シオとコハク':p.actor==='qwen4'?'Qwen4':
  p.actor==='participant'?'共同研究者':'あなた';
export const label=p=>(p.actor==='qwen4'?'Qwen4-35B-A3B（'+engines[p.engine]+'）':partnerName(p))+
  'の案　'+focus[p.focus]+(p.limit?'で最大'+p.limit+'か所':'')+' ・ '+priority[p.priority];
export const eligible=row=>row.gain>=0 && !(row.idle<0 || row.input<0);

export function summarize(totals,offers) {
  const sample={};
  for (const name of targets) {
    const pool=offers.filter(o=>o.name===name && eligible(o));
    sample[name]=totals[name];
    sample[name+'Sites']=pool.length;
    sample[name+'Gain']=pool.reduce((best,row)=>Math.max(best,row.input),0);
  }
  demand(validSample(sample));
  return sample;
}

export function validSample(sample) {
  return Boolean(shape(sample,fields) && fields.every(k=>Number.isSafeInteger(sample[k]) &&
      sample[k]>=0 && sample[k]<=(k.endsWith('Sites')?1e6:1e9)) &&
    targets.some(n=>sample[n+'Sites']>0) && targets.some(n=>sample[n]>0) &&
    targets.every(n=>sample[n+'Gain']<=sample[n] && (sample[n+'Sites'] || !sample[n+'Gain'])));
}

// Arithmetic is part of the independent replay, not a model decision.
export function focusFor({kernelGain:k,orchestratorGain:o}) {
  return k===o?'both':k>o?'kernel':'orchestrator';
}

export function validateAdvice(idea,totals) {
  const keys=['actor','focus','priority','observation'];
  if (idea?.actor==='qwen4') {
    demand(typeof idea.engine==='string' && Object.hasOwn(engines,idea.engine));
    keys.push('engine');
  }
  // A local participant chooses an experiment, with no assertion of account identity.
  const participant=idea?.actor==='participant';
  // v3 receipts predate the variable budget and replay at exactly seven.
  if (participant || (idea?.actor==='qwen4' && Object.hasOwn(idea,'limit'))) {
    demand([3,5,7].includes(idea.limit) && validSample(idea.observation) &&
      idea.focus===focusFor(idea.observation));
    keys.push('limit');
  }
  demand(shape(idea,keys) && (participant || onDevice(idea.actor) || idea.actor==='human') &&
    valid(idea) && validSample(idea.observation) && targets.every(n=>idea.observation[n]===totals[n]));
}

export function matchAdvice(idea,sample) {
  validateAdvice(idea,sample);
  demand(fields.every(k=>idea.observation[k]===sample[k]));
  return {actor:idea.actor,focus:idea.focus,priority:idea.priority,observation:sample,
    ...(idea.actor==='qwen4'?{engine:idea.engine}:{}),
    ...(Object.hasOwn(idea,'limit')?{limit:idea.limit}:{})};
}

export function matchesRequest(idea,request) {
  if (onDevice(request)) return idea?.actor===request;
  if (!request) return idea===undefined;
  return idea?.actor==='human' && request===idea.focus+'-'+idea.priority;
}

export async function ask(request,observation,location,send=fetch) {
  demand(validSample(observation));
  if (!onDevice(request)) {
    const [focus,priority]=request.split('-');
    const idea=matchAdvice({actor:'human',focus,priority,observation},observation);
    demand(matchesRequest(idea,request));
    return idea;
  }
  const address=new URL(location.origin);
  demand(address.protocol==='http:' && address.hostname==='127.0.0.1' && address.port);
  const qwen=request==='qwen4';
  const resource='/__kagiroi_local__/residents/compiler'+(qwen?'/qwen4':'');
  const response=await send(new URL(resource,address),{
    method:'POST', mode:'same-origin', redirect:'error', credentials:'omit',cache:'no-store',
    // Preserve Origin on a same-origin POST even on WebKit. Never send the path.
    referrerPolicy:'origin', headers:{'Content-Type':'application/json','X-Kagiroi-Consult':qwen?'qwen4-v2':'compiler-v1'},
    body:JSON.stringify(observation),signal:AbortSignal.timeout(48000)
  });
  demand(response.ok && response.headers.get('Content-Type')==='application/json' &&
    /^[1-9]\d{0,3}$/.test(response.headers.get('Content-Length')) &&
    Number(response.headers.get('Content-Length'))<=4096);
  const answer=await response.json();
  demand(shape(answer,qwen?['focus','priority','observation','engine','limit']:['focus','priority','observation']));
  return matchAdvice({actor:request,...answer},observation);
}

// Keep the service and workload guards used by all other contestants.
// Prioritize the chosen unit, then the other one. The final tie breaker
// and uniqueness are shared with the three ordinary strategies.
export function preferred(plan,order,smaller) {
  const rank=plan.priority==='input'?order:plan.priority==='space'?smaller:
    (a,b)=>b.saved*b.input-a.saved*a.input || order(a,b);
  return (a,b)=>Number(b.name===plan.focus)-Number(a.name===plan.focus) || rank(a,b);
}
