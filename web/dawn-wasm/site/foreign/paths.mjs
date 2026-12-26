// Compare only isolated jobs. A route is local to one input in this window.
// Never install a translator or retry an external effect after a failure.
const same=(a,b)=>a.length===b.length && a.every((v,i)=>b[i]===v);
const median=xs=>xs.slice().sort((a,b)=>a-b)[Math.floor(xs.length/2)];

export function pathReport(samples,alternative='jit') {
  const cached=alternative==='cached';
  if (!cached && alternative!=='jit') throw Error('比較方式が異なります。');
  const work=row=>cached?row.cacheHits:row.compiled;
  const first=samples[0];
  if (samples.length!==12 || !first) throw Error('比較記録が不足しています。');
  const stats={interpreter:[[],[]],[alternative]:[[],[]]};
  for (const [i,row] of samples.entries()) {
    const order=(i>>1)%2;
    if (row.mode!==((i%2)^order?alternative:'interpreter')) throw Error('比較順が異なります。');
    if (row.status!==0 || !Array.isArray(row.unsupported) || row.unsupported.length || row.failures!==0 ||
        !Number.isSafeInteger(row.instructions) || row.instructions<1 ||
        !Number.isSafeInteger(work(row)) || work(row)<0 ||
        (cached && (row.instructions!==first.instructions || work(row)>row.instructions ||
          !Number.isSafeInteger(row.apiCalls) || row.apiCalls<1 || row.apiCalls!==first.apiCalls)) ||
        (row.mode==='interpreter' && work(row)) || !Number.isFinite(row.elapsed) || row.elapsed<0 ||
        !(row.stdout instanceof Uint8Array) || !(row.stderr instanceof Uint8Array) ||
        !same(row.stdout,first.stdout) || !same(row.stderr,first.stderr))
      throw Error('実行結果が安定しないため、変換方式を変更しません。');
    stats[row.mode][order].push(row.elapsed);
  }
  const optimized=stats[alternative].map(median), interpreter=stats.interpreter.map(median);
  const faster=(a,b)=>a.every((n,i)=>n<=.95*b[i] && n+.25<=b[i]);
  const converted=samples.filter(row=>row.mode===alternative).every(row=>work(row)>0);
  const choice=converted && faster(optimized,interpreter) ? alternative :
    converted && faster(interpreter,optimized) ? 'interpreter' : null;
  return {[alternative]:optimized,interpreter,converted,choice};
}

export function interpreter(backend) {
  return {...backend,JitHost:class extends backend.JitHost {
    constructor(options) { super({...options,enabled:false}); }
  }};
}

export async function compareELF(service,image,backend,input,progress) {
  // The page reads only the reports above. What runs Linux comes with a run,
  // not with every start of Dawn.
  const {mountProgram,runELF}=await import('./elf.mjs');
  const samples=[];
  const plain=interpreter(backend);
  for (let i=0;i<12;i++) {
    const jit=Boolean((i%2)^((i>>1)%2));
    const mode=jit?'jit':'interpreter';
    progress(i+1,mode);
    const row=await runELF(jit?backend:plain,mountProgram(service,image),input);
    samples.push({...row,mode});
  }
  const report=pathReport(samples);
  const selected=samples.find(row=>row.mode===(report.choice??'jit'));
  const timings=samples.map(({mode,elapsed,instructions,compiled})=>({mode,elapsed,instructions,compiled}));
  return {...selected,report:{...report,timings}};
}
