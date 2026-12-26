// SPDX-License-Identifier: MIT
// This module runs inside the compiled host copy of the trusted guest engine.
import * as std from 'std';
import { CPU } from './runtime/cpu.js';
import { Memory } from './runtime/memory.js';
import { enableNativeCpu } from './native-cpu.js';

const CODE = 0x101000,
  DATA = 0x200000,
  STACK = 0x300000;
function check(ok, what) {
  if (!ok) throw Error(what);
}
function equal(a, b, what) {
  if (a.length !== b.length || a.some((v, i) => v !== b[i])) throw Error(what);
}
function machine(accelerated) {
  const memory = new Memory();
  for (const address of [CODE, DATA, STACK]) memory.map(address, 8192, 'rwx', 'test');
  const cpu = new CPU(memory);
  const process = {
    cpu,
    memory,
    breakpoints: new Set(),
    instructionsLimit: 1000000,
    status: 'running',
    poll() {},
    tick(n) {
      for (let i = 0; i < n; i++) cpu.step();
    }
  };
  if (accelerated) enableNativeCpu(process);
  return process;
}
const reference = machine(false),
  fast = machine(true);
const both = [reference, fast];
function reset(p, code, seed, pc = CODE) {
  const { cpu, memory } = p;
  memory.protect(CODE, 8192, 'rw');
  memory.fill(CODE, 8192, 0x90);
  memory.write(pc, new Uint8Array(code));
  memory.protect(CODE, 8192, 'rx');
  memory.fill(DATA, 1024, 0x35);
  memory.fill(STACK, 1024, 0);
  cpu.r.set([
    seed,
    seed >>> 3,
    seed ^ 0x5a5a1234,
    DATA,
    STACK + 256,
    DATA + 32,
    DATA + 256,
    DATA + 512
  ]);
  memory.w32(STACK + 256, 0xf0000010);
  for (let i = 0; i < 8; i++) {
    let v = new DataView(cpu.xmm[i].buffer);
    v.setFloat64(0, i + 0.25, true);
    v.setFloat64(8, i + 2.5, true);
  }
  cpu.eip = pc;
  cpu.flags = 0x202 | (seed & 0x8d5);
  cpu.fs = 0;
  cpu.gs = 0;
  cpu.traceAt = 0;
  cpu.instructions = 0;
  cpu.trace.fill(0);
}
function compare(label) {
  const x = reference.cpu,
    y = fast.cpu;
  equal(x.r, y.r, label + ' registers');
  check(
    x.eip === y.eip && x.flags === y.flags && x.instructions === y.instructions,
    label + ' control'
  );
  equal(x.trace, y.trace, label + ' trace');
  check(x.traceAt === y.traceAt && x.start === y.start, label + ' trace cursor');
  for (let i = 0; i < 8; i++) equal(x.xmm[i], y.xmm[i], label + ' XMM ' + i);
  for (const addr of [DATA, STACK])
    equal(reference.memory.read(addr, 1024), fast.memory.read(addr, 1024), label + ' memory');
}
let cases = 0;
function differential(code, seed = 0x7fffffff, count = 1, pc = CODE) {
  for (const p of both) {
    reset(p, code, seed, pc);
    p.tick(count, Infinity);
  }
  compare('opcode ' + Array.from(code, (x) => x.toString(16)).join(' ') + ' seed ' + seed);
  cases++;
}
function nativeCase(code, seed, count = 1) {
  const prior = fast.nativeExecution.instructions;
  differential(code, seed, count);
  check(fast.nativeExecution.instructions - prior === count, 'unexpected fallback ' + code.join(','));
}
for (const seed of [0, 1, 0x7fffffff, 0x80000000, 0xffffffff, 0x80808080]) {
  for (const prefix of [[], [0x66]]) {
    for (let kind = 0; kind < 8; kind++)
      for (let form = 0; form < 6; form++) {
        const head = kind * 8 + form;
        if (form < 4) {
          differential([...prefix, head, 0xd1], seed);
          differential([...prefix, head, 0x43, 8], seed);
        } else differential([...prefix, head, 0x81, 0x23, 0x45, 0x87], seed);
      }
    for (let op = 0x40; op < 0x60; op++) differential([...prefix, op], seed);
    for (let i = 0; i < 16; i++) differential([...prefix, 0x70 + i, 0xbe], seed);
    for (const op of [0x80, 0x81, 0x83, 0x84, 0x85, 0x88, 0x89, 0x8a, 0x8b, 0x8d, 0xc6, 0xc7])
      differential([...prefix, op, 0x83, 32, 0, 0, 0, 0xff, 0x80, 0x20, 0x01], seed);
    for (const op of [0xc0, 0xc1])
      for (const group of [0, 1, 2, 3])
        for (const count of [0, 1, 2, 7, 8, 9, 16, 17, 31])
          nativeCase([...prefix, op, 0xc0 + group * 8, count], seed);
    for (const op of [0xf6, 0xf7])
      for (const modrm of [0xe0, 0xea, 0x23, 0x2b])
        nativeCase([...prefix, op, modrm], seed);
    for (let cc = 0; cc < 16; cc++) {
      nativeCase([...prefix, 0x0f, 0x40 | cc, 0xc2], seed);
      nativeCase([...prefix, 0x0f, 0x40 | cc, 0x43, 8], seed);
    }
    for (const op of [0xc0, 0xc1])
      for (const group of [4, 5, 6, 7])
        for (const count of [0, 1, 7, 8, 16, 31])
          differential([...prefix, op, 0xc0 + group * 8, count], seed);
    for (const op of [0xb6, 0xb7, 0xbe, 0xbf, 0xaf, 0xb0, 0xb1, 0xc0, 0xc1])
      differential([...prefix, 0x0f, op, 0x53, 32], seed);
    for (let kind = 4; kind < 8; kind++)
      differential([...prefix, 0x0f, 0xba, 0xc0 + 8 * kind, 31], seed);
  }
  for (const op of [
    0x10, 0x11, 0x51, 0x54, 0x55, 0x56, 0x57, 0x58, 0x59, 0x5c, 0x5d, 0x5e, 0x5f, 0x2e, 0x2f
  ]) {
    for (const pre of [[], [0x66], [0xf2], [0xf3]]) {
      differential([...pre, 0x0f, op, 0xd1], seed);
      differential([...pre, 0x0f, op, 0x53, 64], seed);
    }
  }
  for (const op of [0x2a, 0x2c, 0x2d])
    for (const pre of [0xf2, 0xf3]) differential([pre, 0x0f, op, 0xd1], seed);
  for (const op of [0x69, 0x6b, 0xf6, 0xf7, 0xff]) differential([op, 0x03, 2, 0, 0, 0], seed);
  for (const op of [0x9b, 0x9e, 0x9f, 0xf5, 0xf8, 0xf9, 0xfc, 0xfd])
    nativeCase([op], seed);
  for (const op of [0xe0, 0xe1, 0xe2, 0xe3]) nativeCase([op, 0xfc], seed);
  for (let r = 0; r < 8; r++) nativeCase([0x0f, 0xc8 + r], seed);
  differential([0xf0, 0xff, 0x03], seed);
  differential([0xb9, 4, 0, 0, 0, 0xf3, 0xa5], seed, 2);
  differential([0xb9, 4, 0, 0, 0, 0xf3, 0xab], seed, 2);
  differential([0xb8, 0x38, 0x42, 0x72, 0x0f], seed, 1, CODE + 4094);
}
// LOOP may revisit a PC hundreds of times in one batch; preserve all
// trace slots across both wraparound and a native/reference transition.
nativeCase([0xb9, 130, 0, 0, 0, 0x40, 0xe2, 0xfd], 0x7fffffff, 261);
for (const p of both) {
  reset(p, [0x90, 0x91, 0x40], 9);
  p.cpu.traceAt = 0xfffffffe;
  p.tick(3, Infinity);
}
compare('trace wrap and fallback');

function blockTest(imm, perm, budget) {
  const bytes = [0x83, 0xc0, imm, 0x83, 0xf0, 5, 0x83, 0xe8, 2, 0xc3];
  for (const p of both) {
    reset(p, bytes, 3, CODE + 256);
    p.memory.protect(CODE, 8192, perm);
  }
  const start = fast.nativeExecution.translated;
  for (const p of both) p.tick(budget, Infinity);
  compare('translated block');
  return fast.nativeExecution.translated - start;
}
check(blockTest(1, 'rx', 4) === 4, 'compiled fixture was not executed');
check(blockTest(2, 'rx', 4) === 0, 'changed immutable bytes used stale code');
check(blockTest(1, 'rwx', 4) === 0, 'mutable code used a static translation');
check(blockTest(1, 'rx', 1) === 0, 'basic block crossed the instruction limit');
for (const perm of ['r', '']) {
  for (const p of both) {
    reset(p, [0x89, 0x13], 9);
    p.memory.protect(DATA, 4096, perm);
  }
  for (const p of both) {
    let code = '';
    try {
      p.tick(1, Infinity);
    } catch (e) {
      code = e.code;
    }
    check(code === 'ACCESS_VIOLATION', 'write protection');
  }
  for (const p of both) p.memory.protect(DATA, 4096, 'rw');
  compare('failed write');
}
for (const p of both) {
  reset(p, [0x8b, 0x03], 9);
  p.tick(1, Infinity);
  p.memory.unmap(DATA + 1, 0); // The page range follows the reference Memory contract.
  p.cpu.eip = CODE;
  let fault = '';
  try {
    p.tick(1, Infinity);
  } catch (e) {
    fault = e.code;
  }
  check(fault === 'ACCESS_VIOLATION', 'stale page after unmap');
  p.memory.map(DATA, 4096, 'rw');
  p.memory.w32(DATA, 0xbeef);
  p.cpu.eip = CODE;
  p.tick(1, Infinity);
  check(p.cpu.r[0] === 0xbeef, 'remapped page');
}
// Separate page allocations, with colliding cache slots and different
// offsets. Even an unaligned 4096-dword step can visit five pages.
const FROM = 0x400000, TO = 0xc01000, REGION = 6 * 4096;
const pattern = Uint8Array.from({ length: REGION }, (_, i) => (i * 17 + (i >>> 8)) & 255);
for (const p of both)
  for (const base of [FROM, TO])
    for (let i = 0; i < REGION; i += 4096) p.memory.map(base + i, 4096, 'rw', 'transfer');

function startTransfer(code, count, src, dst, df = false) {
  for (const p of both) {
    reset(p, code, 0x12345678);
    p.memory.write(FROM, pattern);
    p.memory.fill(TO, REGION, 0x6c);
    p.cpu.r[1] = count;
    p.cpu.r[6] = src;
    p.cpu.r[7] = dst;
    if (df) p.cpu.flags |= 1024;
  }
}

function compareTransfer(label) {
  compare(label);
  for (const base of [FROM, TO])
    equal(reference.memory.read(base, REGION), fast.memory.read(base, REGION), label + ' bytes');
}

function oneTransfer(label, accelerated) {
  const before = fast.nativeExecution.instructions;
  for (const p of both) p.tick(1, Infinity);
  compareTransfer(label);
  check(fast.nativeExecution.instructions - before === Number(accelerated), label + ' path');
}

for (const code of [[0xf3, 0xa5], [0xf3, 0xab], [0x66, 0xf2, 0xa5], [0x66, 0xf3, 0xab],
                    [0xf3, 0xa4], [0xf3, 0xaa]]) {
  startTransfer(code, 4097, FROM + 4091, TO + 4095);
  oneTransfer('bounded first transfer', true);
  check(fast.cpu.eip === CODE && fast.cpu.r[1] === 1, 'REP crossed the step limit');
  oneTransfer('last transfer', true);
  check(fast.cpu.eip === CODE + code.length && fast.cpu.r[1] === 0, 'REP did not finish');
  startTransfer(code, 0, 0, 0);
  oneTransfer('zero count ignores unmapped pointers', true);
}
startTransfer([0xf3, 0xa5], 80, FROM + 36, FROM + 37);
oneTransfer('forward overlap propagates complete elements', true);
startTransfer([0xf3, 0xa5], 80, FROM + 4092, FROM + 4093);
oneTransfer('forward overlap across pages', false);
startTransfer([0xf3, 0xa5], 80, FROM + 4093, FROM + 4092);
oneTransfer('destination precedes source', true);
startTransfer([0xf3, 0xa5], 80, FROM + 4200, TO + 4200, true);
oneTransfer('descending copy stays with the reference decoder', false);

function expectViolation(p) {
  let fault;
  try {
    p.tick(1, Infinity);
  } catch (e) {
    fault = e.code;
  }
  check(fault === 'ACCESS_VIOLATION', 'expected an access fault');
}
for (const failed of [FROM, TO]) {
  startTransfer([0xf3, 0xa5], 3, FROM + 4092, TO + 4090);
  const prior = fast.nativeExecution.instructions;
  for (const p of both) {
    p.memory.protect(failed + 4096, 4096, failed === TO ? 'r' : '');
    expectViolation(p);
    p.memory.protect(failed + 4096, 4096, 'rw');
  }
  check(fast.nativeExecution.instructions === prior, 'partial native transfer on fault');
  check(fast.cpu.r[1] === 2, 'fault after the first dword');
  compareTransfer('permission fault part way through REP');
}
for (const p of both) {
  reset(p, [0x90], 1);
  p.tick(1, Infinity);
  p.memory.protect(CODE, 4096, 'r');
  p.cpu.eip = CODE;
  expectViolation(p);
}
compare('revoked execute permission');

// The decoder must still read the source of a false CMOV.
for (const p of both) {
  reset(p, [0x0f, 0x44, 0x03], 0);
  p.cpu.r[3] = 0;
  expectViolation(p);
}
compare('false CMOV with no readable source');

startTransfer([0xf3, 0xa5], 4097, FROM + 4091, TO + 4095);
reference.tick(1, Infinity);
fast.instructionsLimit = 1;
let limit;
try {
  fast.tick(3, Infinity);
} catch (e) {
  limit = e.code;
}
check(limit === 'INSTRUCTION_LIMIT', 'REP must honor the process limit');
compareTransfer('process instruction limit');
std.out.puts('i386 differential cases passed: ' + cases + ' plus block and protection tests\n');
