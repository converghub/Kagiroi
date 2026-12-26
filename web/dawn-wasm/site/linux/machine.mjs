// AArch64 user address space. Only Linux processes enter the instruction core.
const PAGE = 4096;
const LIMIT = 2 ** 38;
const MAX_SEGMENT = 64 * 1024 * 1024;
export const MAX_RESERVATION = 128 * 1024 * 1024;
const MAX_VIRTUAL_PAGES = (512 * 1024 * 1024) / PAGE;
export const utf8 = new TextEncoder();
const decoder = new TextDecoder();
export const down = (address) => Math.floor(address / PAGE) * PAGE;
export const up = (address) => Math.ceil(address / PAGE) * PAGE;

export class GuestError extends Error {
  constructor(errno) {
    super('errno ' + errno);
    this.errno = errno;
  }
}
export function checkRange(address, length) {
  if (
    !Number.isSafeInteger(address) ||
    !Number.isSafeInteger(length) ||
    address < PAGE ||
    length < 0 ||
    address > LIMIT - length
  )
    throw new GuestError(14);
}

export class AddressSpace {
  constructor(instance, budget) {
    this.budget = budget;
    this.cpu = instance.exports;
    this.cpu.initialize();
    this.view = new Uint8Array(this.cpu.memory.buffer);
    this.permissions = new Map();
    this.sharedFiles = new Set();
  }
  get ram() {
    if (this.view.buffer !== this.cpu.memory.buffer)
      this.view = new Uint8Array(this.cpu.memory.buffer);
    return this.view;
  }
  releaseOverlaps(start, length) {
    const end = start + up(length);
    const overlaps = [...this.sharedFiles].filter((f) => {
      const m = f.mappings.get(this);
      return start < m.addr + m.length && m.addr < end;
    });
    if (
      overlaps.some(
        (f) =>
          start > f.mappings.get(this).addr ||
          end < f.mappings.get(this).addr + f.mappings.get(this).length
      )
    )
      throw new GuestError(95);
    for (const file of overlaps) file.detach(this);
  }
  map(address, length, prot, zero = false) {
    checkRange(address, length);
    if (address !== down(address) || length > MAX_SEGMENT || prot & ~7)
      throw new GuestError(22);
    if (!length) return;
    if (!this.cpu.can_map(BigInt(address), length, this.budget()))
      throw new GuestError(12);
    this.releaseOverlaps(address, length);
    for (let va = address; va < up(address + length); va += PAGE) {
      if (!this.cpu.map_page(BigInt(va), prot)) throw new GuestError(12);
      this.permissions.set(va, prot);
      if (zero) {
        const p = this.cpu.host_pointer(BigInt(va), 0);
        this.ram.fill(0, p, p + PAGE);
      }
    }
    this.cpu.flush(BigInt(address), BigInt(up(address + length)));
  }
  // glibc reserves aligned arenas with anonymous PROT_NONE. Until a page
  // becomes accessible, only the virtual reservation consumes resources.
  reserve(address, length) {
    checkRange(address, length);
    if (address !== down(address) || length > MAX_RESERVATION)
      throw new GuestError(22);
    let count = this.permissions.size;
    for (let va = address; va < address + length; va += PAGE)
      if (!this.permissions.has(va)) count++;
    if (count > MAX_VIRTUAL_PAGES) throw new GuestError(12);
    this.unmap(address, length);
    for (let va = address; va < address + length; va += PAGE)
      this.permissions.set(va, 0);
  }
  protect(address, length, prot) {
    checkRange(address, length);
    if (address !== down(address) || length > MAX_RESERVATION || prot & ~7)
      throw new GuestError(22);
    for (let va = address; va < address + length; va += PAGE) {
      if (!this.permissions.has(va)) throw new GuestError(12);
    }
    if (!length) return;
    if (prot & 2) {
      for (const file of this.sharedFiles) {
        const mapping = file.mappings.get(this);
        if (!mapping.mayWrite && address < mapping.addr + mapping.length && mapping.addr < address + length)
          throw new GuestError(13);
      }
    }
    if (prot && !this.cpu.can_map(BigInt(address), length, this.budget()))
      throw new GuestError(12);
    for (let va = address; va < address + length; va += PAGE) {
      // A previously accessible page retains its backing across PROT_NONE.
      // A fresh page materialized by map_page is zero-filled by the allocator.
      if (prot || this.cpu.host_pointer(BigInt(va), 0)) {
        if (!this.cpu.map_page(BigInt(va), prot)) throw new GuestError(12);
      }
      this.permissions.set(va, prot);
    }
    this.cpu.flush(BigInt(address), BigInt(up(address + length)));
  }
  unmap(address, length) {
    checkRange(address, length);
    if (address !== down(address) || !length || length > MAX_RESERVATION)
      throw new GuestError(22);
    this.releaseOverlaps(address, length);
    for (let va = address; va < address + length; va += PAGE) {
      this.cpu.unmap_page(BigInt(va));
      this.permissions.delete(va);
    }
    this.cpu.flush(BigInt(address), BigInt(up(address + length)));
  }
  copy(address, bytes, access, intoGuest) {
    if (access !== 0 && this.sharedFiles.size) {
      for (const file of this.sharedFiles) {
        const m = file.mappings.get(this);
        if (address < m.addr + m.length && m.addr < address + bytes.length)
          file.activate(this);
      }
    }
    if (!bytes.length) return;
    checkRange(address, bytes.length);
    for (let off = 0; off < bytes.length; ) {
      const va = address + off,
        n = Math.min(PAGE - (va % PAGE), bytes.length - off);
      const p = this.cpu.host_pointer(BigInt(va), access);
      if (!p) throw new GuestError(14);
      if (intoGuest) this.ram.set(bytes.subarray(off, off + n), p);
      else bytes.set(this.ram.subarray(p, p + n), off);
      off += n;
    }
  }
  read(address, length) {
    if (!Number.isSafeInteger(length) || length < 0 || length > MAX_SEGMENT)
      throw new GuestError(22);
    const bytes = new Uint8Array(length);
    this.copy(address, bytes, 1, false);
    return bytes;
  }
  write(address, bytes, initializing = false) {
    this.copy(address, bytes, initializing ? 0 : 2, true);
  }
  string(address, limit = 4096, tooLong = 36) {
    const parts = [];
    for (let n = 0; n < limit; ) {
      const count = Math.min(PAGE - ((address + n) % PAGE), limit - n),
        part = this.read(address + n, count);
      const end = part.indexOf(0);
      if (end >= 0) {
        parts.push(...part.subarray(0, end));
        return decoder.decode(Uint8Array.from(parts));
      }
      parts.push(...part);
      n += count;
    }
    throw new GuestError(tooLong);
  }
  word(address) {
    return Number(
      new DataView(this.read(address, 8).buffer).getBigUint64(0, true)
    );
  }
  strings(address) {
    const strings = [];
    if (!address) return strings;
    let remaining = 128 * 1024;
    for (let i = 0; i < 256; i++) {
      const p = this.word(address + i * 8);
      if (!p) return strings;
      const value = this.string(p, remaining, 7);
      remaining -= utf8.encode(value).length + 1;
      strings.push(value);
    }
    throw new GuestError(7);
  }
}

// Validate all loadable segments before changing the address space.
export function loadELF(memory, file, dynamicBase) {
  const bytes = file.bytes();
  const [kind, initialPc, phoff, entsize, num] = file.header();
  const d = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const u32 = (o) => d.getUint32(o, true),
    u64 = (o) => Number(d.getBigUint64(o, true));
  const invalid = () => {
    throw new GuestError(8);
  };
  if (entsize !== 56 || bytes[6] !== 1) invalid();
  const bias = kind === 3 ? dynamicBase : 0;
  if (!num || num > 512 || phoff > bytes.length - num * 56) invalid();
  const segments = [],
    pages = new Map();
  let interp = null,
    phdr = 0,
    end = 0;
  for (let i = 0; i < num; i++) {
    const h = phoff + i * 56,
      t = u32(h),
      flags = u32(h + 4),
      off = u64(h + 8),
      va = bias + u64(h + 16),
      sz = u64(h + 32),
      len = u64(h + 40);
    if (t !== 1 && t !== 3) continue;
    if (off > bytes.length || sz > bytes.length - off) invalid();
    if (t === 3) {
      const path = bytes.subarray(off, off + sz);
      if (
        interp !== null ||
        sz < 2 ||
        sz > 4096 ||
        path[0] !== 47 ||
        path.indexOf(0) !== sz - 1
      )
        invalid();
      interp = decoder.decode(path.subarray(0, -1));
      continue;
    }
    if (!len) continue;
    if (
      sz > len ||
      len > MAX_SEGMENT ||
      va % PAGE !== off % PAGE ||
      va < PAGE ||
      va > LIMIT - len
    )
      invalid();
    if (phoff >= off && phoff + num * 56 <= off + sz) phdr = va + phoff - off;
    end = Math.max(end, va + len);
    const prot =
      (flags & 4 ? 1 : 0) | (flags & 2 ? 2 : 0) | (flags & 1 ? 4 : 0);
    for (let pg = down(va); pg < va + len; pg += PAGE) {
      if (memory.permissions.has(pg)) invalid();
      pages.set(pg, (pages.get(pg) || 0) | prot);
      if (pages.size > (96 * 1024 * 1024) / PAGE) throw new GuestError(12);
    }
    segments.push({ va, off, sz });
  }
  const entry = bias + initialPc;
  if (!phdr || !(pages.get(down(entry)) & 4)) invalid();
  for (const [pg, prot] of pages) memory.map(pg, PAGE, prot);
  for (const { va, off, sz } of segments)
    memory.write(va, bytes.subarray(off, off + sz), true);
  return { entry, bias, phdr, num, interp, end: up(end) };
}

export function initialStack(
  memory,
  layout,
  program,
  main,
  interp,
  args,
  environment,
  ids
) {
  const [start, end, top] = layout;
  memory.map(start, end - start, 3);
  let cursor = top;
  const put = (bytes) => {
    cursor -= bytes.length;
    if (cursor < start) throw new GuestError(7);
    memory.write(cursor, bytes);
    return cursor;
  };
  const string = (s) => put(utf8.encode(s + '\0'));
  const argv = args.map(string),
    env = environment.map(string);
  const filename = string(program),
    platform = string('aarch64'),
    random = put(crypto.getRandomValues(new Uint8Array(16)));
  const aux = [
    3,
    main.phdr,
    4,
    56,
    5,
    main.num,
    6,
    PAGE,
    7,
    interp?.bias || 0,
    8,
    0,
    9,
    main.entry,
    11,
    ids.uid,
    12,
    ids.uid,
    13,
    ids.gid,
    14,
    ids.gid,
    15,
    platform,
    16,
    3,
    17,
    100,
    23,
    0,
    25,
    random,
    26,
    0,
    31,
    filename,
    0,
    0
  ];
  const words = [argv.length, ...argv, 0, ...env, 0, ...aux];
  cursor = Math.floor((cursor - words.length * 8) / 16) * 16;
  if (cursor < start) throw new GuestError(7);
  const bytes = new Uint8Array(words.length * 8),
    view = new DataView(bytes.buffer);
  words.forEach((w, i) => view.setBigUint64(i * 8, BigInt(w), true));
  memory.write(cursor, bytes);
  return cursor;
}
