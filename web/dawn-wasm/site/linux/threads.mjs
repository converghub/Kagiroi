// A single Worker schedules register contexts against each process's address
// space. Syscall waits release the CPU while keeping the calling thread's TLS.
import { GuestError } from './machine.mjs';
import { resumeSequence } from './rseq.mjs';

export const THREAD = 0x10000;
const VM = 0x100,
  FS = 0x200,
  FILES = 0x400,
  SIGHAND = 0x800;
const SETTLS = 0x80000,
  PARENT_SETTID = 0x100000,
  CHILD_CLEARTID = 0x200000,
  CHILD_SETTID = 0x1000000;
const REQUIRED = THREAD | VM | FS | FILES | SIGHAND;
const OPTIONAL =
  0x40000 | SETTLS | PARENT_SETTID | CHILD_CLEARTID | CHILD_SETTID;
const ALL_BITS = 0xffffffff;

function int32(memory, address) {
  if (address % 4) throw new GuestError(22);
  return new DataView(memory.read(address, 4).buffer).getUint32(0, true);
}
function store32(memory, address, value) {
  const b = new Uint8Array(4);
  new DataView(b.buffer).setUint32(0, value, true);
  memory.write(address, b);
}
export function selectThread(task) {
  const memory = task.mem;
  if (memory.active === task) return;
  const cpu = memory.cpu,
    regs = memory.ram.subarray(
      cpu.registers_start(),
      cpu.registers_start() + cpu.registers_size()
    );
  if (memory.active) memory.active.registers = regs.slice();
  if (task.registers) regs.set(task.registers);
  cpu.switch_thread();
  memory.active = task;
  resumeSequence(task);
}
export class ThreadGroup {
  constructor(pid) {
    this.pid = pid;
    this.tasks = new Set();
    this.waiters = new Map();
    this.exitCode = null;
    this.signal = 0;
    this.pending = new Set();
  }
  attach(task) {
    task.group = this;
    task.tid ??= this.pid;
    task.aborter = new AbortController();
    task.frames ??= [];
    this.tasks.add(task);
  }
  spawn(job, p, flags, stack, parentTid, childTid, tls) {
    if ((flags & REQUIRED) !== REQUIRED || flags & ~(REQUIRED | OPTIONAL))
      throw new GuestError(22);
    if (!stack || stack % 16 || (flags & SETTLS && !Number.isSafeInteger(tls)))
      throw new GuestError(22);
    if (this.tasks.size >= 32) throw new GuestError(11);
    const tid = job.newPid();
    // Validate each pointer before making any guest-visible change.
    for (const address of [
      flags & PARENT_SETTID ? parentTid : null,
      flags & (CHILD_SETTID | CHILD_CLEARTID) ? childTid : null
    ]) {
      if (
        address !== null &&
        (address % 4 ||
          !p.mem.cpu.host_pointer(BigInt(address), 2) ||
          !p.mem.cpu.host_pointer(BigInt(address + 3), 2))
      )
        throw new GuestError(14);
    }
    selectThread(p);
    const cpu = p.mem.cpu,
      base = cpu.registers_start();
    const child = {
      ...p,
      tid,
      registers: p.mem.ram.slice(base, base + cpu.registers_size()),
      clearTid: flags & CHILD_CLEARTID ? childTid : 0,
      robust: 0,
      rseq: null,
      startRegisters: { stack, tls, setTLS: Boolean(flags & SETTLS) },
      pendingResult: undefined,
      frames: [],
      interrupted: null
    };
    if (flags & PARENT_SETTID) store32(p.mem, parentTid, tid);
    if (flags & CHILD_SETTID) store32(p.mem, childTid, tid);
    this.attach(child);
    child.completion = Promise.resolve()
      .then(() => job.drive(child))
      .catch((error) => {
        if (!child.aborter.signal.aborted) {
          job.output(2, new TextEncoder().encode(String(error.message) + '\n'));
          this.stop(126);
        }
      })
      .finally(() => this.retire(child));
    return tid;
  }
  replaceImage(task) {
    for (const other of this.tasks) {
      if (other !== task) other.aborter.abort();
    }
    task.tid = this.pid;
    this.leaderExit = undefined;
  }
  retire(task) {
    if (
      task.exit !== undefined &&
      task.tid === this.pid &&
      !task.aborter.signal.aborted
    )
      this.leaderExit = task.exit;
    if (task.robust) this.releaseRobust(task);
    if (task.clearTid) {
      try {
        store32(task.mem, task.clearTid, 0);
        this.wake(task.clearTid, 1, ALL_BITS);
      } catch (error) {
        if (!(error instanceof GuestError)) throw error;
      }
    }
    if (task.mem.active === task) task.mem.active = null;
    this.tasks.delete(task);
  }
  releaseRobust(task) {
    // Linux robust_list_head has two pointers and a signed futex offset.
    // Its low pointer bit selects priority inheritance (unsupported here).
    const mem = task.mem;
    const word = (addr) =>
      new DataView(mem.read(addr, 8).buffer).getBigUint64(0, true);
    try {
      const head = task.robust;
      const offset = Number(BigInt.asIntN(64, word(head + 8)));
      const pending = Number(word(head + 16));
      const release = (entry) => {
        if (!entry || entry % 2) return;
        const address = entry + offset;
        const value = int32(mem, address);
        if ((value & 0x3fffffff) !== task.tid) return;
        store32(mem, address, (value & 0x80000000) | 0x40000000);
        if (value & 0x80000000) this.wake(address, 1, ALL_BITS);
      };
      let ptr = Number(word(head));
      for (let count = 0; ptr && ptr !== head && count < 2048; count++) {
        const next = Number(word(ptr - (ptr % 2)));
        if (ptr !== pending) release(ptr);
        ptr = next;
      }
      release(pending);
    } catch (e) {
      if (!(e instanceof GuestError)) throw e;
    }
  }
  // `signal` is what the parent is told the process died of, 0 for an exit.
  stop(code, signal = 0) {
    if (this.exitCode === null) {
      this.exitCode = code;
      this.signal = signal;
    }
    for (const task of this.tasks) task.aborter.abort();
  }
  wake(address, count, mask) {
    let n = 0;
    for (const w of this.waiters.get(address) || []) {
      if (n >= count) break;
      if (w.mask & mask) {
        w.finish(0);
        n++;
      }
    }
    return n;
  }
  futex(task, a) {
    const [address, flags, val, timeout, , bits] = a,
      command = flags & 127;
    if (address % 4 || flags & ~511) throw new GuestError(22);
    const observed = int32(task.mem, address);
    const mask = command === 9 || command === 10 ? bits >>> 0 : ALL_BITS;
    if (!mask) throw new GuestError(22);
    if (command === 1 || command === 10)
      return this.wake(address, val >>> 0, mask);
    if (command !== 0 && command !== 9) throw new GuestError(38);
    if (observed !== val >>> 0) throw new GuestError(11);
    let delay = Infinity;
    if (timeout) {
      const view = new DataView(task.mem.read(timeout, 16).buffer);
      const sec = view.getBigInt64(0, true),
        ns = view.getBigInt64(8, true);
      if (sec < 0n || ns < 0n || ns >= 1000000000n) throw new GuestError(22);
      delay = Number(sec) * 1000 + Number(ns) / 1e6;
      if (command === 9) delay -= flags & 256 ? Date.now() : performance.now();
      if (delay <= 0) throw new GuestError(110);
    }
    return new Promise((resolve, reject) => {
      const queue = this.waiters.get(address) || new Set(),
        signal = task.aborter.signal;
      let timer;
      const cancel = () => waiter.finish(4);
      const waiter = {
        mask,
        finish: (errno) => {
          clearTimeout(timer);
          signal.removeEventListener('abort', cancel);
          queue.delete(waiter);
          if (!queue.size) this.waiters.delete(address);
          if (errno) reject(new GuestError(errno));
          else resolve(0);
        }
      };
      this.waiters.set(address, queue);
      queue.add(waiter);
      signal.addEventListener('abort', cancel, { once: true });
      if (delay !== Infinity) {
        const end = performance.now() + delay;
        const expire = () => {
          const left = end - performance.now();
          if (left <= 0) waiter.finish(110);
          else
            timer = setTimeout(expire, Math.min(0x7fffffff, Math.ceil(left)));
        };
        expire();
      }
      if (signal.aborted) cancel();
    });
  }
}
