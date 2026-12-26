// SPDX-License-Identifier: MIT
import { RuntimeFault } from './runtime/errors.js';

// The native executor shares the Win32 process's checked pages and registers.
// Imports, callbacks, debug steps and instructions outside its coverage use the
// same CPU as before. No PE instruction runs with a native pointer as its address.
export function enableNativeCpu(process) {
  const cpu = process.cpu;
  const memory = process.memory;
  const context = newX86Context(cpu.xmm.map((reg) => reg.buffer));
  const pageAt = (id) => memory.pages.get(id);
  for (const name of ['unmap', 'protect']) {
    const original = memory[name];
    memory[name] = function (address, length, ...args) {
      invalidateX86(context, address, length);
      return original.call(this, address, length, ...args);
    };
  }
  const totals = (process.nativeExecution = { instructions: 0, translated: 0 });
  const words = new Uint32Array(14);
  words.set(cpu.r);
  cpu.r = words.subarray(0, 8);
  const tick = process.tick;
  process.tick = function (budget = 20000, milliseconds = 12) {
    if (milliseconds !== Infinity || process.breakpoints.size)
      return tick.call(this, budget, milliseconds);
    if (this.status !== 'running') return;
    this.poll();
    if (this.waiting) return;
    let left = budget;
    while (left > 0 && this.status === 'running' && !this.waiting) {
      let done = 0;
      if (cpu.eip < 0xf0000000) {
        words[8] = cpu.eip;
        words[9] = cpu.flags;
        words[10] = cpu.fs;
        words[11] = cpu.gs;
        words[12] = cpu.traceAt;
        done = runX86(
          context,
          words.buffer,
          cpu.trace.buffer,
          pageAt,
          Math.min(left, this.instructionsLimit - cpu.instructions)
        );
        if (done) {
          cpu.eip = words[8];
          cpu.flags = words[9];
          cpu.start = cpu.trace[(words[12] - 1) & 127];
          cpu.traceAt += done;
          cpu.instructions += done;
          totals.instructions += done;
          totals.translated += words[13];
        }
      }
      left -= done;
      if (left && cpu.instructions < this.instructionsLimit) {
        cpu.step();
        left--;
      }
      if (cpu.instructions >= this.instructionsLimit)
        throw new RuntimeFault('INSTRUCTION_LIMIT', 'Instruction budget exceeded.', {
          limit: this.instructionsLimit
        });
    }
  };
}
