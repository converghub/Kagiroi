// Check the proof against both programs, independently of search order,
// scoring, selected offsets and code emission. The only admissible change
// is a single fresh local per edited function. Expand all uses and require
// the complete original instruction stream, including all immediates.
import {decode, demand, I32, I64, join, readModule, same, withLocals} from './code.mjs';
import {checkCodeChange} from '../runtime-variant.mjs';

function term(body, begin, end) {
  const reads = new Set();
  let depth = 0;
  const ops = body.ops.filter(o=>o.start >= begin && o.end <= end);
  demand(ops.length >= 1 && ops.length <= 24 && ops[0].start === begin && ops.at(-1).end === end);
  for (const {op,index} of ops) {
    if (op === 0x20) {
      demand([I32,I64].includes(body.locals[index]));
      reads.add(index);
      depth++;
    } else if (op === 0x41 || op === 0x42) depth++;
    else if ([0x45,0x50,0x67,0x68,0x69,0x79,0x7a,0x7b,0xa7,0xac,0xad,
              0xc0,0xc1,0xc2,0xc3,0xc4].includes(op)) demand(depth >= 1);
    else {
      const integer = op >= 0x46 && op <= 0x5a || op >= 0x6a && op <= 0x8a;
      const canTrap = op >= 0x6d && op <= 0x70 || op >= 0x7f && op <= 0x82;
      demand(depth >= 2 && integer && !canTrap);
      depth--;
    }
  }
  demand(depth === 1);
  return {reads,steps:ops.length};
}

function prove(original, candidate, extend) {
  const a = decode(original), b = decode(candidate);
  const slot = a.locals.length, type = b.locals[slot];
  demand([I32,I64].includes(type) && b.locals.length === slot+1 &&
    same(withLocals(a,[type]),b.bytes.subarray(0,b.start)));
  const uses = b.ops.filter(o=>o.op >= 0x20 && o.op <= 0x22 && o.index === slot);
  const [initial,...gets] = uses;
  demand(gets.length >= 1 && gets.every(o=>o.op === 0x20));
  const setup = initial.op === 0x21;
  demand(setup ? gets.length>=2 : initial.op===0x22);

  // The insertion point of the tee is recovered from the first difference
  // in the decoded instructions. Derive the expression length from exact
  // byte accounting rather than trusting any offsets sent by a worker.
  const cut = initial.start - b.start + a.start;
  const total = a.bytes.length-a.start - (b.bytes.length-b.start) +
    uses.reduce((sum,o)=>sum+o.end-o.start,0);
  // A separate definition replaces N expressions with a single copy
  // and N gets. A tee only replaces the later N expressions.
  const width = total/(gets.length-Number(setup));
  demand(Number.isInteger(width) && width > 2 && width <= 264 && initial.start-width >= b.start);
  const expression = b.bytes.subarray(initial.start-width,initial.start);
  const pieces = [], at = [];
  let pos = initial.end, cursor = a.start;
  const point=cut-width;
  const lifted=setup && point!==a.start;
  if (lifted) {
    demand(extend==='lift' && point>a.start);
    pieces.push(b.bytes.subarray(b.start,initial.start-width));
    cursor=point;
  } else if (!setup) {
    pieces.push(b.bytes.subarray(b.start,initial.start));
    cursor = cut;
    at.push(cut-width);
  }
  for (const use of gets) {
    const prefix = b.bytes.subarray(pos,use.start);
    pieces.push(prefix,expression);
    cursor += prefix.length;
    at.push(cursor);
    cursor += width;
    pos = use.end;
  }
  pieces.push(b.bytes.subarray(pos));
  demand(at.length > 1 && same(join(...pieces),a.bytes.subarray(a.start)));
  // Each replacement must start and end on actual instruction boundaries.
  const starts = new Set(a.ops.map(o=>o.start));
  demand(at.every(p=>starts.has(p) && starts.has(p+width)));
  const {reads,steps} = term(a,at[0],at[0]+width);
  let depth = 0, crossesLoop = false;
  let kind = lifted ? 'lift' : setup ? 'entry' : 'block';
  let assigned=false;
  for (const {op,index,start,end} of a.ops) {
    if (lifted && start<point) {
      demand(op>0x0f && end<=point);
      if (end===point) assigned=(op===0x21 || op===0x22) && reads.has(index);
      continue;
    }
    if (!setup && (start < at[0] || start >= at.at(-1)+width)) continue;
    if (op === 0x21 || op === 0x22) demand(!reads.has(index));
    if (setup || op > 0x0f) continue;
    demand(extend);
    kind = 'branch';
    // Wasm branches target enclosing ends or loop headers. A jump past
    // the tee to a get would have to leave the tee's own scope or switch
    // arms at depth zero. Count from that point in the original bytes,
    // independently of the searcher's scope stack.
    if (op >= 2 && op <= 4) depth++;
    if (op === 3) crossesLoop = true;
    if (op === 5) demand(depth > 0);
    if (op === 0x0b) demand(--depth >= 0);
  }
  // The tail of a loop can overwrite a dependency before re-entry,
  // even when that tail follows the last get in source order.
  if (crossesLoop) demand(!a.ops.some(({op,index})=>
    (op === 0x21 || op === 0x22) && reads.has(index)));
  if (lifted) demand(assigned && point<=at[0]);
  const saved = a.bytes.length-b.bytes.length;
  demand(saved > 0);
  return {kind,type,steps,width,at,...(lifted?{point}:{}),index:a.index,number:a.number,saved};
}

export function inspect(original, candidate, extend=false) {
  const a = readModule(original), b = readModule(candidate);
  checkCodeChange(original,candidate);
  demand(candidate.length < original.length && a.bodies.length === b.bodies.length);
  const proofs = [];
  for (const func of a.bodies) {
    const next = b.bodies[func.index];
    if (same(func.bytes,next.bytes)) continue;
    proofs.push(prove(func,next,extend));
  }
  demand(proofs.length > 0);
  return proofs;
}
