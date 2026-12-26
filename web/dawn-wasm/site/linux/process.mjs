import {
  AddressSpace,
  MAX_RESERVATION,
  GuestError,
  initialStack,
  loadELF,
  up,
  down,
  utf8
} from './machine.mjs';

import { registration } from './rseq.mjs';
import { ThreadGroup, THREAD, selectThread } from './threads.mjs';
import { deliver, inherited, returned, send, SETTLING_TURNS, SIGINT, SIGKILL, SIGPIPE, WAITS } from './signals.mjs';
import { interruptible, sleepUntil, waitFor } from './wait.mjs';
import { transports } from './web-network.mjs';
import { MemoryFile } from './unix-display.mjs';
import { newEventDescriptor, counterIO, notify } from './events.mjs';
import { Pipe } from './pipe.mjs';
import { operation as op, times, workspace } from './workspace.mjs';

const PAGE = 4096,
  DEV = 0o020000,
  DIR = 0o040000;
// Linux AArch64 open flags, also used by the native workspace projection.
const ARM64_DIRECTORY = 1 << 14;
const ARM64_NOFOLLOW = 1 << 15;
const ARM64_LARGEFILE = 1 << 17;
const CREATE = 0o100,
  TRUNCATE = 0o1000;
const AT_NOFOLLOW = 0x100;
// posix_spawn and vfork start a child in its parent's memory and hold the
// parent until exec. Here the child gets a copy, so neither has to wait.
const SHARED_UNTIL_EXEC = 0x4100;
const MAX_IO = 8 * 1024 * 1024;
// IOOS boots the rootfs's single user. File and endpoint authority is held
// separately by the process-domain and private-workspace capabilities.
const BOOT_IDS = { uid: 0, gid: 0 };
export const BASE_ENV = [
  'HOME=/root',
  'PATH=/bin:/usr/bin:/sbin:/usr/sbin',
  'LANG=C',
  'LC_ALL=C',
  'TERM=dumb',
  'XDG_RUNTIME_DIR=/run/user/0',
  'XDG_CACHE_HOME=/tmp',
  'WAYLAND_DISPLAY=wayland-0',
  'PWD=/'
];
const signed = (n) => Number(BigInt.asIntN(64, n));
const fail = (errno) => {
  throw new GuestError(errno);
};
function count(n) {
  if (!Number.isSafeInteger(n) || n < 0 || n > MAX_IO) fail(22);
  return n;
}
function canonical(base, path) {
  const parts = [];
  for (const part of (path.startsWith('/') ? path : base + '/' + path).split(
    '/'
  )) {
    if (!part || part === '.') continue;
    if (part === '..') parts.pop();
    else parts.push(part);
  }
  return '/' + parts.join('/');
}
function integer(value, len = 8) {
  const b = new Uint8Array(len),
    d = new DataView(b.buffer);
  if (len === 8) d.setBigUint64(0, BigInt.asUintN(64, BigInt(value)), true);
  else d.setUint32(0, Number(value), true);
  return b;
}
function vector(size, fn) {
  const b = new Uint8Array(size);
  fn(new DataView(b.buffer));
  return b;
}
function inode(path) {
  let n = 2166136261;
  for (const b of utf8.encode(path)) n = Math.imul(n ^ b, 16777619);
  return n >>> 0 || 1;
}

export class LinuxJob {
  constructor(
    cpu,
    files,
    output,
    stdin = '',
    network,
    webNetwork,
    unixDisplay
  ) {
    this.network = network;
    this.webNetwork = webNetwork;
    this.unix = unixDisplay;
    this.backend = cpu;
    this.compiled = 0;
    this.jitFailures = 0;
    this.files = files;
    this.output = output;
    this.input = typeof stdin === 'string' ? utf8.encode(stdin) : stdin;
    this.lastPid = files.api.shell_pid();
    this.startCommand();
    this.unsupported = new Set();
    this.live = 0;
    this.spaces = new Set();
    this.groups = new Map();
    this.interrupts = 0;
    this.fileQuota = { bytes: 0 };
    this.cancelled = false;

    this.devices = new Map(
      [
        '/dev/null',
        '/dev/zero',
        '/dev/urandom',
        '/dev/random',
        ...transports.keys()
      ].map((path) => [path, { path, mode: DEV | 0o666, size: 0 }])
    );
  }
  // The low 12 bits are a slot, and the first ones belong to the system's own
  // services. The shell has the lowest of the others.
  newPid() {
    const first = this.files.api.shell_pid() & 0xfff;
    if (++this.lastPid > 0x0fffffff) fail(11);
    if ((this.lastPid & 0xfff) < first) this.lastPid += first;
    return this.lastPid;
  }
  startCommand(limit = 300_000_000) {
    this.instructions = 0;
    this.commandLimit = limit;
  }
  // One program on its own fails. A terminal replaces this and goes on.
  exhausted() {
    throw new Error('命令数の上限に達しました。');
  }
  async space() {
    let memory;
    const jit = new this.backend.JitHost({
      memory: () => memory,
      memory64: () => false
    });
    const instance = await WebAssembly.instantiate(this.backend.module, {
      unkernel: jit.imports()
    });
    memory = instance.exports.memory;
    jit.attach(instance.exports);
    const space = new AddressSpace(instance, () => {
      let remaining = 768 * 1024 * 1024;
      for (const active of this.spaces)
        if (active !== space) remaining -= active.cpu.memory.buffer.byteLength;
      return Math.max(0, Math.min(256 * 1024 * 1024, remaining));
    });
    this.spaces.add(space);
    space.jit = jit;
    return space;
  }
  async load(p, path, args, env) {
    const file = this.file(p, path);
    if (!(file.mode & 0o111) || (file.mode & 0o170000) !== 0o100000) fail(13);
    const bytes = file.temporary ? this.beginning(p, path) : file.bytes();
    if (bytes[0] === 35 && bytes[1] === 33) {
      if ((p.scriptDepth || 0) >= 4) fail(40);
      const nl = bytes.subarray(0, 256).indexOf(10);
      if (nl < 0) fail(8);
      const [runner, ...opts] = new TextDecoder()
        .decode(bytes.subarray(2, nl))
        .trim()
        .split(/\s+/);
      p.scriptDepth = (p.scriptDepth || 0) + 1;
      try {
        return await this.load(
          p,
          runner,
          [runner, ...opts, path, ...args.slice(1)],
          env
        );
      } finally {
        p.scriptDepth--;
      }
    }
    // Programs themselves only come from the image.
    if (file.temporary) fail(8);
    const m = await this.space();
    try {
      const main = loadELF(m, file, 0x400000);
      const linker = main.interp
        ? loadELF(m, this.file(p, main.interp), 0x10000000)
        : null;
      if (linker?.interp) fail(8);
      const sp = initialStack(
        m,
        this.files.stack(),
        path,
        main,
        linker,
        args,
        env,
        BOOT_IDS
      );
      m.cpu.start(BigInt(linker?.entry || main.entry), BigInt(sp));
      if (p.aborter.signal.aborted) fail(4);
      if (p.mem) {
        p.group.replaceImage(p);
        this.spaces.delete(p.mem);
        for (const file of p.mem.sharedFiles) file.detach(p.mem);
      }
      p.mem = m;
      m.active = p;
      p.registers = undefined;
      p.path = path;
      p.mem.heapBase = main.end;
      p.mem.brk = main.end;
      p.mem.mapTop = 0x30000000;
      p.signalMask ??= 0n;
      p.actions = inherited(p);
      p.frames = [];
      p.settling = 0;
      p.clearTid = 0;
      p.robust = 0;
      p.rseq = null;
      for (const [fd, entry] of p.fds) if (entry.cloexec) this.closeFD(p, fd);
    } catch (error) {
      this.spaces.delete(m);
      throw error;
    }
  }
  // Enough of a script in /tmp to find what runs it.
  beginning(p, path) {
    const { value: token } = workspace(this.files.api, p.pid, op.open, { path: this.temporary(path) });
    try {
      const { value, out } = workspace(this.files.api, p.pid, op.read, { token, limit: 256 });
      return out.subarray(0, value);
    } finally {
      workspace(this.files.api, p.pid, op.close, { token });
    }
  }
  file(p, path, follow = true) {
    const relative = this.temporary(path);
    if (relative !== null) {
      const { out } = workspace(this.files.api, p.pid, op.statAt, {
        path: relative,
        flags: follow ? 0 : AT_NOFOLLOW,
        limit: 128
      });
      const stat = new DataView(out.buffer);
      return {
        path,
        temporary: true,
        stat: out,
        mode: stat.getUint32(16, true),
        size: Number(stat.getBigInt64(48, true))
      };
    }
    if (this.devices.has(path)) return this.devices.get(path);
    return this.files.get(p.pid, path, follow);
  }
  temporary(path) {
    const absolute = canonical('/', path);
    return absolute === '/tmp'
      ? '.'
      : absolute.startsWith('/tmp/')
        ? absolute.slice(5)
        : null;
  }
  descriptor(p, fd) {
    return p.fds.get(fd)?.description || fail(9);
  }
  addFD(p, desc, min = 0, cloexec = false) {
    for (let n = min; n < 1024; n++)
      if (!p.fds.has(n)) {
        this.installFD(p, n, desc, cloexec);
        return n;
      }
    fail(24);
  }
  installFD(p, n, d, cloexec = false) {
    d.openRefs = (d.openRefs ?? 0) + 1;
    d.pipe?.change(Boolean(d.flags & 1), 1);
    if (d.token || d.udp || d.web || d.unix) d.refs++;
    if (d.file instanceof MemoryFile) d.file.retain();
    if (p.fds.has(n)) this.closeFD(p, n);
    p.fds.set(n, { description: d, cloexec });
  }
  closeFD(p, n) {
    const fd = p.fds.get(n);
    if (!fd) fail(9);
    p.fds.delete(n);
    const d = fd.description;
    if (--d.openRefs === 0) {
      for (const watch of d.watches ?? []) watch.set.forget(watch);
      if (d.counter) {
        d.closed = true;
        this.files.api.event_handle_close(d.counter);
        notify(d.waiters);
      }
      d.pollset?.close();
    }
    if (d.file instanceof MemoryFile) d.file.release();
    d.pipe?.change(Boolean(d.flags & 1), -1);
    if (d.unix && --d.refs === 0) this.unix.close(d);
    if (d.web && --d.refs === 0) d.web.close();
    if (d.udp && --d.refs === 0) this.network.close(d);
    if (d.token && --d.refs === 0)
      workspace(this.files.api, p.pid, op.close, { token: d.token });
  }
  cleanup(p) {
    this.groups.delete(p.pid);
    this.spaces.delete(p.mem);
    for (const file of p.mem?.sharedFiles || []) file.detach(p.mem);
    for (const fd of p.fds.keys()) this.closeFD(p, fd);
    this.files.api.release(p.pid);
  }
  pathAt(p, fd, ptr) {
    const raw = p.mem.string(ptr);
    if (!raw) fail(2);
    if (raw.startsWith('/')) return raw;
    let dir = p.fs.cwd;
    if (fd !== -100 && fd !== 4294967196) {
      const f = this.descriptor(p, fd).file;
      if ((f?.mode & 0o170000) !== DIR) fail(20);
      dir = f.path;
    }
    return dir.replace(/\/$/, '') + '/' + raw;
  }
  // Everything outside /tmp is part of the image and stays as it is.
  own(p, path) {
    const relative = this.temporary(path);
    if (relative !== null) return relative;
    this.file(p, path, false);
    fail(30);
  }
  open(p, path, flags, mode) {
    const relative = this.temporary(path);
    if (relative !== null) {
      const { value: token } = workspace(this.files.api, p.pid, op.open, {
        path: relative,
        flags,
        offset: mode
      });
      try {
        const file = this.file(p, path);
        const made = flags & CREATE && !new DataView(file.stat.buffer).getBigInt64(88, true);
        if (made || flags & TRUNCATE) this.changed(p, { token });
        return this.addFD(
          p,
          { token, refs: 0, file, flags },
          0,
          Boolean(flags & 524288)
        );
      } catch (e) {
        workspace(this.files.api, p.pid, op.close, { token });
        throw e;
      }
    }
    let file;
    try {
      file = this.file(p, path, !(flags & ARM64_NOFOLLOW));
    } catch (error) {
      if (!(flags & CREATE) || error.errno !== 2) throw error;
      this.file(p, canonical(path, '..'));
      fail(30);
    }
    if (flags & ARM64_NOFOLLOW && (file.mode & 0o170000) === 0o120000) fail(40);
    if (flags & ARM64_DIRECTORY && (file.mode & 0o170000) !== DIR) fail(20);
    if ((flags & 3) !== 0 && !file.temporary && !this.devices.has(path))
      fail(30);
    const description = { file, offset: 0, flags };
    if (transports.has(path)) {
      description.web = this.webNetwork.open(transports.get(path));
      description.refs = 0;
    }
    try {
      return this.addFD(p, description, 0, Boolean(flags & 524288));
    } catch (error) {
      description.web?.close();
      throw error;
    }
  }
  async read(p, fd, ptr, len, offset = null) {
    count(len);
    const d = this.descriptor(p, fd);
    if (d.counter) {
      if (offset !== null) fail(29);
      return counterIO(this.files.api, d, p, ptr, len, false);
    }
    if (d.pollset) fail(22);
    if (d.unix) {
      if (offset !== null) fail(29);
      const bytes = await this.unix.receive(d, len, 0, p.aborter.signal);
      p.mem.write(ptr, bytes);
      return bytes.length;
    }
    if (d.udp) {
      if (offset !== null) fail(29);
      return this.network.recv(d, p.mem, ptr, len, 0, 0, 0, p.aborter.signal);
    }
    if ((d.flags & 3) === 1) fail(9);
    if (d.web) {
      if (offset !== null) fail(29);
      const bytes = await d.web.read(len, p.aborter.signal);
      p.mem.write(ptr, bytes);
      return bytes.length;
    }
    if (d.token) {
      const { value, out } = workspace(this.files.api, p.pid, op.read, {
        token: d.token,
        offset: offset ?? 0,
        flags: offset === null ? 0 : 1,
        limit: Math.min(len, 4096)
      });
      p.mem.write(ptr, out.subarray(0, value));
      return value;
    }
    if (d.pipe) {
      const bytes = await d.pipe.read(len, p.aborter.signal, d.flags & 0x800);
      p.mem.write(ptr, bytes);
      return bytes.length;
    }
    if ((d.file?.mode & 0o170000) === DIR) fail(21);
    let bytes;
    if (d.stdin && !(this.input instanceof Uint8Array)) {
      if (offset !== null) fail(29);
      const input = await this.input.read(len, p.aborter.signal, p.pid !== this.files.api.shell_pid());
      p.mem.write(ptr, input);
      return input.length;
    }
    if (d.stdin) bytes = this.input;
    else if (d.file?.path === '/dev/null') return 0;
    else if (d.file?.path === '/dev/zero') bytes = new Uint8Array(len);
    else if (['/dev/random', '/dev/urandom'].includes(d.file?.path))
      return this.random(p, ptr, len);
    else bytes = d.file?.bytes?.() || fail(9);
    const pos = d.file?.path === '/dev/zero' ? 0 : (offset ?? d.offset);
    if (pos < 0) fail(22);
    const part = bytes.subarray(pos, pos + len);
    p.mem.write(ptr, part);
    if (offset === null) d.offset += part.length;
    return part.length;
  }
  async write(p, fd, ptr, len) {
    count(len);
    const d = this.descriptor(p, fd);
    if (d.counter) return counterIO(this.files.api, d, p, ptr, len, true);
    if (d.pollset) fail(22);
    if (d.udp) return this.network.send(d, p.mem, ptr, len);
    if (!(d.flags & 3)) fail(9);
    const data = p.mem.read(ptr, len);
    if (d.web) return interruptible(d.web.write(data), p.aborter.signal);
    if (d.unix) return this.unix.send(d, data, 0);
    if (d.file instanceof MemoryFile) {
      const n = d.file.put(d.offset, data);
      d.offset += n;
      return n;
    }
    if (d.stream) {
      this.output(d.stream, data);
      return len;
    }
    if (d.pipe)
      try {
        return await d.pipe.write(data, p.aborter.signal, d.flags & 0x800);
      } catch (error) {
        if (error.errno === 32) send(p.group, SIGPIPE);
        throw error;
      }
    if (this.devices.has(d.file?.path)) return len;
    if (d.token) {
      let done = 0;
      while (done < data.length) {
        const { value } = workspace(this.files.api, p.pid, op.write, {
          token: d.token,
          input: data.subarray(done, done + 4096)
        });
        if (!value) break;
        done += value;
      }
      if (done) this.changed(p, { token: d.token });
      return done;
    }
    fail(30);
  }
  random(p, ptr, len) {
    count(len);
    for (let i = 0; i < len; i += 65536)
      p.mem.write(
        ptr + i,
        crypto.getRandomValues(new Uint8Array(Math.min(65536, len - i)))
      );
    return len;
  }
  // `place` in the workspace has just been made or changed.
  changed(p, place) {
    const set = place.token ? op.setTimes : op.setTimesAt;
    workspace(this.files.api, p.pid, set, { ...place, other: times() });
  }
  stat(p, file, ptr) {
    const b = file.stat ?? vector(128, (d) => {
      d.setBigUint64(0, 1n, true);
      d.setBigUint64(8, BigInt(inode(file.path)), true);
      d.setUint32(16, file.mode, true);
      d.setUint32(20, 1, true);
      d.setBigInt64(48, BigInt(file.size || 0), true);
      d.setUint32(56, 4096, true);
      d.setBigInt64(64, BigInt(Math.ceil((file.size || 0) / 512)), true);
    });
    p.mem.write(ptr, b);
    return 0;
  }
  readiness(d, queues) {
    let ready = 0;
    if (d?.counter) {
      queues.add(d.waiters);
      return this.files.api.counter_ready(d.counter);
    }
    if (d?.pollset) return d.pollset.ready(this, queues).length ? 1 : 0;
    if (d?.pipe) {
      ready = d.pipe.api.pipe_ready(d.pipe.id, Number(!!(d.flags & 1)));
      if (d.flags & 1 && !d.pipe.readers) ready |= 8;
      if (!(d.flags & 1) && !d.pipe.writers) ready |= 16;
      queues.add(d.pipe.waiters);
    } else if (d?.unix) {
      ready = (d.wire ? 4 : 0) | (d.wire?.api.wl_pending() ? 1 : 0);
      queues.add(d.waiters);
    } else if (d?.udp) {
      ready = 4 | (d.id && this.network.api.udp_readable(d.id) > 0 ? 1 : 0);
      queues.add(d.waiters);
    } else if (d?.web) {
      ready =
        (d.web.bytes > 0 || d.web.state === 'eof' ? 1 : 0) |
        (d.web.state === 'eof' ? 16 : 0) |
        (d.web.state === 'closed' ? 8 : 0) |
        (d.web.state === 'new' ||
        (d.web.protocol === 'wss:' && d.web.state === 'open')
          ? 4
          : 0);
      queues.add(d.web.waiters);
    } else if (d?.stdin && !(this.input instanceof Uint8Array)) {
      ready = this.input.queue.length || this.input.ended ? 1 : 0;
      queues.add(this.input.waiters);
    } else if (d) ready = 5;
    return ready;
  }
  async poll(p, ptr, n, timeout, mask) {
    if (n > 1024) fail(22);
    if (mask) fail(95);
    let end = Infinity;
    if (timeout) {
      const v = new DataView(p.mem.read(timeout, 16).buffer);
      const sec = v.getBigInt64(0, true),
        ns = v.getBigInt64(8, true);
      if (sec < 0n || ns < 0n || ns >= 1000000000n) fail(22);
      end = performance.now() + Number(sec) * 1000 + Number(ns) / 1e6;
    }
    const bytes = n ? p.mem.read(ptr, n * 8) : new Uint8Array(),
      view = new DataView(bytes.buffer);
    while (true) {
      const queues = new Set();
      let count = 0;
      for (let i = 0; i < n; i++) {
        const off = i * 8,
          fd = view.getInt32(off, true),
          events = view.getUint16(off + 4, true);
        const d = p.fds.get(fd)?.description;
        let ready = fd >= 0 && !d ? 32 : this.readiness(d, queues);
        ready &= events | 8 | 16 | 32;
        if (ready) count++;
        view.setInt16(off + 6, ready, true);
      }
      if (count || performance.now() >= end) {
        for (let i = 0; i < n; i++)
          p.mem.write(ptr + 8 * i + 6, bytes.subarray(8 * i + 6, 8 * i + 8));
        return count;
      }
      await this.waitReady(p, queues, end);
    }
  }
  async waitReady(p, queues, end) {
    const abort = new AbortController(),
      stop = () => abort.abort(),
      signal = p.aborter.signal;
    signal.addEventListener('abort', stop, { once: true });
    if (signal.aborted) stop();
    try {
      const waits = [...queues].map((q) => waitFor(q, abort.signal));
      if (end !== Infinity) waits.push(sleepUntil(end, abort.signal));
      if (!waits.length) waits.push(waitFor(new Set(), abort.signal));
      await Promise.race(waits);
    } finally {
      signal.removeEventListener('abort', stop);
      stop();
    }
  }
  async fork(p, flags, stack, parentTid, childTid, tls) {
    if (flags & THREAD)
      return p.group.spawn(this, p, flags, stack, parentTid, childTid, tls);
    if (
      (flags & ~(0xff | SHARED_UNTIL_EXEC | 0x100000 | 0x200000 | 0x1000000)) !== 0 ||
      (stack && (flags & SHARED_UNTIL_EXEC) !== SHARED_UNTIL_EXEC) ||
      (p.depth || 0) >= 8 ||
      p.children.size >= 32 ||
      this.live >= 12
    )
      fail(11);
    const interrupts = this.interrupts;
    const mem = await this.space(),
      old = p.mem.cpu,
      cpu = mem.cpu;
    try {
      if (p.aborter.signal.aborted) fail(4);
      selectThread(p);
      const bytes = old.ram_used(),
        rb = old.ram_start(),
        regs = old.registers_start(),
        rs = old.registers_size();
      if (bytes > mem.budget() || !cpu.reserve_ram(bytes)) fail(12);
      mem.ram.set(p.mem.ram.subarray(rb, rb + bytes), cpu.ram_start());
      mem.ram.set(p.mem.ram.subarray(regs, regs + rs), cpu.registers_start());
      if (!cpu.inherited_ram(bytes)) fail(12);
      mem.permissions = new Map(p.mem.permissions);
      for (const file of p.mem.sharedFiles) {
        const { addr, length, mayWrite } = file.mappings.get(p.mem);
        file.map(mem, addr, length, mayWrite);
      }
      Object.assign(mem, {
        brk: p.mem.brk,
        mapTop: p.mem.mapTop,
        heapBase: p.mem.heapBase
      });
      const pid = this.newPid(),
        child = {
          ...p,
          mem,
          pid,
          ppid: p.pid,
          tid: pid,
          fs: { ...p.fs },
          registers: undefined,
          pendingResult: undefined,
          startRegisters: stack ? { stack, tls: 0, setTLS: false } : undefined,
          frames: [...p.frames],
          interrupted: null,
          settling: SETTLING_TURNS,
          clearTid: flags & 0x200000 ? childTid : 0,
          robust: 0,
          depth: (p.depth || 0) + 1,
          fds: new Map(),
          actions: new Map(p.actions),
          children: new Map()
        };
      if (flags & 0x100000) p.mem.write(parentTid, integer(pid, 4));
      if (flags & 0x1000000) mem.write(childTid, integer(pid, 4));
      cpu.result(0n);
      new ThreadGroup(pid).attach(child);
      if (!this.files.api.grant(p.pid, pid)) fail(13);
      this.groups.set(pid, child.group);
      for (const [n, fd] of p.fds)
        this.installFD(child, n, fd.description, fd.cloexec);
      // Ctrl+C while the child was being made is for it too.
      if (interrupts !== this.interrupts) send(child.group, SIGINT);
      this.live++;
      const state = { status: null, promise: null };
      p.children.set(pid, state);
      state.promise = new Promise((resolve) => setTimeout(resolve, 0))
        .then(() => this.driveGroup(child))
        .then(
          (code) => (state.status = child.group.signal || code << 8),
          (error) => {
            this.output(2, utf8.encode(String(error.message) + '\n'));
            return (state.status = 126 << 8);
          }
        )
        .finally(() => {
          this.live--;
          this.cleanup(child);
        });
      return pid;
    } catch (error) {
      for (const file of mem.sharedFiles) file.detach(mem);
      this.spaces.delete(mem);
      throw error;
    }
  }
  async syscall(p, n, r) {
    const a = r.map(Number),
      m = p.mem,
      s = (i) => signed(r[i]),
      fd = (i) => Number(BigInt.asIntN(32, r[i]));
    const statfd = (fd, ptr) => {
      const d = this.descriptor(p, fd);
      if (d.token) {
        m.write(
          ptr,
          workspace(this.files.api, p.pid, op.stat, {
            token: d.token,
            limit: 128
          }).out
        );
        return 0;
      }
      return this.stat(
        p,
        d.file || { path: '/dev/fd/' + fd, mode: 0o010600, size: 0 },
        ptr
      );
    };
    switch (n) {
      case 19:
        return newEventDescriptor(this, p, a[1], a[0]);
      case 20:
        return newEventDescriptor(this, p, a[0]);
      case 21:
      case 22: {
        const set = this.descriptor(p, fd(0)).pollset;
        if (!set) fail(22);
        if (n === 21) return set.control(p, a[1], fd(2), this.descriptor(p, fd(2)), a[3]);
        if (a[4]) fail(95);
        return set.wait(this, p, a[1], a[2] | 0, a[3] | 0);
      }
      case 17: {
        const b = utf8.encode(p.fs.cwd + '\0');
        if (b.length > a[1]) fail(34);
        m.write(a[0], b);
        return b.length;
      }
      case 23:
        return this.addFD(p, this.descriptor(p, fd(0)));
      case 24: {
        const d = this.descriptor(p, fd(0));
        if (a[0] === a[1] || a[1] >= 1024 || a[2] & ~524288) fail(22);
        this.installFD(p, a[1], d, Boolean(a[2]));
        return a[1];
      }
      case 25: {
        const entry = p.fds.get(fd(0));
        if (!entry) fail(9);
        switch (a[1]) {
          case 0:
          case 1030:
            return this.addFD(p, entry.description, a[2], a[1] === 1030);
          case 1:
            return +entry.cloexec;
          case 2:
            entry.cloexec = Boolean(a[2] & 1);
            return 0;
          case 1033:
          case 1034: {
            const file = entry.description.file;
            if (!(file instanceof MemoryFile)) fail(22);
            return a[1] === 1033 ? file.addSeals(a[2]) : file.seals;
          }
          case 3:
            return entry.description.flags;
          case 4: {
            const desc = entry.description;
            if ((a[2] ^ desc.flags) & ~(0x800 | 3 | ARM64_LARGEFILE)) fail(22);
            if (
              (a[2] ^ desc.flags) & 0x800 &&
              !(desc.pipe || desc.udp || desc.unix || desc.counter)
            )
              fail(95);
            desc.flags = (desc.flags & ~0x800) | (a[2] & 0x800);
            return 0;
          }
          default:
            fail(22);
        }
      }
      case 29: { // Linux arm64 FIONBIO changes the shared open-file description.
        const d = this.descriptor(p, fd(0));
        // An interactive shell puts the terminal's modes back after a program
        // that a signal ended (TCSETSW). This terminal has no others.
        if (a[1] === 0x5403 && (d.stdin || d.stream)) return 0;
        if (a[1] !== 0x5421 || !(d.udp || d.unix || d.pipe || d.counter)) fail(25);
        const flag = m.read(a[2], 4).some(byte => byte !== 0);
        d.flags = flag ? d.flags | 0x800 : d.flags & ~0x800;
        return 0;
      }
      case 34: {
        const path = this.temporary(this.pathAt(p, fd(0), a[1]));
        if (path === null) fail(30);
        workspace(this.files.api, p.pid, op.mkdir, { path, offset: a[2] });
        this.changed(p, { path });
        return 0;
      }
      case 35:
        return workspace(this.files.api, p.pid, op.unlink, {
          path: this.own(p, this.pathAt(p, fd(0), a[1])),
          flags: a[2]
        }).value;
      case 36:
      case 37: {
        const path = this.temporary(this.pathAt(p, fd(n === 36 ? 1 : 2), a[n === 36 ? 2 : 3]));
        if (path === null) fail(30);
        if (n === 36) {
          workspace(this.files.api, p.pid, op.symlinkAt, { path, other: m.string(a[0]) });
          this.changed(p, { path, flags: AT_NOFOLLOW });
          return 0;
        }
        const old = this.temporary(this.pathAt(p, fd(0), a[1]));
        if (old === null) fail(18);
        return workspace(this.files.api, p.pid, op.link, { path: old, other: path }).value;
      }
      case 38:
      case 276: {
        const path = this.temporary(this.pathAt(p, fd(0), a[1])),
          other = this.temporary(this.pathAt(p, fd(2), a[3]));
        if (path === null || other === null) fail(18);
        return workspace(this.files.api, p.pid, op.rename, {
          path,
          other,
          flags: n === 276 ? a[4] : 0
        }).value;
      }
      case 47: {
        const d = this.descriptor(p, fd(0));
        const offset = s(2), length = s(3);
        if (a[1] !== 0 || offset < 0 || length <= 0 || !Number.isSafeInteger(offset + length)) fail(22);
        if (!(d.file instanceof MemoryFile)) fail(95);
        if (!(d.flags & 3)) fail(9);
        return d.file.resize(Math.max(d.file.size, offset + length));
      }
      case 46: {
        const d = this.descriptor(p, fd(0));
        if (d.file instanceof MemoryFile) return d.file.resize(s(1));
        if (!d.token) fail(30);
        workspace(this.files.api, p.pid, op.truncate, { token: d.token, offset: s(1) });
        this.changed(p, { token: d.token });
        return 0;
      }
      case 52: {
        const d = this.descriptor(p, fd(0));
        if (!d.token) fail(30);
        return workspace(this.files.api, p.pid, op.chmod, {
          token: d.token,
          flags: a[1]
        }).value;
      }
      case 53:
        return workspace(this.files.api, p.pid, op.chmodAt, {
          path: this.own(p, this.pathAt(p, fd(0), a[1])),
          flags: a[2]
        }).value;
      case 88: {
        const other = times(a[2] ? m.read(a[2], 32) : null);
        if (!a[1]) {
          const { token } = this.descriptor(p, fd(0));
          if (!token) fail(30);
          return workspace(this.files.api, p.pid, op.setTimes, { token, other }).value;
        }
        return workspace(this.files.api, p.pid, op.setTimesAt, {
          path: this.own(p, this.pathAt(p, fd(0), a[1])),
          other,
          flags: a[3] & AT_NOFOLLOW
        }).value;
      }
      case 82:
      case 83: {
        const d = this.descriptor(p, fd(0));
        if (!d.token) fail(22);
        return workspace(this.files.api, p.pid, op.sync, { token: d.token })
          .value;
      }
      case 48:
      case 439: {
        const f = this.file(p, this.pathAt(p, fd(0), a[1]));
        if (a[2] & 1 && !(f.mode & 0o111)) fail(13);
        if (a[2] & 2 && !f.temporary) fail(13);
        return 0;
      }
      case 49: {
        const path = this.pathAt(p, -100, a[0]);
        if ((this.file(p, path).mode & 0o170000) !== DIR) fail(20);
        p.fs.cwd = canonical('/', path);
        return 0;
      }
      case 56:
        return this.open(p, this.pathAt(p, fd(0), a[1]), a[2], a[3]);
      case 57:
        this.closeFD(p, fd(0));
        return 0;
      case 59: {
        if (a[1] & ~(524288 | 0x800)) fail(22);
        m.read(a[0], 8);
        const pipe = new Pipe(this.files);
        const x = this.addFD(
          p,
          { pipe, flags: a[1] & 0x800 },
          0,
          Boolean(a[1] & 524288)
        );
        let y;
        try {
          y = this.addFD(
            p,
            { pipe, flags: 1 | (a[1] & 0x800) },
            0,
            Boolean(a[1] & 524288)
          );
          m.write(a[0], concat(integer(x, 4), integer(y, 4)));
        } catch (e) {
          this.closeFD(p, x);
          if (y !== undefined) this.closeFD(p, y);
          throw e;
        }
        return 0;
      }
      case 61: {
        const d = this.descriptor(p, fd(0));
        if (d.token) {
          const { value, out } = workspace(this.files.api, p.pid, op.list, {
            token: d.token,
            limit: Math.min(4096, a[2])
          });
          m.write(a[1], out.subarray(0, value));
          return value;
        }
        if ((d.file?.mode & 0o170000) !== DIR) fail(20);
        d.dir ??= this.files.entries(p.pid, d.file.path);
        const bytes = d.dir;
        let end = d.offset;
        while (end < bytes.length) {
          const rec = new DataView(
            bytes.buffer,
            bytes.byteOffset + end
          ).getUint16(16, true);
          if (end + rec > d.offset + a[2]) break;
          end += rec;
        }
        if (end === d.offset && end < bytes.length) fail(22);
        m.write(a[1], bytes.subarray(d.offset, end));
        const n = end - d.offset;
        d.offset = end;
        return n;
      }
      case 62: {
        const d = this.descriptor(p, fd(0));
        if (d.token)
          return workspace(this.files.api, p.pid, op.seek, {
            token: d.token,
            offset: s(1),
            flags: a[2]
          }).value;
        if (!d.file) fail(29);
        const base = [0, d.offset, d.file.size][a[2]];
        if (
          base === undefined ||
          base + s(1) < 0 ||
          !Number.isSafeInteger(base + s(1))
        )
          fail(22);
        return (d.offset = base + s(1));
      }
      case 63:
        return this.read(p, fd(0), a[1], a[2]);
      case 64:
        return this.write(p, fd(0), a[1], a[2]);
      case 65:
      case 66: {
        let total = 0;
        if (a[2] > 1024) fail(22);
        for (let i = 0; i < a[2]; i++) {
          const ptr = m.word(a[1] + i * 16),
            len = m.word(a[1] + i * 16 + 8);
          const got = await (n === 65
            ? this.read(p, fd(0), ptr, len)
            : this.write(p, fd(0), ptr, len));
          total += got;
          if (got < len) break;
        }
        return total;
      }
      case 67:
        return this.read(p, fd(0), a[1], a[2], s(3));
      case 78: {
        const path = this.pathAt(p, fd(0), a[1]);
        let b;
        const relative = this.temporary(path);
        if (path === '/proc/self/exe') b = utf8.encode(p.path);
        else if (relative !== null) {
          const { value, out } = workspace(this.files.api, p.pid, op.readlinkAt, { path: relative, limit: PAGE });
          b = out.subarray(0, value);
        } else {
          const f = this.file(p, path, false);
          if ((f.mode & 0o170000) !== 0o120000) fail(22);
          b = f.bytes();
        }
        if (!a[3]) fail(22);
        b = b.subarray(0, count(a[3]));
        m.write(a[2], b);
        return b.length;
      }
      case 79: {
        const path = m.string(a[1]);
        if (!path && a[3] & 4096) return statfd(fd(0), a[2]);
        const file = this.file(p, this.pathAt(p, fd(0), a[1]), !(a[3] & 256));
        return this.stat(p, file, a[2]);
      }
      case 73:
        return this.poll(p, a[0], a[1], a[2], a[3]);
      case 80:
        return statfd(fd(0), a[1]);
      case 98:
        return p.group.futex(p, a);
      case 124:
        await new Promise((resolve) => setTimeout(resolve, 0));
        return 0;
      case 94:
        p.group.stop(a[0] & 255);
      case 93:
        p.exit = a[0] & 255;
        return 0;
      case 96:
        p.clearTid = a[0];
        return p.tid;
      case 293:
        return registration(p, a[0], a[1] >>> 0, a[2] >>> 0, a[3] >>> 0);
      case 99:
        if (a[1] !== 24) fail(22);
        p.robust = a[0];
        return 0;
      case 101:
      case 115: {
        if (n === 115 && (![0, 1].includes(a[0]) || a[1] & ~1)) fail(95);
        const view = new DataView(m.read(n === 101 ? a[0] : a[2], 16).buffer);
        const sec = view.getBigInt64(0, true),
          ns = view.getBigInt64(8, true);
        if (sec < 0n || ns < 0n || ns >= 1000000000n) fail(22);
        const absolute = n === 115 && a[1] === 1;
        const now = absolute && a[0] === 0 ? Date.now : () => performance.now();
        return sleepUntil(
          Number(sec) * 1000 + Number(ns) / 1e6 + (absolute ? 0 : now()),
          p.aborter.signal,
          now
        );
      }
      case 113: {
        if (![0, 1, 4, 5, 6, 7].includes(a[0])) fail(22);
        const ms = a[0] === 0 || a[0] === 5 ? Date.now() : performance.now();
        m.write(
          a[1],
          concat(
            integer(Math.floor(ms / 1000)),
            integer(Math.floor((ms % 1000) * 1e6))
          )
        );
        return 0;
      }
      case 129:
      case 130:
      case 131: {
        // kill, tkill, tgkill. A thread's signal goes to its process.
        const target = fd(n === 131 ? 1 : 0),
          signal = a[n === 131 ? 2 : 1];
        if (signal > 64) fail(22);
        const groups = [...this.groups.values()].filter((group) =>
          n === 129
            ? target <= 0 || group.pid === target
            : [...group.tasks].some((t) => t.tid === target)
        );
        if (!groups.length) fail(3);
        for (const group of groups) send(group, signal);
        return 0;
      }
      case 134: {
        if (a[0] < 1 || a[0] > 64 || a[3] !== 8 || [9, 19].includes(a[0]))
          fail(22);
        const old = p.actions.get(a[0]) || new Uint8Array(32);
        if (a[1]) {
          p.actions.set(a[0], m.read(a[1], 32));
          if (a[0] === SIGINT) p.settling = 0;
        }
        if (a[2]) m.write(a[2], old);
        return 0;
      }
      case 135: {
        if (a[3] !== 8) fail(22);
        const old = p.signalMask;
        if (a[1]) {
          const bits = new DataView(m.read(a[1], 8).buffer).getBigUint64(
            0,
            true
          );
          if (a[0] > 2) fail(22);
          p.signalMask = [old | bits, old & ~bits, bits][a[0]];
        }
        if (a[2]) m.write(a[2], integer(old));
        return 0;
      }
      case 139:
        return returned(p);
      case 155:
      case 156:
        if (a[0] !== 0 && a[0] !== p.pid) fail(3);
        return this.files.api.shell_pid();
      case 160: {
        const b = new Uint8Array(390);
        ['Linux', 'kagiroi', '6.1.0-kagiroi', '#1', 'aarch64', ''].forEach(
          (s, i) => b.set(utf8.encode(s), 65 * i)
        );
        m.write(a[0], b);
        return 0;
      }
      case 163:
        return this.limit(p, a[0], 0, a[1]);
      case 169: {
        const t = Date.now();
        if (a[0])
          m.write(
            a[0],
            concat(integer(Math.floor(t / 1000)), integer((t % 1000) * 1000))
          );
        if (a[1]) m.write(a[1], new Uint8Array(8));
        return 0;
      }
      case 172:
        return p.pid;
      case 178:
        return p.tid;
      case 173:
        return p.ppid;
      case 174:
      case 175:
        return BOOT_IDS.uid;
      case 176:
      case 177:
        return BOOT_IDS.gid;
      case 158:
        if (a[0] === 0) return 1;
        m.write(a[1], integer(BOOT_IDS.gid, 4));
        return 1;
      case 279: {
        if (a[1] & ~3) fail(22);
        const file = new MemoryFile(m.string(a[0]), this.fileQuota, Boolean(a[1] & 2));
        return this.addFD(
          p,
          { file, flags: 2, offset: 0 },
          0,
          Boolean(a[1] & 1)
        );
      }
      case 198:
        if (a[0] === 1) {
          const socket = this.unix.socket(a[1], a[2]);
          try {
            return this.addFD(p, socket, 0, Boolean(a[1] & 0x80000));
          } catch (error) {
            this.unix.close(socket);
            throw error;
          }
        }
        return this.addFD(
          p,
          this.network.descriptor(a[0], a[1], a[2]),
          0,
          Boolean(a[1] & 0x80000)
        );
      case 211:
      case 212: {
        const d = this.descriptor(p, fd(0));
        if (!d.unix) fail(95);
        return this.unix.message(p, d, a[1], a[2], n === 211, (fd) =>
          this.descriptor(p, fd)
        );
      }
      case 200:
      case 203:
      case 204:
      case 205:
      case 206:
      case 207: {
        const d = this.descriptor(p, fd(0));
        if (d.unix) {
          if (n === 203)
            return this.unix.connect(d, m, a[1], a[2], p.pid, p.aborter.signal);
          if (a[4] || a[5]) fail(95);
          if (n === 206) return this.unix.send(d, m.read(a[1], a[2]), a[3]);
          if (n === 207) {
            const bytes = await this.unix.receive(
              d,
              a[2],
              a[3],
              p.aborter.signal
            );
            m.write(a[1], bytes);
            return bytes.length;
          }
          fail(95);
        }
        if (!d.udp) fail(88);
        if (n === 200) return this.network.bindAt(d, m, a[1], a[2]);
        if (n === 203) return this.network.connect(d, m, a[1], a[2]);
        if (n === 204 || n === 205)
          return this.network.name(d, m, a[1], a[2], n === 205);
        if (n === 206)
          return this.network.send(d, m, a[1], a[2], a[3], a[4], a[5]);
        return this.network.recv(
          d,
          m,
          a[1],
          a[2],
          a[3],
          a[4],
          a[5],
          p.aborter.signal
        );
      }
      case 214: {
        if (a[0] === 0) return p.mem.brk;
        if (a[0] < p.mem.heapBase || a[0] > p.mem.heapBase + 32 * 1024 * 1024)
          return p.mem.brk;
        const old = up(p.mem.brk),
          end = up(a[0]);
        if (end > old) m.map(old, end - old, 3, true);
        else if (old > end) m.unmap(end, old - end);
        return (p.mem.brk = a[0]);
      }
      case 215:
        m.unmap(a[0], a[1]);
        if (a[0] >= 0x30000000 && a[0] < m.mapTop) m.mapTop = a[0];
        return 0;
      case 220:
        return this.fork(p, Number(r[0] & 0xffffffffn), a[1], a[2], a[4], a[3]);
      case 221: {
        const path = this.pathAt(p, -100, a[0]),
          args = m.strings(a[1]),
          env = m.strings(a[2]);
        await this.load(p, path, args, env);
        return null;
      }
      case 222: {
        const len = up(a[1]),
          prot = a[2],
          flags = a[3];
        const reservation = prot === 0 && (flags & 0x23) === 0x22;
        const limit = reservation ? MAX_RESERVATION : 64 * 1024 * 1024;
        if (!len || len > limit || a[5] % PAGE) fail(22);
        if ((flags & 3) !== 1 && (flags & 3) !== 2) fail(22);
        if ((flags & 3) === 1 && flags & 32) fail(95); // no shared anonymous backing across fork yet
        if (
          flags &
          ~(
            0x100000 |
            0x20000 |
            0x10000 |
            0x8000 |
            0x4000 |
            0x1000 |
            0x800 |
            0x20 |
            0x10 |
            3
          )
        )
          fail(95);
        let addr = a[0];
        if (flags & 16 || flags & 0x100000) {
          if (!addr || addr !== down(addr)) fail(22);
          if (flags & 0x100000)
            for (let pg = addr; pg < addr + len; pg += PAGE)
              if (m.permissions.has(pg)) fail(17);
        } else {
          const floor = 0x30000000,
            ceiling = 0x70000000;
          function vacant(start, limit) {
            let base = start;
            for (let pg = start; base + len <= limit; pg += PAGE) {
              if (m.permissions.has(pg)) base = pg + PAGE;
              else if (pg + PAGE >= base + len) return base;
            }
            return 0;
          }
          addr = vacant(m.mapTop, ceiling) || vacant(floor, ceiling);
          if (!addr) fail(12);
        }
        const file = flags & 32 ? null : this.descriptor(p, fd(4)).file;
        if (!(flags & 32) && !file?.bytes) fail(19);
        const shared = Boolean(flags & 1 && file instanceof MemoryFile);
        if (shared && prot & 2 && file.writeSealed) fail(1);
        if (shared && (file.mappings.has(m) || a[5] || len !== up(file.size)))
          fail(95);
        if (flags & 1 && file && prot & 2 && !shared) fail(13);
        if (reservation) m.reserve(addr, len);
        else m.map(addr, len, prot, true);
        if (!(flags & (16 | 0x100000))) p.mem.mapTop = up(addr + len);
        if (shared) file.map(m, addr, len);
        else if (file)
          m.write(addr, file.bytes().subarray(a[5], a[5] + len), true);
        return addr;
      }
      case 226:
        m.protect(a[0], a[1], a[2]);
        return 0;
      case 233:
        if ([0, 1, 2, 3].includes(a[2])) return 0;
        fail(22);
      case 260: {
        const selected = fd(0),
          any = selected === -1 || selected === 0;
        const candidates = [...p.children].filter(
          ([pid]) => any || pid === selected
        );
        if (!candidates.length) fail(10);
        let ready = candidates.find(([, s]) => s.status !== null);
        if (!ready) {
          if (a[2] & 1) return 0;
          await interruptible(
            Promise.race(candidates.map(([, s]) => s.promise)),
            p.aborter.signal
          );
          // Another thread can reap the same child while this one waits.
          return this.syscall(p, n, r);
        }
        const [id, state] = ready;
        if (a[1]) m.write(a[1], integer(state.status, 4));
        if (a[3]) m.write(a[3], new Uint8Array(144));
        p.children.delete(id);
        return id;
      }
      case 261:
        if (a[0] !== 0 && a[0] !== p.pid) fail(3);
        return this.limit(p, a[1], a[2], a[3]);
      case 278:
        return this.random(p, a[0], a[1]);
      default:
        this.unsupported.add(n);
        fail(38);
    }
  }
  limit(p, resource, newPtr, oldPtr) {
    if (newPtr) fail(1);
    const max =
      resource === 3
        ? 1024n * 1024n
        : resource === 7
          ? 1024n
          : 0xffffffffffffffffn;
    if (oldPtr) p.mem.write(oldPtr, concat(integer(max), integer(max)));
    return 0;
  }
  async drive(p) {
    let slices = 0;
    while (p.exit === undefined && !p.aborter.signal.aborted) {
      if (this.cancelled) throw Error('ジョブを終了しました。');
      if (++slices % (p.group.tasks.size > 1 ? 2 : 256) === 0)
        await new Promise((resolve) => setTimeout(resolve, 0));
      const m = p.mem,
        before = m.cpu.instruction_count(),
        compiled = m.jit.stats.compiled,
        failed = m.jit.stats.failed;
      if (p.aborter.signal.aborted) break;
      for (const file of m.sharedFiles) file.activate(m);
      selectThread(p);
      if (p.startRegisters) {
        const { stack, tls, setTLS } = p.startRegisters;
        m.cpu.start_thread(BigInt(stack), BigInt(tls), Number(setTLS));
        p.startRegisters = undefined;
      }
      if (p.pendingResult !== undefined) {
        m.cpu.result(p.pendingResult);
        p.pendingResult = undefined;
      }
      if (p.group.pending.size) {
        try {
          deliver(p);
        } catch (error) {
          if (!(error instanceof GuestError)) throw error;
          p.group.stop(128 + 11, 11);
        }
        if (p.aborter.signal.aborted) break;
      }
      const kind = m.cpu.run_slice(65536);
      this.compiled += m.jit.stats.compiled - compiled;
      this.jitFailures += m.jit.stats.failed - failed;
      this.instructions += Number(m.cpu.instruction_count() - before);
      if (this.instructions > this.commandLimit) this.exhausted();
      if (kind === 0) continue;
      if (kind !== 1)
        throw new Error(
          'AArch64 event ' +
            kind +
            ' at PC 0x' +
            m.cpu.reg(32).toString(16) +
            ' address 0x' +
            m.cpu.fault_address().toString(16)
        );
      const nr = Number(m.cpu.reg(8)),
        args = Array.from({ length: 6 }, (_, i) => m.cpu.reg(i));
      p.interrupted = null;
      if (WAITS.includes(nr)) p.settling = 0;
      try {
        const result = await this.syscall(p, nr, args);
        if (result !== null)
          p.pendingResult = BigInt.asUintN(64, BigInt(result));
      } catch (e) {
        if (!(e instanceof GuestError)) throw e;
        p.pendingResult = BigInt.asUintN(64, -BigInt(e.errno));
        if (e.errno === 4) p.interrupted = { number: nr, first: args[0] };
      }
    }
    return p.group.exitCode ?? p.exit;
  }
  // Ctrl+C reaches the shell and all it runs. The shell goes on with its next
  // line, a program without a handler ends.
  interrupt() {
    this.interrupts++;
    for (const group of [...this.groups.values()]) send(group, SIGINT);
  }
  // The same when a line used too much, whatever its programs handle.
  halt() {
    this.instructions = 0;
    for (const group of [...this.groups.values()])
      send(group, group.pid === this.files.api.shell_pid() ? SIGINT : SIGKILL);
  }
  async driveGroup(p) {
    const group = p.group;
    try {
      const code = await this.drive(p);
      group.retire(p);
      while (group.tasks.size) {
        await Promise.race([...group.tasks].map((t) => t.completion));
      }
      return group.exitCode ?? group.leaderExit ?? code;
    } catch (error) {
      group.stop(126);
      if (group.tasks.has(p)) group.retire(p);
      await Promise.allSettled([...group.tasks].map((t) => t.completion));
      throw error;
    }
  }
  async run(path, argv, env = BASE_ENV) {
    const p = {
      pid: this.files.api.shell_pid(),
      ppid: 0,
      fs: { cwd: '/' },
      children: new Map(),
      fds: new Map()
    };
    new ThreadGroup(p.pid).attach(p);
    this.groups.set(p.pid, p.group);
    this.addFD(p, { stdin: true, offset: 0, flags: 0 });
    this.addFD(p, { stream: 1, flags: 1 });
    this.addFD(p, { stream: 2, flags: 1 });
    if (!this.files.api.grant(0, p.pid)) fail(13);
    try {
      await this.load(p, path, argv, env);
      return await this.driveGroup(p);
    } finally {
      this.cancelled = true;
      this.cleanup(p);
    }
  }
}
function concat(a, b) {
  const c = new Uint8Array(a.length + b.length);
  c.set(a);
  c.set(b, a.length);
  return c;
}
