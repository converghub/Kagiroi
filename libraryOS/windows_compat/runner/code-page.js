// SPDX-License-Identifier: MIT
import rows from './shiftjis-table.js';
import { selectAnsiCodec } from './runtime/memory.js';
import { checkBuffer } from './runtime/files.js';
import { RuntimeFault } from './runtime/errors.js';

const isLead = (b) => (b >= 0x81 && b <= 0x9f) || (b >= 0xe0 && b <= 0xfc);
const isTrail = (b) => b >= 0x40 && b <= 0xfc && b !== 0x7f;
let tables;

function cp932() {
  if (tables) return tables;
  const decode = new Uint16Array(65536);
  decode.fill(0xffff);
  // Each compact row starts at an encoded byte (or byte pair). A number
  // extends the previous Unicode scalar by that many consecutive values.
  for (const [first, ...runs] of rows) {
    let code = parseInt(first, 16),
      scalar;
    for (const run of runs) {
      if (typeof run === 'string') {
        for (const ch of run) decode[code++] = scalar = ch.charCodeAt(0);
      } else {
        for (let n = 0; n < run; n++) decode[code++] = ++scalar;
      }
    }
  }
  // Windows also maps four single bytes and the user-defined DBCS area.
  decode[0xa0] = 0xf8f0;
  for (let i = 0; i < 3; i++) decode[0xfd + i] = 0xf8f1 + i;
  for (let lead = 0xf0; lead <= 0xf9; lead++) {
    let scalar = 0xe000 + (lead - 0xf0) * 188;
    for (let trail = 0x40; trail <= 0xfc; trail++)
      if (isTrail(trail)) decode[(lead << 8) | trail] = scalar++;
  }
  const encode = new Map();
  for (let code = 0; code < decode.length; code++) {
    const scalar = decode[code];
    if (scalar === 0xffff || (code >= 0xed40 && code <= 0xeefc)) continue;
    if (!encode.has(scalar)) encode.set(scalar, code);
  }
  tables = { decode, encode };
  return tables;
}

export function decodeJapanese(bytes, strict = false) {
  const { decode } = cp932();
  let text = '';
  for (let i = 0; i < bytes.length; i++) {
    let code = bytes[i];
    if (isLead(code)) {
      const next = bytes[i + 1];
      if (isTrail(next)) {
        code = (code << 8) | next;
        i++;
      } else code = 0xffff;
    }
    const scalar = decode[code];
    if (scalar === 0xffff && strict) return null;
    text += String.fromCharCode(scalar === 0xffff ? 0xfffd : scalar);
  }
  return text;
}

const bestFit = new Map([
  [0xa5, 0x5c],
  [0x203e, 0x7e],
  [0x301c, 0x8160],
  [0x2212, 0x817c],
  [0x2016, 0x8161],
  [0xa2, 0x8191],
  [0xa3, 0x8192],
  [0xac, 0x81ca]
]);

function encodeText(text, fallback, exact) {
  const { encode } = cp932(),
    bytes = [];
  let usedDefault = false;
  for (const ch of text) {
    const scalar = ch.codePointAt(0);
    let code = encode.get(scalar) ?? (exact ? undefined : bestFit.get(scalar));
    if (code === undefined) {
      code = fallback;
      usedDefault = true;
    }
    if (code > 255) bytes.push(code >> 8);
    bytes.push(code & 255);
  }
  return { bytes: Uint8Array.from(bytes), usedDefault };
}

export const encodeJapanese = (text) => encodeText(String(text), 63, false).bytes;

export function terminatedBytes(m, src) {
  for (let size = 0; size < 1024 * 1024; size++) if (!m.u8(src + size)) return size + 1;
  throw new RuntimeFault('STRING_LIMIT', 'Unterminated ANSI guest string.');
}

export function selectProcessCodePage(guest, override) {
  // Match a single-language Japanese version resource. Neutral and
  // multilingual executables retain the default unless explicitly selected.
  const version = (lang) => guest.loader.resource(guest.main, 16, 1, lang);
  const japanese = override === undefined ? !!version(0x411) && !version(0x409) : override === 932;
  guest.apis.ansiCodePage = japanese ? 932 : 1252;
  selectAnsiCodec(japanese ? decodeJapanese : null, japanese ? encodeJapanese : null);
  if (japanese) {
    guest.heap.free(guest.commandA);
    guest.commandA = guest.heap.string(guest.commandLine);
  }
}

export function installCodePages(api) {
  const m = api.m,
    dll = 'kernel32.dll';
  const selected = (cp) => cp === 932 || (cp <= 3 && cp !== 2 && api.ansiCodePage === 932);
  function extend(name, argc, fn) {
    const previous = api.lookup(dll, name)?.fn;
    api.add(dll, name, argc, (...args) => fn(previous, ...args));
  }
  extend('GetACP', 0, (prev) => api.ansiCodePage ?? prev());
  extend('GetOEMCP', 0, (prev) => (selected(1) ? 932 : prev()));
  for (const wide of [false, true]) {
    extend('GetLocaleInfo' + (wide ? 'W' : 'A'), 4, (prev, locale, type, out, capacity) => {
      const kind = type & 0xffff;
      if (!selected(0) || ![0x400, 0x800, 0x411].includes(locale) || ![0xb, 0x1004].includes(kind))
        return prev(locale, type, out, capacity);
      if (type & 0x1fff0000 || (capacity | 0) < 0 || (capacity && !out)) return api.fail(87);
      const numeric = !!(type & 0x20000000),
        required = numeric && wide ? 2 : 4;
      if (!capacity) return required;
      if (capacity < required) return api.fail(122);
      if (numeric) m.w32(out, 932);
      else m.string(out, '932', wide);
      return required;
    });
  }
  extend('IsValidCodePage', 1, (prev, cp) => (cp === 932 ? 1 : prev(cp)));
  extend('IsDBCSLeadByte', 1, (prev, b) => (selected(0) ? +isLead(b & 255) : (prev?.(b) ?? 0)));
  extend('IsDBCSLeadByteEx', 2, (prev, cp, b) =>
    selected(cp) ? +isLead(b & 255) : (prev?.(cp, b) ?? 0)
  );
  for (const [name, wide, extended] of [
    ['GetCPInfo', false, false],
    ['GetCPInfoExA', false, true],
    ['GetCPInfoExW', true, true]
  ]) {
    extend(name, extended ? 3 : 2, (prev, cp, ...args) => {
      if (!selected(cp)) return prev(cp, ...args);
      if (extended && args[0]) return api.fail(1004);
      const out = args.at(-1),
        size = extended ? (wide ? 544 : 284) : 20;
      if (!out) return api.fail(87);
      checkBuffer(m, out, size);
      m.fill(out, size);
      m.w32(out, 2);
      m.w8(out + 4, 63);
      m.write(out + 6, Uint8Array.of(0x81, 0x9f, 0xe0, 0xfc));
      if (extended) {
        m.w16(out + 18, 0x30fb);
        m.w32(out + 20, 932);
        m.string(out + 24, '932  (ANSI/OEM - Japanese Shift-JIS)', wide);
      }
      return 1;
    });
  }
  extend('MultiByteToWideChar', 6, (prev, cp, flags, src, count, out, capacity) => {
    if (!selected(cp)) return prev(cp, flags, src, count, out, capacity);
    if (flags & ~15 || (flags & 3) === 3) return api.fail(1004);
    count |= 0;
    capacity |= 0;
    if (!src || !count || count < -1 || capacity < 0 || (capacity && (!out || src === out)))
      return api.fail(87);
    const bytes = m.read(src, count === -1 ? terminatedBytes(m, src) : count);
    let text = decodeJapanese(bytes, !!(flags & 8));
    if (text === null) return api.fail(1113);
    if (flags & 2) text = text.normalize('NFD');
    if (!capacity) return text.length;
    if (capacity < text.length) return api.fail(122);
    checkBuffer(m, out, text.length * 2);
    for (let i = 0; i < text.length; i++) m.w16(out + i * 2, text.charCodeAt(i));
    return text.length;
  });
  extend('WideCharToMultiByte', 8, (prev, cp, flags, src, count, out, capacity, def, used) => {
    if (!selected(cp)) return prev(cp, flags, src, count, out, capacity, def, used);
    if (flags & ~0x400) return api.fail(1004);
    count |= 0;
    capacity |= 0;
    if (!src || !count || count < -1 || capacity < 0 || (capacity && (!out || src === out)))
      return api.fail(87);
    if (count === -1) count = m.wstr(src).length + 1;
    checkBuffer(m, src, count * 2, 'r');
    let text = '';
    for (let i = 0; i < count; i++) text += String.fromCharCode(m.u16(src + i * 2));
    let fallback = def ? m.u8(def) : 63;
    if (def && isLead(fallback)) fallback = (fallback << 8) | m.u8(def + 1);
    const { bytes, usedDefault } = encodeText(text, fallback, !!(flags & 0x400));
    if (capacity && capacity < bytes.length) return api.fail(122);
    if (used) checkBuffer(m, used, 4);
    if (capacity) {
      checkBuffer(m, out, bytes.length);
      m.write(out, bytes);
    }
    if (used) m.w32(used, +usedDefault);
    return bytes.length;
  });
}
