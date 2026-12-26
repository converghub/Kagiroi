// A value is an eight-bit linear form. A candidate chooses extra two-input
// sums. The first layer must contain a perfect matching: the output 0xff
// needs eight inputs at depth three, so none of those pairs can overlap.
import {noteCircuit} from './morning-model.mjs';

const lanes=Array.from({length:8},(_,i)=>1<<i);
const masks=Array.from({length:256},(_,i)=>i);
const bits=masks.map(x=>x.toString(2).split('1').length-1);
const pairs=masks.filter(x=>bits[x]===2);
const maxExtra=4;
export function demand(value) {
  if(!value) throw Error('復元回路の探索結果が一致しません。');
}

function matching(remaining,prefix,visit) {
  if(!remaining) return visit(prefix);
  const a=remaining&-remaining;
  for(const b of lanes) if(b>a && (remaining&b)) matching(remaining^a^b,[...prefix,a|b],visit);
}

// Describe each starting point before spending a search slot on completing
// its program. "free" includes all requested outputs reachable in two steps.
function describe(goals,first) {
  const reach=new Uint8Array(256), free=new Uint8Array(256);
  for(const a of first) {
    free[a]=1;
    for(const b of first) if(a!==b) reach[a^b]=1;
  }
  const have=first.slice();
  for(const v of goals) if(!free[v] && reach[v]) {free[v]=1;have.push(v);}
  const overlap=new Uint8Array(256);
  let missing=0, hard=0, alternatives=0, shared=0, most=0, ready=0;
  for(const t of goals) {
    if(free[t]) {ready++;continue;}
    if(have.some(a=>free[a^t])) continue;
    missing++;
    let single=0;
    for(const a of have) {
      const other=t^a;
      if(reach[other] && bits[other]>2) {
        single++;
        const uses=++overlap[other];
        if(uses>most) most=uses;
        shared+=uses-1;
      }
    }
    alternatives+=single;
    if(!single) {
      hard++;
      let ok=false;
      for(let v=1;v<256;v++) {
        if(reach[v] && reach[v^t] && bits[v]>2 && bits[v^t]>2) {ok=true;break;}
      }
      if(!ok) return null;
    }
  }
  return [first.length, ready, missing, hard, alternatives, shared, most, missing*most];
}

export function problem(depth) {
  const plan=noteCircuit(depth);
  const goals=[...new Set(plan.rows.filter(v=>bits[v]>1))];
  demand(goals.includes(255));
  const fixed=goals.filter(x=>bits[x]===2);
  const options=pairs.filter(x=>!fixed.includes(x));
  const seeds=new Map();
  function add(extra,begin) {
    const key=extra.slice().sort((a,b)=>a-b);
    seeds.set(key.join(','),key);
    if(extra.length===maxExtra) return;
    for(let i=begin;i<options.length;i++) {
      if(!extra.includes(options[i])) add([...extra,options[i]],i+1);
    }
  }
  matching(255,[],group=>add(group.filter(a=>!fixed.includes(a)),0));
  const candidates=[],features=[];
  for(const seed of seeds.values()) {
    const first=[...lanes,...fixed,...seed];
    const row=describe(goals,first);
    if(row) {features.push(...row);candidates.push(seed);}
  }
  demand(candidates.length>0 && candidates.length<=32768);
  return {depth,goals,fixed,candidates,features:Int32Array.from(features),plan};
}

function join(forms,goal) {
  for(const x of forms) if(forms.has(x^goal)) return [x,x^goal];
}

// Cover missing outputs with shared intermediate forms, using only the
// first two layers as operands. No source bytes are accepted from a device.
export function finish(task,index) {
  const {plan,goals,fixed,candidates}=task;
  const first=new Set([...lanes,...fixed,...candidates[index]]);
  const second=new Set(first), have=new Set(first);
  for(const x of first) for(const y of first) if(x!==y && bits[x^y]>2) second.add(x^y);
  for(const g of goals) if(second.has(g)) have.add(g);
  const missing=goals.filter(g=>!have.has(g) && !join(have,g));
  while(missing.length) {
    let best=0,score=0;
    for(const x of second) if(!have.has(x)) {
      let gain=0;
      for(const t of missing) {
        if(have.has(t^x)) gain+=64;
        else if(second.has(t^x)) gain++;
      }
      if(gain>score) {score=gain;best=x;}
    }
    demand(best);
    have.add(best);
    for(let i=missing.length-1;i>=0;i--) if(join(have,missing[i])) missing.splice(i,1);
  }
  const code=[];
  function emit(operands,targets) {
    for(const v of targets) if(!operands.has(v)) {
      const [x,y]=join(operands,v);
      code.push(Math.min(x,y),Math.max(x,y));
    }
  }
  emit(new Set(lanes),first);
  emit(first,have);
  emit(have,goals);
  // Drop intermediates whose consumers disappeared in a later round.
  const needed=new Set(plan.rows), compact=[];
  for(let i=code.length-2;i>=0;i-=2) {
    const a=code[i], b=code[i+1];
    if(needed.has(a^b)) {compact.unshift(a,b);needed.add(a);needed.add(b);}
  }
  return compact;
}

export function checkCircuit(rows,code) {
  demand(Array.isArray(code) && code.length>0 && code.length<=128 && code.length%2===0);
  const levels=new Map(lanes.map(v=>[v,0]));
  for(let i=0;i<code.length;i+=2) {
    const a=code[i],b=code[i+1];
    demand(a<b && levels.has(a) && levels.has(b) && !levels.has(a^b));
    const d=1+Math.max(levels.get(a),levels.get(b));
    demand(d<=3);
    levels.set(a^b,d);
  }
  demand(rows.every(v=>levels.has(v)));
  for(const input of masks) {
    const table=new Uint8Array(256);
    for(const v of lanes) table[v]=Number(!!(v&input));
    for(let i=0;i<code.length;i+=2) table[code[i]^code[i+1]]=table[code[i]]^table[code[i+1]];
    demand(rows.every(v=>table[v]===bits[v&input]%2));
  }
}
