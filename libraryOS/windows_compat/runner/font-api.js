// SPDX-License-Identifier: MIT
import { ansiDecode } from './runtime/memory.js';
import { checkBuffer } from './runtime/files.js';
// Each mask is immutable. Bound both the copied native bitmaps and their JS keys.
export function cacheSystemGlyphs(rasterize) {
  const entries = new Map();
  let used = 0;
  return (code, size, weight, face) => {
    const key = JSON.stringify([face, size, weight, code]);
    if (entries.has(key)) return entries.get(key).glyph;
    const glyph = rasterize(code, size, weight, face),
      cost = glyph.mask.byteLength + key.length * 2 + 128;
    if (cost <= 4 * 1024 * 1024) {
      while (entries.size && (used + cost > 4 * 1024 * 1024 || entries.size >= 8192)) {
        const oldest = entries.keys().next().value;
        used -= entries.get(oldest).cost;
        entries.delete(oldest);
      }
      entries.set(key, { glyph, cost });
      used += cost;
    }
    return glyph;
  };
}

export function installFontEnumeration(api) {
  const m = api.m;
  for (const wide of [false, true]) {
    const extent = (h, ptr, count, out) => {
      const dc = api.gui.dc(h);
      if (!dc || !out || (!ptr && count) || count > 1048576) return api.fail(87);
      checkBuffer(m, out, 8);
      if (count) checkBuffer(m, ptr, count * (wide ? 2 : 1), 'r');
      const value = wide
        ? Array.from({ length: count }, (_, i) => String.fromCharCode(m.u16(ptr + 2 * i))).join('')
        : ansiDecode(m.read(ptr, count));
      const f = api.p.object(dc.font, 'gdi') || {},
        height = Math.max(1, Math.min(256, Math.abs(f.height || 16)));
      let width = 0;
      for (const ch of value)
        width += systemGlyph(
          ch.codePointAt(0),
          height,
          f.weight || 400,
          f.face || 'DOSGothic'
        ).advance;
      m.w32(out, width);
      m.w32(out + 4, height);
      return 1;
    };
    for (const name of ['GetTextExtentPoint', 'GetTextExtentPoint32'])
      api.add('gdi32.dll', name + (wide ? 'W' : 'A'), 4, extent);
  }
  for (const wide of [false, true]) {
    api.add(
      'gdi32.dll',
      'ExtTextOut' + (wide ? 'W' : 'A'),
      8,
      (h, x, y, flags, rect, ptr, count, dx) => {
        const dc = api.gui.dc(h);
        if (!dc || count > 8192 || (count && !ptr) || (flags & 6 && !rect)) return api.fail(87);
        if (flags & ~(2 | 4 | 0x1000 | 0x2000)) return api.fail(50);
        let box;
        if (rect) {
          checkBuffer(m, rect, 16, 'r');
          box = [0, 4, 8, 12].map((i) => m.i32(rect + i));
        }
        if (flags & 2)
          api.gui.draw(h, {
            op: 'fill',
            x: box[0],
            y: box[1],
            width: box[2] - box[0],
            height: box[3] - box[1],
            color: dc.background
          });
        if (!count) return 1;
        checkBuffer(m, ptr, count * (wide ? 2 : 1), 'r');
        const text = wide
          ? Array.from({ length: count }, (_, i) => String.fromCharCode(m.u16(ptr + 2 * i))).join(
              ''
            )
          : ansiDecode(m.read(ptr, count));
        const f = api.p.object(dc.font, 'gdi') || {},
          font = {
            height: Math.abs(f.height || 16),
            weight: f.weight || 400,
            face: f.face || 'DOSGothic'
          };
        if (dc.align & 1) {
          x = dc.x;
          y = dc.y;
        }
        const stride = flags & 0x2000 ? 8 : 4;
        if (dx) checkBuffer(m, dx, count * stride, 'r');
        const advances = [];
        let total = 0,
          offset = 0;
        for (const ch of text) {
          let step = 0,
            dy = 0;
          if (dx) {
            for (let u = 0; u < ch.length; u++) {
              step += m.i32(dx + offset * stride);
              if (stride === 8) dy += m.i32(dx + offset * stride + 4);
              offset++;
            }
          } else
            step = systemGlyph(
              ch.codePointAt(0),
              Math.min(256, font.height),
              font.weight,
              font.face
            ).advance;
          total += step;
          advances.push([ch, step, dy]);
        }
        x = (x | 0) - ((dc.align & 6) === 6 ? Math.floor(total / 2) : dc.align & 2 ? total : 0);
        y |= 0;
        for (const [text, step, dy] of advances) {
          api.gui.draw(h, {
            op: 'text',
            x,
            y,
            text,
            color: dc.textColor,
            font,
            bkMode: dc.bkMode,
            bkColor: dc.background,
            ...(flags & 4 ? { clip: [box] } : {})
          });
          x += step;
          y += dy;
        }
        if (dc.align & 1) {
          dc.x = x;
          dc.y = y;
        }
        return 1;
      }
    );
    const widths = (hdc, first, last, out) => {
      const dc = api.gui.dc(hdc);
      if (!dc || !out || first > last || last > (wide ? 65535 : 255)) return api.fail(87);
      checkBuffer(m, out, (last - first + 1) * 4);
      const f = api.p.object(dc.font, 'gdi') || {};
      for (let i = first; i <= last; i++) {
        const scalar = wide ? i : ansiDecode(Uint8Array.of(i)).codePointAt(0);
        const width = systemGlyph(
          scalar,
          Math.min(256, Math.max(1, Math.abs(f.height || 16))),
          f.weight || 400,
          f.face || 'DOSGothic'
        ).advance;
        m.w32(out + 4 * (i - first), width);
      }
      return 1;
    };
    api.add('gdi32.dll', 'GetCharWidth' + (wide ? 'W' : 'A'), 4, widths);
    api.add('gdi32.dll', 'GetCharWidth32' + (wide ? 'W' : 'A'), 4, widths);
  }
  for (const wide of [false, true])
    api.add('gdi32.dll', 'GetTextMetrics' + (wide ? 'W' : 'A'), 2, (hdc, out) => {
      const dc = api.gui.dc(hdc);
      if (!dc || !out) return api.fail(87);
      const requested = api.p.object(dc.font, 'gdi') || {};
      const fonts = systemFonts();
      const font =
        fonts.find(
          (f) => f.face === requested.face && f.weight >= 600 === requested.weight >= 600
        ) || fonts[0];
      if (!font) return api.fail(2);
      const scale = Math.min(256, Math.abs(requested.height || 16)) / 16;
      const a = Math.round(scale * font.ascent),
        d = Math.round(scale * font.descent);
      checkBuffer(m, out, wide ? 60 : 56);
      m.fill(out, wide ? 60 : 56);
      [
        a + d,
        a,
        d,
        0,
        0,
        Math.round(scale * font.average),
        Math.round(scale * font.maximum),
        font.weight,
        0,
        96,
        96
      ].forEach((n, i) => m.w32(out + i * 4, n));
      [32, 255, 63, 32].forEach((n, i) =>
        wide ? m.w16(out + 44 + i * 2, n) : m.w8(out + 44 + i, n)
      );
      m.w8(out + (wide ? 55 : 51), 4 | (font.fixed ? 0 : 1));
      return 1;
    });
  function enumerate(dc, requested, charset, proc, param, wide) {
    if (!api.gui.dc(dc) || !proc) return api.fail(87);
    const family = requested.toLowerCase(),
      seen = new Set();
    const fonts = systemFonts().filter((f) => {
      if (charset !== 0 && charset !== 1) return false;
      if (family) return f.face.toLowerCase() === family;
      if (seen.has(f.face)) return false;
      seen.add(f.face);
      return true;
    });
    const block = api.p.heap.alloc(448, true);
    if (!block) return api.fail(8);
    const metrics = block + (wide ? 348 : 188),
      extra = wide ? 60 : 56;
    function next(index, result) {
      if (!result || index === fonts.length) {
        api.p.heap.free(block);
        return result;
      }
      const f = fonts[index],
        h = f.ascent + f.descent;
      m.write(block, new Uint8Array(448));
      m.w32(block, h);
      m.w32(block + 16, f.weight);
      m.string(block + 28, f.face, wide, 32);
      m.string(block + (wide ? 92 : 60), f.face + (f.weight >= 600 ? ' Bold' : ''), wide, 64);
      m.string(block + (wide ? 220 : 124), f.weight >= 600 ? 'Bold' : 'Regular', wide, 32);
      m.string(block + (wide ? 284 : 156), 'Western', wide, 32);
      [h, f.ascent, f.descent, 0, 0, f.average, f.maximum, f.weight, 0, 96, 96].forEach(
        (value, i) => m.w32(metrics + 4 * i, value)
      );
      [32, 0xff, 0x3f, 32].forEach((value, i) =>
        wide ? m.w16(metrics + 44 + 2 * i, value) : m.w8(metrics + 44 + i, value)
      );
      m.w8(metrics + (wide ? 55 : 51), 0x04 | (f.fixed ? 0 : 1)); // TMPF_TRUETYPE and variable pitch
      m.w32(metrics + extra, f.weight >= 600 ? 0x20 : 0x40);
      m.w32(metrics + extra + 8, h);
      m.w32(metrics + extra + 12, f.average);
      m.w32(metrics + extra + 16, 1);
      m.w32(metrics + extra + 32, 1); // Basic Latin and CP1252
      return {
        call: { address: proc, args: [block, metrics, 4, param] },
        then: (value) => next(index + 1, value)
      };
    }
    return next(0, 1);
  }
  for (const wide of [false, true]) {
    const suffix = wide ? 'W' : 'A';
    api.add('gdi32.dll', 'EnumFontFamiliesEx' + suffix, 5, (dc, filter, proc, param, flags) => {
      if (!filter || flags) return api.fail(87);
      checkBuffer(m, filter, wide ? 92 : 60, 'r');
      return enumerate(
        dc,
        wide ? m.wstr(filter + 28, 32) : m.cstr(filter + 28, 32),
        m.u8(filter + 23),
        proc,
        param,
        wide
      );
    });
    api.add('gdi32.dll', 'EnumFontFamilies' + suffix, 4, (dc, name, proc, param) =>
      enumerate(dc, name ? api.str(name, wide) : '', 1, proc, param, wide)
    );
  }
}
