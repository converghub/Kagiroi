// Count expression visits in disposable copies only. Prepend a stack-neutral
// increment to selected instruction boundaries. Function indices, all prior
// globals, tables, memories and imports retain their exact positions.
import {decode,demand,join,Reader,rewrite,sized,u32} from './code.mjs';

function append(module,id,rows) {
  const old = new Reader(module.sections.get(id).body);
  const n = old.uint();
  return join(u32(n+rows.length),old.bytes.subarray(old.at),...rows);
}

export function meters(module, offers) {
  const offsets = new Map();
  for (const offer of offers) {
    const ids = offsets.get(offer.index) ?? new Set();
    for (const at of offer.at) ids.add(at);
    offsets.set(offer.index,ids);
  }
  const counters = [], exports = [], bodies = new Map(), lookup = new Map();
  const base = new Reader(module.sections.get(6).body).uint();
  const address = (idx,pos)=>idx+'/'+pos;
  for (const [i,set] of offsets) {
    const fn = decode(module.bodies[i]);
    set.add(fn.start);
    const spans = [];
    let previous = 0;
    for (const pos of [...set].sort((a,b)=>a-b)) {
      const id = base+counters.length;
      demand(id < 8192);
      const slot = u32(id);
      const name = '__kgr_visit_'+id;
      counters.push([0x7f,1,0x41,0,0x0b]);
      exports.push(join(sized(new TextEncoder().encode(name)),[3,...slot]));
      spans.push(fn.bytes.subarray(previous,pos),[0x23,...slot,0x41,1,0x6a,0x24,...slot]);
      previous = pos;
      lookup.set(address(i,pos),name);
    }
    lookup.set(address(i,'start'),lookup.get(address(i,fn.start)));
    bodies.set(i,join(...spans,fn.bytes.subarray(previous)));
  }
  const bytes = rewrite(module,bodies,new Map([[6,append(module,6,counters)],[7,append(module,7,exports)]]));
  return {module:new WebAssembly.Module(bytes), count:lookup.size-offsets.size,
    sample(api) {
      return offers.map(offer => {
        const read = pos => {
          const count = api[lookup.get(address(offer.index,pos))].value;
          demand(Number.isInteger(count) && count >= 0 && count < 0x7fffffff);
          return count;
        };
        const calls = read('start');
        const visits = offer.at.map(read);
        const total = visits.reduce((a,b)=>a+b,0);
        const gain = offer.kind !== 'entry' && offer.kind !== 'lift'
          ? (total-visits[0])*(offer.steps-1)-visits[0]
          : total*(offer.steps-1)-calls*(offer.steps+1);
        return {...offer,calls,total,gain};
      });
    }};
}

// A second instrument counts every non-control instruction in each run,
// across the entire module. Calls return normally in every accepted
// exercise. Branches can enter a run only at its first instruction.
// No instruction count here is a CPU-cycle or elapsed-time claim.
export function counter(module) {
  const global = new Reader(module.sections.get(6).body).uint();
  const slot = u32(global);
  const bodies = new Map();
  const name = '__kgr_step_count';
  for (const body of module.bodies) {
    const fn = decode(body);
    const spans = [];
    let previous = 0;
    for (let i=0;i<fn.ops.length;) {
      if (fn.ops[i].op < 0x10) { i++; continue; }
      const start = i;
      const pos = fn.ops[i].start;
      // A positive signed LEB of at most 63 always fits in one byte.
      while (i-start < 63 && i < fn.ops.length && fn.ops[i].op >= 0x10) i++;
      spans.push(fn.bytes.subarray(previous,pos),[0x23,...slot,0x42,i-start,0x7c,0x24,...slot]);
      previous = pos;
    }
    bodies.set(fn.index,join(...spans,fn.bytes.subarray(previous)));
  }
  const bytes = rewrite(module,bodies,new Map([
    [6,append(module,6,[[0x7e,1,0x42,0,0x0b]])],
    [7,append(module,7,[join(sized(new TextEncoder().encode(name)),[3,...slot])])]
  ]));
  return new WebAssembly.Module(bytes);
}

export function operations(api) {
  const n = Number(api.__kgr_step_count.value);
  demand(Number.isSafeInteger(n) && n > 0);
  return n;
}
