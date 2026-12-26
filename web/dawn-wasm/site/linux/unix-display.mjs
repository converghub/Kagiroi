// The ELF ABI uses LP64 iovec/msghdr/cmsghdr. The display protocol and
// compositor below those records are the same as for direct Wasm clients.
import { DisplayWire, DisplayErrno } from '../wayland.mjs';
import { GuestError, up } from './machine.mjs';
import { waitFor } from './wait.mjs';

const LIMIT = 4 * 1024 * 1024;
const fail = (n) => {
  throw new GuestError(n);
};
export class MemoryFile {
  constructor(name, quota, allowSealing = false) {
    this.seals = allowSealing ? 0 : 1;
    this.quota = quota;
    this.refs = 0;
    this.path = '/memfd:' + name;
    this.mode = 0o100600;
    this.data = new Uint8Array();
    this.mappings = new Map();
  }
  retain() {
    this.refs++;
    return this;
  }
  release() {
    if (--this.refs === 0) {
      this.quota.bytes -= this.size;
      this.data = new Uint8Array();
    }
  }
  get size() {
    return this.data.length;
  }
  addSeals(bits) {
    if (bits & ~31) fail(22);
    if (this.seals & 1) fail(1);
    if (bits & 8 && [...this.mappings.values()].some(m => m.mayWrite)) fail(16);
    this.seals |= bits;
    return 0;
  }
  get writeSealed() {
    return Boolean(this.seals & (8 | 16));
  }
  resize(size) {
    if (!Number.isSafeInteger(size) || size < 0 || size > LIMIT) fail(27);
    if (size === this.size) return 0;
    if ((size < this.size && this.seals & 2) || (size > this.size && this.seals & 4)) fail(1);
    if (this.mappings.size && size < this.size) fail(16);
    if (this.quota.bytes - this.size + size > 64 * 1024 * 1024) fail(12);
    const bytes = new Uint8Array(size);
    this.flushMapping();
    this.quota.bytes += size - this.size;
    bytes.set(this.data.subarray(0, size));
    this.data = bytes;
    return 0;
  }
  read(off, n) {
    n = Math.min(n, Math.max(0, this.size - off));
    if (!n) return new Uint8Array();
    const out = this.data.slice(off, off + n);
    if (this.mapping && off < this.mapping.length) {
      const covered = Math.min(n, this.mapping.length - off);
      this.mapping.mem.copy(this.mapping.addr + off, out.subarray(0, covered), 0, false);
    }
    return out;
  }
  bytes() {
    return this.read(0, this.size);
  }
  put(off, bytes) {
    if (this.writeSealed) fail(1);
    if (off + bytes.length > this.size) this.resize(off + bytes.length);
    this.data.set(bytes, off);
    if (this.mapping && off < this.mapping.length) {
      const covered = Math.min(bytes.length, this.mapping.length - off);
      this.mapping.mem.write(this.mapping.addr + off, bytes.subarray(0, covered), true);
    }
    return bytes.length;
  }
  map(mem, addr, length, mayWrite = !this.writeSealed) {
    if (this.mappings.has(mem) || length > up(this.size)) fail(95);
    this.retain();
    this.mappings.set(mem, { mem, addr, length, mayWrite });
    mem.sharedFiles.add(this);
    this.activate(mem);
  }
  flushMapping() {
    if (this.mapping)
      this.mapping.mem.copy(this.mapping.addr, this.data.subarray(0, this.mapping.length), 0, false);
  }
  activate(mem) {
    const next = this.mappings.get(mem);
    if (next === this.mapping) return;
    this.flushMapping();
    next.mem.write(next.addr, this.data.subarray(0, next.length), true);
    this.mapping = next;
  }
  detach(mem) {
    if (this.mapping?.mem === mem) {
      this.flushMapping();
      this.mapping = null;
    }
    this.mappings.delete(mem);
    mem.sharedFiles.delete(this);
    this.release();
  }
}

export class UnixDisplay {
  constructor(module, present, onClose) {
    this.module = module;
    this.present = present;
    this.onClose = onClose;
    this.live = 0;
    this.connected = 0;
    this.nextSurface = 0;
    this.active = null;
  }
  socket(type, protocol) {
    if ((type & ~0x80800) !== 1 || protocol) fail(93);
    if (this.live >= 32) fail(24);
    this.live++;
    return {
      unix: true,
      flags: 2 | (type & 0x800),
      refs: 0,
      waiters: new Set()
    };
  }
  async connect(d, mem, addr, len, pid, signal) {
    if (d.wire || d.connecting) fail(106);
    if (len < 3 || len > 110) fail(22);
    const a = mem.read(addr, len);
    if (a[0] !== 1 || a[1] !== 0) fail(97);
    const name = a.subarray(2);
    const path = new TextDecoder().decode(
      name.subarray(0, name.includes(0) ? name.indexOf(0) : name.length)
    );
    if (path !== '/run/user/0/wayland-0') fail(2);
    d.connecting = true;
    try {
      const { exports: api } = await WebAssembly.instantiate(this.module);
      if (signal.aborted || d.closed) fail(4);
      if (!api.wl_open(pid)) fail(111);
      d.inputToken = ++this.nextSurface;
      this.connected++;
      d.wire = new DisplayWire(api, frame => {
        this.active = d;
        this.present({ ...frame, inputToken: d.inputToken });
      });
      return 0;
    } finally {
      d.connecting = false;
    }
  }
  pointer({ inputToken, op, x, y, button }) {
    const d = this.active;
    if (!d || d.inputToken !== inputToken || ![op,x,y,button].every(Number.isSafeInteger)) return;
    if (d.wire.api.wl_pointer_input(op, x, y, button, performance.now() >>> 0))
      for (const ready of d.waiters) ready();
  }
  close(d) {
    if (d.wire) this.connected--;
    if (this.active === d) {
      this.active = null;
      this.onClose(d.inputToken);
    }
    d.closed = true;
    this.live--;
    for (const file of d.wire?.mappings.values() || []) file.release();
    d.wire = null;
    for (const ready of d.waiters) ready();
  }
  send(d, bytes, flags, file) {
    if (flags & ~(0x40 | 0x4000)) fail(95);
    if (!d.wire) fail(107);
    let key = 0;
    if (file) {
      if (d.wire.mappings.size >= 128) fail(24);
      key = d.wire.mappings.size + 1;
      d.wire.mappings.set(key, file.retain());
    }
    try {
      const count = d.wire.send(bytes, key);
      for (const ready of d.waiters) ready();
      return count;
    } catch (e) {
      if (e instanceof DisplayErrno) fail(e.errno);
      throw e;
    }
  }
  async receive(d, len, flags, signal) {
    if (flags & ~(0x40 | 0x40000000)) fail(95);
    if (!len) return new Uint8Array();
    for (;;) {
      if (!d.wire) fail(d.closed ? 9 : 107);
      const api = d.wire.api,
        count = api.wl_recv(len);
      if (count)
        return new Uint8Array(api.memory.buffer, api.wl_input(), count).slice();
      if (flags & 0x40 || d.flags & 0x800) fail(11);
      await waitFor(d.waiters, signal);
    }
  }
  async message(p, d, ptr, flags, sending, descriptor) {
    const mem = p.mem,
      v = new DataView(mem.read(ptr, 56).buffer);
    const iov = Number(v.getBigUint64(16, true)),
      n = Number(v.getBigUint64(24, true));
    if (n < 1 || n > 64 || (sending && v.getUint32(8, true))) fail(95);
    const vectors = [];
    let total = 0;
    for (let i = 0; i < n; i++) {
      const base = mem.word(iov + i * 16),
        len = mem.word(iov + i * 16 + 8);
      total += len;
      if (total > 65536) fail(90);
      vectors.push([base, len]);
    }
    if (sending) {
      let file = null;
      const control = Number(v.getBigUint64(32, true)),
        controlLen = Number(v.getBigUint64(40, true));
      if (controlLen) {
        if (controlLen < 20 || controlLen > 24) fail(95);
        const c = new DataView(mem.read(control, controlLen).buffer);
        if (
          c.getBigUint64(0, true) !== 20n ||
          c.getUint32(8, true) !== 1 ||
          c.getUint32(12, true) !== 1
        )
          fail(95);
        file = descriptor(c.getInt32(16, true)).file;
        if (!(file instanceof MemoryFile)) fail(9);
      }
      const bytes = new Uint8Array(total);
      let off = 0;
      for (const [base, len] of vectors) {
        bytes.set(mem.read(base, len), off);
        off += len;
      }
      return this.send(d, bytes, flags, file);
    }
    const bytes = await this.receive(d, total, flags, p.aborter.signal);
    let off = 0;
    for (const [base, len] of vectors) {
      const part = bytes.subarray(off, off + len);
      if (part.length) mem.write(base, part);
      off += part.length;
    }
    mem.write(ptr + 8, new Uint8Array(4));
    mem.write(ptr + 40, new Uint8Array(12));
    return bytes.length;
  }
}
