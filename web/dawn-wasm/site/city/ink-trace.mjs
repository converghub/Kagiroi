// Read only the display projection of native/core/Klog.cpp and abi/src/klog2.rs.
// Never retain payloads, correlations, addresses, producer IDs or user data.
// The event order is not a clock. These records are for browsing only.
import { districts } from './ink-atlas.mjs';

export const maxTraceBytes = 16 * 1024 * 1024;
const maxEvents = 250_000;
const maxChunks = 16_384;
const actors = [27, 0, 2, 4, 5, 1, 24, 26]; // ActorId → district. PIDs have a different namespace.
const subjects = [0, 0, 1, 1, 2, 4, 12, 5, 10, 7, 6, 11, 9];

function demand(ok) {
  if (!ok) throw Error('記録の形式、件数または長さが不正です。');
}

export function parseTrace(bytes) {
  if (!(bytes instanceof Uint8Array) || bytes.byteLength < 4 || bytes.byteLength > maxTraceBytes)
    throw Error('16 MiB 以内の .ink または .klog ファイルを選んでください。');
  const result = {
    counts: Array(districts.length).fill(0), events: [],
    streams: 0, gaps: 0, errors: 0, dropped: 0, lossMarkers: 0
  };
  if (bytes[0] === 73) readInk(bytes, result);
  else readChunks(new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength), result);
  const { counts, events, gaps, errors, dropped, lossMarkers } = result;
  demand(events.length > 0);
  for (const { actor, peer } of events) {
    counts[actor]++;
    if (peer >= 0 && peer !== actor) counts[peer]++;
  }
  // Counts of loss indications can overlap. They are not a count of lost events.
  return { ...result, total: events.length, losses: gaps + errors + dropped + lossMarkers };
}

function readInk(bytes, out) {
  const text = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  let pos = 0;
  function row(size) {
    let end = text.indexOf('\n', pos);
    if (end === -1) end = text.length;
    demand(end > pos && end - pos < 320);
    const fields = text.slice(pos, end).replace(/\r$/, '').split(/[ \t]+/);
    pos = end + 1;
    demand(fields.length === size);
    return fields;
  }
  function uint(s, max = 0xffffffff) {
    demand(/^\d{1,10}$/.test(s) && Number(s) <= max);
    return Number(s);
  }
  function wide(s) {
    demand(/^\d{1,20}$/.test(s) && (s.length < 20 || s <= '18446744073709551615'));
  }
  const [version, n, streams, dropped, gaps, errors, markers] = row(7);
  demand(/^INK[123]$/.test(version));
  out.format = version;
  const total = uint(n, maxEvents);
  out.streams = uint(streams);
  wide(dropped);
  demand(Number(dropped) <= Number.MAX_SAFE_INTEGER - 3 * 0xffffffff);
  out.dropped = Number(dropped);
  out.gaps = uint(gaps);
  out.errors = uint(errors);
  out.lossMarkers = uint(markers);
  for (let i = 0; i < total; i++) {
    const fields = row(version === 'INK3' ? 13 : version === 'INK2' ? 11 : 10);
    const event = {
      code: uint(fields[0], 0xffffff), actor: uint(fields[3], districts.length - 1),
      peer: fields[4] === '-1' ? -1 : uint(fields[4], districts.length - 1),
      subject: uint(fields[5], 12), style: uint(fields[7], 2)
    };
    uint(fields[1]);
    wide(fields[2]);
    const measure = uint(fields[6], 33);
    wide(fields[8]);
    wide(fields[9]);
    if (version === 'INK2') wide(fields[10]);
    if (version === 'INK3') for (let j = 10; j < 13; j++) uint(fields[j]);
    if (measure === 1 && event.actor === 2 && event.code === 0x40010)
      event.frameUs = uint(fields[8], 3_600_000_000);
    out.events.push(event);
  }
  demand(pos >= text.length);
}

function topic(code) {
  switch (code) {
    case 0x40009: case 0x4000a: case 0x4000b: case 0xb0024: case 0xb0025: return 3;
    case 0xb002e: case 0xb002f: return 5;
    case 0xb0027: case 0xb0029: case 0xb002c: case 0xb002d: case 0xb0031: return 8;
    case 0xb0030: case 0xb002b: return 10;
    case 0xb0028: case 0xb0032: return 2;
    case 0xa0007: case 0xa0008: return 7;
    default: return subjects[code >>> 16] ?? 12;
  }
}

function readChunks(view, out) {
  const u16 = i => view.getUint16(i, true);
  const u32 = i => view.getUint32(i, true);
  const u64 = i => view.getBigUint64(i, true);
  const seen = new Set(), streams = new Map();
  out.format = 'KLG2';
  let start = 0;
  while (start < view.byteLength) {
    demand(start + 64 <= view.byteLength && u32(start) === 0x32474c4b &&
      u16(start + 4) === 1 && u16(start + 6) === 1 && u16(start + 22) <= 1);
    const v2 = u16(start + 22) === 1;
    const header = v2 ? 64 : 48;
    const chunk = u64(start + 8), source = u16(start + 20) * 2 ** 32 + u32(start + 16);
    const key = source + '/' + chunk;
    const end = start + u32(start + 36), count = u32(start + 40);
    demand(end >= start + 64 + count * header && end <= view.byteLength &&
      count + out.events.length <= maxEvents && seen.size < maxChunks && !seen.has(key));
    seen.add(key);
    const previous = streams.get(source);
    if (previous && previous.chunk + 1n !== chunk) out.gaps++;
    let seq = previous?.seq;
    out.dropped += u32(start + 44);
    let pos = start + 64;
    for (let i = 0; i < count; i++) {
      const body = pos + header;
      demand(body <= end && u32(pos) >>> 24 === 1);
      const size = u16(body - 16), version = view.getUint8(body - 14), cls = view.getUint8(body - 13);
      const next = body + ((size + 7) & ~7);
      demand(next <= end && cls >= 1 && cls <= 4);
      const code = u32(pos) & 0xffffff, actor = u32(pos + (v2 ? 24 : 16));
      const current = u64(pos + 8);
      if (seq !== undefined && current !== seq + 1n) out.gaps++;
      seq = current;
      if (code === 0x80002 || code === 0x80005) out.lossMarkers++;
      const event = {
        actor: actor >= 0x10000 ? 25 : (actors[actor] ?? 27), peer: -1, code, subject: topic(code),
        style: cls === 4 || [0x80002, 0x80005, 0x8000d, 0x70003, 0xb0027, 0xb002f, 0x80017, 0xb0007].includes(code) ? 2 : 0
      };
      if (event.actor === 2) {
        switch (code) {
          case 0xb0008: event.peer = 11; break;
          case 0xb000b: case 0xb0034: event.peer = 9; break;
          case 0xb0028: case 0xb0033: event.peer = 1; break;
          case 0xb002c: case 0xb002d: case 0xb0031: event.peer = 3; break;
          case 0xb002e: case 0xb002f: event.peer = 4; break;
          case 0xb0030: event.peer = 5; break;
          case 0xb0029:
            if (version === 1 && size === 152 && [0x100, 0x101].includes(u32(body + 16))) event.peer = 3;
            break;
          case 0xb002b:
            if (version === 1 && size === 24 && u32(pos + (v2 ? 28 : 20)) === 5 &&
              u64(body) === u64(body - 8) && u32(body + 20) === 1 &&
              u32(body + 12) + u32(body + 16) === u32(body + 8)) event.peer = 5;
            break;
          case 0xa000a:
            if (version === 1 && size === 24 && u32(body + 12) === 0) {
              const pid = u32(body + 8);
              if (pid >= 1 && pid <= 5 && pid !== 2) event.peer = pid;
            }
            break;
          case 0x40010:
            if (version === 1 && size === 40) {
              const begin = u64(body + 8), draw = u64(body + 16), finish = u64(body + 24), hz = u64(body + 32);
              if (begin <= draw && draw <= finish && finish - begin < 3600n * hz)
                event.frameUs = Number(((finish - begin) * 1_000_000n + hz / 2n) / hz);
            }
            break;
        }
      }
      out.events.push(event);
      pos = next;
    }
    demand(pos === end);
    streams.set(source, { seq, chunk });
    start = end;
  }
  out.streams = streams.size;
}
