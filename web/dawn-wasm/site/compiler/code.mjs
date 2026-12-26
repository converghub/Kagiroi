// Decoder shared by the local optimizer and the byte-for-byte expansion
// check. Accept validated Wasm32 functions only. An unknown opcode makes
// the entire function ineligible, including expressions before the opcode.
export const I32 = 0x7f, I64 = 0x7e;
export function demand(condition) {
  if (!condition) throw Error('対応する起動コード、または変更の証明を確認できません。');
}
export function same(x, y) {
  if (x.length !== y.length) return false;
  // The timing exercise compares every byte of both linear memories.
  for (let i=0;i<x.length;i++) if (x[i] !== y[i]) return false;
  return true;
}
export function join(...pieces) {
  const result = new Uint8Array(pieces.reduce((n,b) => n + b.length, 0));
  let at = 0;
  for (const part of pieces) {
    result.set(part,at);
    at += part.length;
  }
  return result;
}
export function u32(n) {
  demand(Number.isSafeInteger(n) && n >= 0 && n <= 0xffffffff);
  const bytes = [];
  while (n >= 128) {
    bytes.push(0x80 | n & 127);
    n >>>= 7;
  }
  return [...bytes,n];
}
export function sized(bytes) {
  return join(u32(bytes.length), bytes);
}

export class Reader {
  constructor(bytes) { this.bytes = bytes; this.at = 0; }
  get done() { return this.at === this.bytes.length; }
  byte() {
    demand(this.at < this.bytes.length);
    return this.bytes[this.at++];
  }
  take(length) {
    const start = this.at;
    this.at += length;
    demand(this.at <= this.bytes.length);
    return this.bytes.subarray(start,this.at);
  }
  uint() {
    let n = 0;
    for (let shift = 0; shift <= 28; shift += 7) {
      const b = this.byte();
      n += (b & 127) * 2 ** shift;
      if (b < 128) {
        demand(n <= 0xffffffff);
        return n;
      }
    }
    demand(false);
  }
  field() { return this.take(this.uint()); }
  each(read, limit = 4096) {
    const count = this.uint();
    demand(count <= limit);
    return Array.from({length:count}, (_,i) => read(this,i));
  }
}

export function readModule(bytes) {
  demand(bytes instanceof Uint8Array && bytes.length <= 512*1024 && WebAssembly.validate(bytes));
  const file = new Reader(bytes);
  demand(same(file.take(8), [0,97,115,109,1,0,0,0]));
  const sections = new Map();
  while (!file.done) {
    const start = file.at, id = file.byte(), body = file.field();
    demand(id !== 8);
    if (id) sections.set(id, {start, end:file.at, body});
  }
  const read = (id, entry) => {
    const r = new Reader(sections.get(id).body);
    const rows = r.each(entry);
    demand(r.done);
    return rows;
  };
  const value = r => {
    const type = r.byte();
    demand(type >= 0x7c && type <= 0x7f);
    return type;
  };
  const types = read(1,r => {
    demand(r.byte() === 0x60);
    const params = r.each(value,256);
    r.each(value,16);
    return params;
  });
  const imports = sections.has(2) ? read(2,r => {
    r.field();
    r.field();
    demand(r.byte() === 0);
    return r.uint();
  }).length : 0;
  const functions = read(3, r => types[r.uint()]);
  // No multi-memory, shared or memory64. In particular the decoder
  // below must not read a 64-bit memarg as a 32-bit offset.
  if (sections.has(5)) {
    const memories = read(5, r => {
      const flags = r.uint();
      demand(flags === 0 || flags === 1);
      r.uint();
      if (flags === 1) r.uint();
    });
    demand(memories.length === 1);
  }
  const bodies = read(10, (r,i) => ({
    index:i, number:i+imports, params:functions[i], bytes:r.field()
  }));
  demand(functions.length === bodies.length);
  return {bytes, sections, bodies};
}

export function rewrite(module, replacements, extras = new Map()) {
  const {bytes,sections,bodies} = module;
  const code = join(u32(bodies.length), ...bodies.map(({bytes,index}) => sized(replacements.get(index) ?? bytes)));
  const changes = new Map([[10,code], ...extras]);
  const pieces = [];
  let offset = 0;
  for (const [id, {start,end}] of sections) {
    if (!changes.has(id)) continue;
    pieces.push(bytes.subarray(offset,start), [id], sized(changes.get(id)));
    offset = end;
  }
  const result = join(...pieces,bytes.subarray(offset));
  demand(WebAssembly.validate(result));
  return result;
}

function instruction(r) {
  const start = r.at, op = r.byte();
  let index;
  if ([2,3,4].includes(op)) {
    // Block type: empty, a numeric value, or a signed type index.
    const first = r.bytes[r.at];
    demand(first <= 0x40 || first >= 0x7c);
    r.uint();
  } else if (op === 0x0e) {
    const count = r.uint();
    demand(count < 65536);
    for (let i=0;i<=count;i++) r.uint();
  } else if ([0x0c,0x0d,0x10,0x11,0x20,0x21,0x22,0x23,0x24,0x25,0x26,0x3f,0x40].includes(op)) {
    index = r.uint();
    if (op === 0x11) r.uint();
  } else if (op >= 0x28 && op <= 0x3e) {
    demand(r.uint() < 0x40);
    r.uint();
  } else if (op === 0x41 || op === 0x42) {
    let length = 1;
    while (r.byte() & 128) demand(++length <= 10);
  } else if (op === 0x43 || op === 0x44) {
    r.take(op === 0x43 ? 4 : 8);
  } else if (op === 0xfc) {
    const sub = r.uint();
    demand(sub <= 17);
    if (sub >= 8) r.uint();
    if ([8,10,12,14].includes(sub)) r.uint();
  } else {
    demand([0,1,5,0xb,0xf,0x1a,0x1b].includes(op) || (op >= 0x45 && op <= 0xc4));
  }
  return {op,index,start,end:r.at};
}

export function decode(fn) {
  const r = new Reader(fn.bytes);
  const locals = [...fn.params];
  const groups = r.each(r => {
    const count = r.uint(), type = r.byte();
    demand(locals.length + count <= 4096 && type >= 0x7c && type <= 0x7f);
    locals.push(...Array(count).fill(type));
    return {count,type};
  },512);
  const start = r.at;
  const ops = [];
  while (!r.done) ops.push(instruction(r));
  demand(ops.at(-1)?.op === 0x0b);
  return {...fn,locals,groups,start,ops};
}

export function withLocals(body, extra) {
  const groups = body.groups.map(g=>({...g}));
  for (const type of extra) {
    if (groups.at(-1)?.type === type) groups.at(-1).count++;
    else groups.push({count:1,type});
  }
  return join(u32(groups.length), ...groups.map(({count,type}) => [...u32(count),type]));
}
