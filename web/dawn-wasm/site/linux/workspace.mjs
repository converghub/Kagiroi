import { GuestError, utf8 } from './machine.mjs';
export const operation = {
  mkdir: 1,
  open: 2,
  read: 3,
  write: 4,
  close: 5,
  rename: 6,
  unlink: 7,
  seek: 8,
  stat: 9,
  statAt: 14,
  access: 15,
  truncate: 16,
  sync: 13,
  chmod: 17,
  chmodAt: 18,
  list: 19,
  readlinkAt: 20,
  statx: 21,
  statxAt: 22,
  link: 24,
  symlinkAt: 32,
  setTimes: 37,
  setTimesAt: 38
};

// The access and change time a file is to have. The mount has no clock here,
// so the time now is the browser's. `bytes`: the two timespec of utimensat.
const instant = (ns) => '=' + BigInt.asUintN(64, ns).toString(16).padStart(16, '0');
export function times(bytes) {
  const now = instant(BigInt(Date.now()) * 1000000n);
  if (!bytes) return now + now;
  const view = new DataView(bytes.buffer, bytes.byteOffset, 32);
  return [0, 16]
    .map((at) => {
      const ns = view.getBigInt64(at + 8, true);
      if (ns === 0x3fffffffn) return now;
      if (ns === 0x3ffffffen) return 'k' + '0'.repeat(16);
      if (ns < 0n || ns > 999999999n) throw new GuestError(22);
      return instant(view.getBigInt64(at, true) * 1000000000n + ns);
    })
    .join('');
}

export function workspace(
  api,
  pid,
  op,
  {
    token = 0,
    offset = 0,
    flags = 0,
    path = '',
    other = '',
    input = new Uint8Array(),
    limit = 0
  } = {}
) {
  const a = utf8.encode(path),
    b = utf8.encode(other);
  if (a.length > 4096 || b.length > 4096) throw new GuestError(36);
  if (input.length > 4096 || limit > 4096) throw new GuestError(22);
  const bytes = new Uint8Array(
    api.memory.buffer,
    api.workspace_input(),
    a.length + b.length + input.length
  );
  bytes.set(a);
  bytes.set(b, a.length);
  bytes.set(input, a.length + b.length);
  const value = Number(
    api.workspace_request(
      pid,
      op,
      BigInt(token),
      BigInt(offset),
      flags,
      a.length,
      b.length,
      input.length,
      limit
    )
  );
  if (value < 0) throw new GuestError(-value);
  const out = limit
    ? new Uint8Array(api.memory.buffer, api.workspace_output(), limit).slice()
    : null;
  return { value, out };
}
