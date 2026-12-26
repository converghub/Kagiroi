import {assemble,repair} from './recovery-machine.mjs';
import {demand} from './recovery-search.mjs';
import {evolve} from './recovery-method.mjs';
import {openRanker} from './recovery-gpu.mjs';

export function verifiedMachine(result) {
  const last=result.history.findLast(e=>e.accepted);
  demand(last && result.method===last.method && result.code.length===2*last.xors);
  const policy=result.history[last.epoch-2]?.allocator??result.allocation;
  const encoder=assemble(result.code,policy);
  demand(encoder.policy===last.allocator);
  return encoder;
}

// Read one known asset of the booted system. No user paths, code uploads,
// imports, execution or writes to the boot image.
export async function kernelTrial(encoder,record) {
  demand(Number.isInteger(record?.size) && record.size>0 && record.size<=65536 &&
    /^sha256-[a-zA-Z0-9+/]{43}=$/.test(record.integrity));
  const response=await fetch(new URL('../kernel.wasm',import.meta.url),{
    integrity:record.integrity,redirect:'error',mode:'same-origin',credentials:'omit'});
  demand(response.ok);
  const bytes=new Uint8Array(await response.arrayBuffer());
  demand(bytes.length===record.size);
  const restored=repair(encoder,bytes);
  const digest=new Uint8Array(await crypto.subtle.digest('SHA-256',restored));
  demand('sha256-'+btoa(String.fromCharCode(...digest))===record.integrity && WebAssembly.validate(restored));
  return {bytes:bytes.length,lost:11,integrity:record.integrity};
}

export async function study(input,progress=()=>{}) {
  const ranker=input.kernel ? await openRanker() : null;
  try {
    const data=await evolve({...input,ranker,progress});
    const encoder=verifiedMachine(data.result);
    if(input.kernel) {
      data.kernel=await kernelTrial(encoder,input.kernel);
      data.gpu=ranker && {vendor:ranker.vendor,architecture:ranker.architecture};
    }
    return data;
  } finally {ranker?.close();}
}

export async function runStudy(input,signal,progress) {
  signal?.throwIfAborted();
  if(typeof Worker!=='function') return study(input,progress);
  const worker=new Worker(new URL('./recovery-worker.mjs',import.meta.url),{type:'module'});
  let stop,timer;
  try {
    return await new Promise((resolve,reject)=>{
      stop=()=>reject(Error('探索を中止しました。'));
      signal?.addEventListener('abort',stop,{once:true});
      timer=setTimeout(()=>reject(Error('探索が制限時間を超えました。')),30000);
      worker.onerror=()=>reject(Error('復元方法の探索を開始できません。'));
      worker.onmessage=({data})=>{
        if(data.event) progress?.(data.event);
        else if(data.report) resolve(data.report);
        else reject(Error(data.error||'探索結果を読み取れません。'));
      };
      worker.postMessage(input);
    });
  } finally {
    clearTimeout(timer);
    signal?.removeEventListener('abort',stop);
    worker.terminate();
  }
}
