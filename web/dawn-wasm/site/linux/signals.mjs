// Signals between Linux processes, and Ctrl+C of the terminal. The host keeps
// the interrupted registers, so a handler gets its number and a siginfo with
// nothing else in it, and no ucontext.
import { GuestError } from './machine.mjs';

export const SIGINT = 2,
  SIGKILL = 9,
  SIGPIPE = 13;
// SIGCHLD, SIGCONT, SIGURG and SIGWINCH only matter to who has a handler.
const QUIET = [17, 18, 23, 28];
// SIGSTOP, SIGTSTP, SIGTTIN and SIGTTOU: this terminal has no job control.
const STOPS = [19, 20, 21, 22];
const SA_RESTORER = 0x04000000,
  SA_RESTART = 0x10000000,
  SA_NODEFER = 0x40000000,
  SA_RESETHAND = 0x80000000;
// readv, read, write, writev, recvfrom, recvmsg, wait4 go on after a handler
// that asked for it. A sleep or a poll never does.
const RESTARTED = [63, 64, 65, 66, 207, 212, 260];
// A shell's new child has the shell's own SIGINT handler until it takes the
// default back, a moment later. A Ctrl+C in between would be lost with that
// handler, so it is held back until the child has set its own action, starts a
// program, or makes a call that can wait: epoll_pwait, read, write, readv,
// writev, pselect6, ppoll, futex, nanosleep, clock_nanosleep, rt_sigsuspend,
// accept, connect, recvfrom, sendmsg, recvmsg, clone, accept4, wait4.
export const WAITS = [22, 63, 64, 65, 66, 72, 73, 98, 101, 115, 133, 202, 203, 207, 211, 212, 220, 242, 260],
  SETTLING_TURNS = 200;
// mov x8, #139 (rt_sigreturn); svc #0. Below the dynamic linker's address.
const RETURN = 0x0ffff000;
const RETURN_CODE = new Uint8Array(Uint32Array.of(0xd2801168, 0xd4000001).buffer);
// struct kw_regs of the pinned instruction core: x0..x30, sp, pc.
const X0 = 0,
  X1 = 8,
  X2 = 16,
  LR = 240,
  SP = 248,
  PC = 256;

const bit = (n) => 1n << BigInt(n - 1);
function action(task, n) {
  const bytes = task.actions.get(n) ?? new Uint8Array(32),
    word = (at) => new DataView(bytes.buffer, bytes.byteOffset).getBigUint64(at, true);
  return {
    handler: Number(word(0)),
    flags: Number(word(8)),
    restorer: Number(word(16)),
    mask: word(24)
  };
}
// A program started by exec keeps what its caller ignores, not its handlers.
export function inherited(task) {
  return new Map([...(task.actions ?? [])].filter(([n]) => action(task, n).handler === 1));
}
function dropped(task, n) {
  const { handler } = action(task, n);
  return handler === 1 || (!handler && QUIET.includes(n));
}

export function send(group, n) {
  const [first] = group.tasks;
  if (!first || !n) return;
  if (n === SIGKILL) return group.stop(128 + n, n);
  if (STOPS.includes(n) && !action(first, n).handler) throw new GuestError(38);
  if (dropped(first, n)) return;
  group.pending.add(n);
  // End the wait of one thread that takes it. Its next slice delivers it.
  const task = [...group.tasks].find((t) => !(t.signalMask & bit(n)));
  if (!task) return;
  const waiting = task.aborter;
  task.aborter = new AbortController();
  waiting.abort();
}

function registers(mem) {
  return new DataView(mem.ram.buffer, mem.cpu.registers_start(), mem.cpu.registers_size());
}
const blob = (view) => new Uint8Array(view.buffer, view.byteOffset, view.byteLength);

// Called with the task's registers in the core, just before it goes on.
export function deliver(task) {
  const { group, mem } = task;
  for (const n of group.pending) {
    if (task.signalMask & bit(n)) continue;
    const { handler, flags, restorer, mask } = action(task, n);
    if (n === SIGINT && handler > 1 && task.settling > 0) {
      task.settling--;
      continue;
    }
    group.pending.delete(n);
    if (dropped(task, n)) continue;
    if (!handler) return group.stop(128 + n, n);
    const regs = registers(mem),
      sp = Number(regs.getBigUint64(SP, true)),
      put = (at, value) => regs.setBigUint64(at, BigInt(value), true);
    if (task.interrupted && flags & SA_RESTART && RESTARTED.includes(task.interrupted.number)) {
      regs.setBigUint64(X0, task.interrupted.first, true);
      put(PC, regs.getBigUint64(PC, true) - 4n);
    }
    task.interrupted = null;
    // A handler left by longjmp never returned.
    while (task.frames.length && task.frames.at(-1).sp < sp) task.frames.pop();
    const info = new Uint8Array(128);
    info[0] = n;
    const frame = Math.floor((sp - info.length) / 16) * 16;
    if (!(flags & SA_RESTORER) && !mem.permissions.has(RETURN)) {
      mem.map(RETURN, 4096, 5);
      mem.write(RETURN, RETURN_CODE, true);
    }
    mem.write(frame, info);
    // Mapping a page can move the core's memory.
    const now = registers(mem),
      set = (at, value) => now.setBigUint64(at, BigInt(value), true);
    task.frames.push({ sp: frame, registers: blob(now).slice(), mask: task.signalMask });
    task.signalMask |= mask | (flags & SA_NODEFER ? 0n : bit(n));
    if (flags & SA_RESETHAND) task.actions.delete(n);
    set(X0, n);
    set(X1, frame);
    set(X2, 0);
    set(LR, flags & SA_RESTORER ? restorer : RETURN);
    set(SP, frame);
    set(PC, handler);
  }
}

export function returned(task) {
  const frame = task.frames.pop();
  if (!frame) throw new GuestError(14);
  blob(registers(task.mem)).set(frame.registers);
  task.signalMask = frame.mask;
  return null;
}
