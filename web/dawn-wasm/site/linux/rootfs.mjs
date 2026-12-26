import { GuestError, utf8 } from './machine.mjs';
export class BootFiles {
  constructor(api, bells, deferred, base = 0) {
    this.deferred = deferred;
    this.base = base;
    this.api = api;
    this.bells = bells;
  }
  path(path) {
    const bytes = utf8.encode(path);
    if (bytes.length > 4095 || path.includes('\0')) throw new GuestError(36);
    new Uint8Array(
      this.api.memory.buffer,
      this.api.path_buffer(),
      bytes.length
    ).set(bytes);
    return bytes.length;
  }
  get(pid, path, follow = true) {
    const ptr = this.api.lookup(pid, this.path(path), Number(follow));
    if (!ptr) throw new GuestError(2);
    const [mode, offset, size] = new Uint32Array(
      this.api.memory.buffer,
      ptr,
      3
    );
    const body = this.deferred?.get(offset - this.base, size);
    const file = {
      path,
      mode,
      size: body?.size ?? size,
      bytes: body?.bytes ?? (() => new Uint8Array(this.api.memory.buffer, offset, size))
    };
    file.header = () => {
      const p = this.api.elf_header(pid, offset, size);
      if (!p) throw new GuestError(8);
      return [...new BigUint64Array(this.api.memory.buffer, p, 5)].map(Number);
    };
    return file;
  }
  entries(pid, path) {
    const p = this.api.directory(pid, this.path(path));
    if (!p) throw new GuestError(20);
    const [, offset, len] = new Uint32Array(this.api.memory.buffer, p, 3);
    return new Uint8Array(this.api.memory.buffer, offset, len).slice();
  }
  stack() {
    const p = this.api.stack_layout(0x7fffeff0, 256);
    if (!p) throw new Error('IOOS stack layout');
    return [...new Uint32Array(this.api.memory.buffer, p, 3)];
  }
}
export async function checked(url, record) {
  const res = await fetch(url, { integrity: record.integrity, redirect:'error' });
  if (!res.ok) throw new Error(url + ' HTTP ' + res.status);
  return res;
}
// The files that make one archive when put one after the other: the basic
// commands of this system, then the boot image's own archive.
export function parts({ commands, archive }) {
  const rootfs = { name: 'rootfs.cpio', ...archive };
  return commands ? [{ name: 'commands.cpio', ...commands }, rootfs] : [rootfs];
}
export async function mount(root, config, notify) {
  const demand = config.demand && globalThis.crossOriginIsolated &&
    typeof Worker === 'function' && typeof SharedArrayBuffer === 'function' &&
    typeof DecompressionStream === 'function' && typeof AbortSignal.timeout === 'function';
  const bells = new Map();
  const [{instance}, source] = await Promise.all([
    WebAssembly.instantiateStreaming(checked(new URL('linux.wasm', root), config.service), {
      dawn: {
        nonce: () => crypto.getRandomValues(new BigUint64Array(1))[0] || 1n,
        signal: (id) => bells.get(id)?.()
      }
    }),
    demand ? import('./demand.mjs').then(m=>m.prepare(root,config))
           : Promise.all(parts(config).map((part) => checked(new URL(part.name, root), part)))
  ]);
  const api = instance.exports;
  const total = parts(config).reduce((sum, { size }) => sum + size, 0);
  const p = api.reserve_archive(demand ? source.bytes.length : total);
  if (!p) throw new Error('rootfs 用メモリを確保できません。');
  if (demand) {
    new Uint8Array(api.memory.buffer, p, source.bytes.length).set(source.bytes);
    if (!api.mount_archive()) throw Error('rootfs をマウントできません。');
    notify(100);
    return new BootFiles(api, bells, source.files, p);
  }
  let offset = 0,
    reported = -1;
  for (const { body } of source) {
    const reader = body.getReader();
    while (true) {
      const { value, done } = await reader.read();
      if (done) break;
      if (offset + value.length > total) throw new Error('rootfs size');
      new Uint8Array(api.memory.buffer, p + offset, value.length).set(value);
      offset += value.length;
      const percent = Math.floor((100 * offset) / total);
      if (percent !== reported) {
        notify(percent);
        reported = percent;
      }
    }
  }
  if (offset !== total || api.mount_archive() === 0)
    throw new Error('rootfs をマウントできません。');
  return new BootFiles(api, bells);
}
