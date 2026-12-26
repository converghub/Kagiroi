// SPDX-License-Identifier: MIT
import { checkBuffer } from './runtime/files.js';
export function installFileSupport(api) {
  for (const name of ['FileTimeToLocalFileTime', 'LocalFileTimeToFileTime'])
    api.add('kernel32.dll', name, 2, (from, to) => {
      if (!from || !to) return api.fail(87);
      checkBuffer(api.m, from, 8, 'r');
      checkBuffer(api.m, to, 8);
      api.m.write(to, api.m.read(from, 8));
      return 1;
    });
  for (const [name, direction] of [
    ['SystemTimeToTzSpecificLocalTime', -1],
    ['TzSpecificLocalTimeToSystemTime', 1]
  ])
    api.add('kernel32.dll', name, 3, (zone, from, to) => {
      if (!from || !to) return api.fail(87);
      let bias = 0;
      if (zone) {
        checkBuffer(api.m, zone, 172, 'r');
        if (api.m.u16(zone + 70) || api.m.u16(zone + 154)) return api.fail(50);
        bias = api.m.i32(zone);
      }
      const temp = api.p.heap.alloc(8, true);
      if (!temp) return api.fail(8);
      try {
        if (!api.lookup('kernel32.dll', 'SystemTimeToFileTime').fn(from, temp)) return 0;
        const time =
          (BigInt(api.m.u32(temp + 4)) << 32n) +
          BigInt(api.m.u32(temp)) +
          BigInt(direction * bias) * 600000000n;
        if (time < 0n || time > 0x7fffffffffffffffn) return api.fail(87);
        api.m.w32(temp, Number(time & 0xffffffffn));
        api.m.w32(temp + 4, Number(time >> 32n));
        return api.lookup('kernel32.dll', 'FileTimeToSystemTime').fn(temp, to);
      } finally {
        api.p.heap.free(temp);
      }
    });
  const recentDocs = [];
  api.add('shell32.dll', 'SHAddToRecentDocs', 2, (flags, ptr) => {
    if (!ptr) {
      recentDocs.length = 0;
      return 0;
    }
    if (flags !== 2 && flags !== 3) return api.fail(50);
    const path = api.vfs.path(api.str(ptr, flags === 3));
    if (!api.vfs.exists(path)) return 0;
    const index = recentDocs.findIndex((item) => item.toLowerCase() === path.toLowerCase());
    if (index >= 0) recentDocs.splice(index, 1);
    recentDocs.unshift(path);
    recentDocs.length = Math.min(recentDocs.length, 64);
    api.vfs.writeFile(
      'C:/Users/Browser/AppData/Roaming/Kagiroi/recent-documents.json',
      new TextEncoder().encode(JSON.stringify(recentDocs))
    );
    return 0;
  });
}
