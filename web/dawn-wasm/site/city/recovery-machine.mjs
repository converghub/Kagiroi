// The only operation in an evolved encoder is XOR on initialized slots.
// Keep tables private, and never call a function supplied by a stored plan.
import {compileLayout,noteCircuit} from './morning-model.mjs';
import * as adopted from './recovery-adopted.mjs';
import {checkCircuit,demand} from './recovery-search.mjs';
import {recoverFrames} from './letters-recovery.mjs';

const programs=new WeakMap();
const unpack=s=>Uint8Array.from(s.match(/../g),v=>parseInt(v,16));

export function assemble(code,previous) {
  demand(typeof previous==='string' && /^(0[0-9]){3}$/.test(previous));
  const plan=noteCircuit(adopted.depth);
  checkCircuit(plan.rows,code);
  demand(code.length<plan.code.length);
  const layout=compileLayout(plan.rows,code,previous);
  demand(layout.peak<=adopted.registers);
  const slots=unpack(layout.slots),outputs=unpack(layout.outputs),order=unpack(layout.order);
  const key=Object.freeze({xors:code.length/2,peak:layout.peak,policy:layout.active});
  programs.set(key,{slots,outputs});
  const forms=Array.from({length:8},(_,i)=>1<<i);
  for(const [i,k] of order.entries()) {
    const [a,b,c]=slots.subarray(i*3,i*3+3);
    demand(forms[a]===code[k*2] && forms[b]===code[k*2+1] && c<key.peak);
    forms[c]=forms[a]^forms[b];
  }
  demand(outputs.every((index,i)=>forms[index]===plan.rows[i]));
  // Pack all 256 inputs into the bits of eight words. Check the destructive
  // allocation against the actual encoder shipped by this generation.
  const columns=Array.from({length:8},(_,i)=>{
    let v=0n;
    for(let b=0;b<256;b++) if(b&(1<<i)) v|=1n<<BigInt(b);
    return v;
  });
  const expected=adopted.encodeColumns(columns);
  demand(encode(key,columns).every((v,i)=>v===expected[i]));
  return key;
}

export function encode(key,columns) {
  demand(programs.has(key) && columns.length===8);
  const {slots,outputs}=programs.get(key);
  const values=columns.slice();
  for(let i=0;i<slots.length;i+=3) values[slots[i+2]]=values[slots[i]]^values[slots[i+1]];
  return Array.from(outputs,k=>values[k]);
}

// Reconstruct a disposable copy with all eight data fragments and three
// parity fragments missing. The source itself is never passed to the solver.
export function repair(key,source) {
  demand(source instanceof Uint8Array && source.length>0 && source.length<=65536);
  const width=Math.ceil(source.length/8);
  const raw=Array.from(source,x=>x.toString(16).padStart(2,'0')).join('').padEnd(width*16,'0');
  const data=Array.from({length:8},(_,i)=>BigInt('0x'+raw.slice(i*2*width,(i+1)*2*width)));
  const parity=key===null ? adopted.encodeColumns(data) : encode(key,data);
  const rows=noteCircuit(adopted.depth).rows;
  const restored=recoverFrames(Array(8).fill(null),rows.slice(3),parity.slice(3),width);
  demand(restored && restored.every((x,i)=>x===(source[i]??0)));
  return restored.slice(0,source.length);
}
