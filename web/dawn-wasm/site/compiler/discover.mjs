// Find complete integer expressions in the actual compiler output. The
// search has no list of function names, addresses or constants to replace.
import {decode, demand, I32, I64, join, rewrite, u32, withLocals} from './code.mjs';

const unary = new Map([
  [0x45,I32],[0x50,I32],[0x67,I32],[0x68,I32],[0x69,I32],
  [0x79,I64],[0x7a,I64],[0x7b,I64],[0xa7,I32],[0xac,I64],[0xad,I64],
  [0xc0,I32],[0xc1,I32],[0xc2,I64],[0xc3,I64],[0xc4,I64]
]);
function binary(op) {
  if ((op >= 0x46 && op <= 0x5a) || (op >= 0x6a && op <= 0x6c) || (op >= 0x71 && op <= 0x78)) return I32;
  if ((op >= 0x7c && op <= 0x7e) || (op >= 0x83 && op <= 0x8a)) return I64;
}
function identify(fn,extend) {
  const {bytes,ops,locals} = fn;
  const mutable = new Set(ops.filter(v=>v.op === 0x21 || v.op === 0x22).map(v=>v.index));
  const frame = new Uint32Array(locals.length);
  const last = new Uint32Array(locals.length);
  const prefix = ops.find(o=>o.op<=0x0f).start;
  if (extend==='lift') for (const {op,index,end} of ops)
    if (op===0x21 || op===0x22) last[index]=end;
  const stack = [], groups = new Map();
  let block = 0, loop = 0;
  // A first visit can dominate later visits in nested scopes and after
  // their joins. Retire its value on leaving its *own* arm or block.
  const scopes = [[]], active = new Map(), branches = [];
  const add = (key, kind, expr, point) => {
    if (!groups.has(key)) groups.set(key, {kind,type:expr.type,steps:expr.steps,
      width:expr.end-expr.start, at:[],...(point?{point}:{})});
    groups.get(key).at.push(expr.start);
  };
  for (const {op,index,start,end} of ops) {
    let type = op === 0x41 ? I32 : op === 0x42 ? I64 : op === 0x20 ? locals[index] : undefined;
    let expr;
    if (type === I32 || type === I64) {
      expr = {start,end,type,steps:1,reads:op === 0x20 ? [index] : []};
    } else {
      const single = unary.get(op);
      type = single ?? binary(op);
      if (type && stack.length >= (single ? 1 : 2)) {
        const right = stack.pop(), left = single ? null : stack.pop();
        expr = {start:left?.start ?? right.start,end,type,steps:1+right.steps+(left?.steps ?? 0),
                reads:left ? left.reads.concat(right.reads) : right.reads};
      }
    }
    if (!expr) {
      if (op === 0x21 || op === 0x22) frame[index]++;
      if (op <= 0x0f) block++;
      if (extend && op <= 0x0b) {
        if (op === 0x03) loop++;
        if (op === 0x05 || op === 0x0b) {
          for (const key of scopes.pop()) active.delete(key);
        }
        if (op >= 2 && op <= 5) scopes.push([]);
      }
      stack.length = 0;
      continue;
    }
    if (expr.steps > 24) { stack.length = 0; continue; }
    stack.push(expr);
    // An isolated get of a rarely used local can never justify another.
    if (op === 0x20 || end-expr.start <= 2) continue;
    const key = bytes.subarray(expr.start,end).join('.');
    const versions = expr.reads.map(id=>frame[id]).join('.');
    add('b/'+block+'/'+versions+'/'+key, 'block',expr);
    const fixed = expr.reads.every(id=>!mutable.has(id));
    if (fixed) add('f/'+key,'entry',expr);
    else if (extend==='lift') {
      // Stable after initialization. A store in the straight-line prefix
      // runs exactly once before every later use, including the first use
      // inside a loop which may execute zero or many times.
      const point=Math.max(...expr.reads.map(id=>last[id]));
      if (point<=prefix && point<=expr.start) add('h/'+key,'lift',expr,point);
    }
    if (!extend) continue;
    // A write invalidates the value even in a sibling arm. A loop may
    // re-enter after writes *beyond* the last use in the byte stream.
    // Only a term with immutable operands can span a new loop.
    const stamp = (fixed ? '' : loop+'/'+versions)+'/'+key;
    const anchor = active.get(stamp);
    if (anchor) {
      if (block !== anchor.block && !anchor.crossed) {
        branches.push(anchor.offer);
        anchor.crossed = true;
      }
      anchor.offer.at.push(expr.start);
    } else {
      scopes.at(-1).push(stamp);
      active.set(stamp,{block,offer:{kind:'branch',type:expr.type,steps:expr.steps,
        width:expr.end-expr.start, at:[expr.start]}});
    }
  }
  return [...groups.values(),...branches].filter(v=>v.at.length > 1);
}

export function edit(fn, change) {
  const {kind, type, width, at} = change;
  demand(['entry','block','branch','lift'].includes(kind));
  const setup=kind==='entry' || kind==='lift';
  const slot = u32(fn.locals.length);
  const out = [withLocals(fn,[type])];
  let cursor = fn.start;
  if (setup) {
    const point=kind==='lift'?change.point:fn.start;
    demand(point>=cursor && point<=at[0]);
    out.push(fn.bytes.subarray(cursor,point),fn.bytes.subarray(at[0],at[0]+width),[0x21,...slot]);
    cursor=point;
  }
  for (const offset of at) {
    demand(offset >= cursor && offset+width <= fn.bytes.length);
    out.push(fn.bytes.subarray(cursor,offset));
    if (!setup && offset === at[0])
      out.push(fn.bytes.subarray(offset,offset+width), [0x22,...slot]);
    else out.push([0x20,...slot]);
    cursor = offset + width;
  }
  return join(...out,fn.bytes.subarray(cursor));
}

export function survey(module,extend=false) {
  const offers = [];
  let instructions = 0, scanned = 0;
  for (const body of module.bodies) {
    let fn;
    try { fn = decode(body); } catch { continue; }
    scanned++;
    instructions += fn.ops.length;
    if (fn.locals.length >= 4096 || fn.groups.length >= 512) continue;
    const slot = 1+u32(fn.locals.length).length;
    for (const group of identify(fn,extend)) {
      const count = group.at.length;
      const saved = (count-1)*(group.width-slot) - slot - (group.kind === 'entry' || group.kind === 'lift' ? slot : 0)
                    + fn.start - withLocals(fn,[group.type]).length;
      if (saved <= 0) continue;
      const change = {...group, index:body.index, number:body.number,saved};
      offers.push(change);
    }
  }
  return {offers, scanned, instructions};
}

export function emit(module, offers) {
  const replacements = new Map();
  for (const offer of offers) {
    demand(!replacements.has(offer.index));
    const fn = decode(module.bodies[offer.index]);
    const next = edit(fn, offer);
    demand(next.length === fn.bytes.length-offer.saved);
    replacements.set(fn.index,next);
  }
  return rewrite(module,replacements);
}
