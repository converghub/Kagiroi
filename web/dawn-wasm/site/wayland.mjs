// Each native client gets private descriptors and a separate DisplayOS Wasm
// instance. Only an accepted wl_surface.commit can export pixels to the page.
const LIMIT = 4 * 1024 * 1024;
const path = new TextEncoder().encode('/run/user/0/wayland-0');
export class DisplayErrno extends Error {
  constructor(n) {
    super();
    this.errno = n;
  }
}
function requireValue(ok, errno = 22) {
  if (!ok) throw new DisplayErrno(errno);
}

export class DisplayWire {
  constructor(service, present) {
    this.api = service;
    this.present = present;
    this.mappings = new Map();
    this.pending = new Uint8Array();
    this.pendingHandles = [];
  }
  send(bytes, handle = 0) {
    const len = bytes.length;
    requireValue(len + this.pending.length <= 65536, 90);
    if (handle) {
      requireValue(this.pendingHandles.length < 32, 24);
      this.pendingHandles.push(handle);
    }
    const input = new Uint8Array(this.pending.length + len);
    input.set(this.pending);
    input.set(bytes, this.pending.length);
    let pos = 0;
    while (input.length - pos >= 8) {
      const size = new DataView(input.buffer, pos).getUint16(6, true);
      requireValue(size >= 8 && !(size % 4), 71);
      if (input.length - pos < size) break;
      const wire = this.api.wl_input();
      new Uint8Array(this.api.memory.buffer, wire, size).set(
        input.subarray(pos, pos + size)
      );
      // Stream ancillary descriptors belong to the next request with an fd
      // argument. Earlier messages can share the very same sendmsg.
      const token = this.pendingHandles[0] || 0;
      const object = new DataView(input.buffer, pos).getUint32(0, true);
      const backing = this.api.wl_pool_handle(object) || token;
      const result = this.api.wl_request(
        size, token, backing ? this.mappings.get(backing).size : 0,
        Math.floor(performance.now()) >>> 0
      );
      requireValue(result, 71);
      if (result === 2) this.pendingHandles.shift();
      pos += size;
      if (this.api.wl_take_frame()) {
        const [key, offset, width, height, stride, format] = new Uint32Array(
          this.api.memory.buffer,
          wire,
          6
        );
        const map = this.mappings.get(key);
        requireValue(
          map &&
            width * height * 4 <= LIMIT &&
            offset + (height - 1) * stride + width * 4 <= map.size,
          14
        );
        const rgba = new Uint8ClampedArray(width * height * 4);
        for (let row = 0; row < height; row++) {
          const src = map.read(offset + row * stride, width * 4);
          for (let x = 0; x < src.length; x += 4) {
            const i = row * width * 4 + x,
              alpha = format === 0 ? src[x + 3] : 255;
            const scale = alpha ? 255 / alpha : 0;
            rgba[i] = src[x + 2] * scale;
            rgba[i + 1] = src[x + 1] * scale;
            rgba[i + 2] = src[x] * scale;
            rgba[i + 3] = alpha;
          }
        }
        const titleSize = this.api.wl_frame_title();
        const title = new TextDecoder().decode(new Uint8Array(this.api.memory.buffer, this.api.wl_input(), titleSize));
        this.present({ width, height, rgba, title });
      }
    }
    this.pending = input.slice(pos);
    return len;
  }
}

export class WaylandSocket {
  constructor(service, process, present) {
    this.api = service;
    this.process = process;
    this.wire = new DisplayWire(service, present);
    this.files = new Map();
    this.next = 3;
    this.allocated = 0;
  }
  view(ptr, len) {
    const mem = this.process().memory.buffer;
    requireValue(ptr <= mem.byteLength && len <= mem.byteLength - ptr, 14);
    return new Uint8Array(mem, ptr, len);
  }
  words(ptr, len) {
    const bytes = this.view(ptr, len);
    return new DataView(bytes.buffer, bytes.byteOffset, len);
  }
  get(fd, kind) {
    const d = this.files.get(fd);
    requireValue(d, 9);
    requireValue(d.kind === kind, 22);
    return d;
  }
  add(kind) {
    requireValue(this.next < 256, 24);
    const fd = this.next++;
    this.files.set(fd, { kind, fd, size: 0, addr: 0 });
    return fd;
  }
  send(fd, ptr, len, handle = 0) {
    requireValue(this.get(fd, 'socket').connected, 107);
    return this.wire.send(this.view(ptr, len), handle);
  }
  syscall(n, a, b, c, d, e, f) {
    try {
      switch (n) {
        case 198:
          requireValue(a === 1, 97);
          requireValue((b & ~0x80800) === 1 && c === 0, 93);
          requireValue(!this.socket, 24);
          return (this.socket = this.add('socket'));
        case 203: {
          const socket = this.get(a, 'socket');
          requireValue(!socket.connected, 106);
          requireValue(c >= 2 + path.length && c <= 110, 22);
          const addr = this.view(b, c);
          requireValue(
            addr[0] === 1 &&
              addr[1] === 0 &&
              path.every((v, i) => v === addr[i + 2]) &&
              (addr.length === path.length + 2 || addr[2 + path.length] === 0),
            2
          );
          socket.connected = true;
          return 0;
        }
        case 279:
          requireValue((b & ~1) === 0);
          return this.add('shm');
        case 46: {
          const map = this.get(a, 'shm');
          requireValue(b > 0 && b <= LIMIT && !map.addr);
          map.size = b;
          return 0;
        }
        case 222: {
          const map = this.get(e, 'shm');
          requireValue(
            !a &&
              b === map.size &&
              b > 0 &&
              c === 3 &&
              d === 1 &&
              !f &&
              !map.addr,
            95
          );
          requireValue(this.allocated + b <= LIMIT, 12);
          map.addr = this.process().browser_map_shared(b);
          requireValue(map.addr > 0, 12);
          this.allocated += b;
          this.wire.mappings.set(e, {
            size: map.size,
            read: (off, n) => this.view(map.addr + off, n)
          });
          return map.addr;
        }
        case 206:
          requireValue(!d && !e && !f, 95);
          return this.send(a, b, c);
        case 211: {
          requireValue(!c, 95);
          const hdr = this.words(b, 56);
          requireValue(
            !hdr.getBigUint64(0, true) &&
              hdr.getBigUint64(24, true) === 1n &&
              hdr.getBigUint64(40, true) === 16n,
            95
          );
          const iov = this.words(Number(hdr.getBigUint64(16, true)), 16),
            control = this.words(Number(hdr.getBigUint64(32, true)), 16);
          requireValue(
            control.getUint32(0, true) === 16 &&
              control.getUint32(4, true) === 1 &&
              control.getUint32(8, true) === 1
          );
          const map = this.get(control.getUint32(12, true), 'shm');
          requireValue(map.addr > 0, 9);
          return this.send(
            a,
            Number(iov.getBigUint64(0, true)),
            Number(iov.getBigUint64(8, true)),
            map.fd
          );
        }
        case 207: {
          requireValue(this.get(a, 'socket').connected, 107);
          requireValue(!d && !e && !f, 95);
          const dest = this.view(b, c);
          if (!c) return 0;
          const count = this.api.wl_recv(c);
          requireValue(count > 0, 11);
          dest.set(
            new Uint8Array(this.api.memory.buffer, this.api.wl_input(), count)
          );
          return count;
        }
        case 73: {
          requireValue(b === 1 && !d, 95);
          const item = this.words(a, 8),
            fd = item.getInt32(0, true),
            flags = item.getInt16(4, true);
          const revents = this.files.get(fd)?.connected
            ? flags & (4 | (this.api.wl_pending() ? 1 : 0))
            : 32;
          item.setInt16(6, revents, true);
          return Number(!!revents);
        }
        case 57:
          return this.files.delete(a) ? 0 : -9;
        default:
          return -38;
      }
    } catch (error) {
      if (error instanceof DisplayErrno) return -error.errno;
      throw error;
    }
  }
}
