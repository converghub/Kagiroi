// SPDX-License-Identifier: MIT
import { drawMemoryBitmap } from './display.js';
import { checkBuffer } from './runtime/files.js';

function resourceBitmap(api, resource, pixels = 0) {
  const m = api.m,
    at = resource.address;
  if (resource.size < 40 || m.u32(at) < 40) return null;
  const header = m.u32(at),
    width = m.i32(at + 4),
    signedHeight = m.i32(at + 8),
    height = Math.abs(signedHeight),
    depth = m.u16(at + 14);
  if (
    width <= 0 ||
    !height ||
    width * height > 4 * 1024 * 1024 ||
    m.u16(at + 12) !== 1 ||
    m.u32(at + 16) !== 0 ||
    ![1, 4, 8, 24, 32].includes(depth)
  )
    return null;
  const colors = m.u32(at + 32) || (depth <= 8 ? 1 << depth : 0);
  const stride = Math.ceil((width * depth) / 32) * 4,
    offset = header + colors * 4;
  if ((!pixels && offset + stride * height > resource.size) || (depth <= 8 && colors > 1 << depth))
    return null;
  const base = pixels || at + offset;
  checkBuffer(m, at, offset, 'r');
  checkBuffer(m, base, stride * height, 'r');
  const rgba = new Uint8Array(width * height * 4);
  for (let y = 0; y < height; y++) {
    const row = base + (signedHeight > 0 ? height - 1 - y : y) * stride;
    for (let x = 0; x < width; x++) {
      let color;
      if (depth <= 8) {
        const bit = x * depth,
          index = (m.u8(row + (bit >> 3)) >> (8 - depth - (bit % 8))) & ((1 << depth) - 1);
        if (index >= colors) return null;
        color = at + header + index * 4;
      } else color = row + x * (depth / 8);
      const i = (y * width + x) * 4;
      rgba[i] = m.u8(color + 2);
      rgba[i + 1] = m.u8(color + 1);
      rgba[i + 2] = m.u8(color);
      rgba[i + 3] = 255;
    }
  }
  return { kind: 'bitmap', width, height, depth, rgba };
}

export function installBitmaps(gui) {
  const api = gui.api,
    p = gui.p,
    m = gui.m;
  const make = (width, height, depth = 32) => {
    if (width === 0 || height === 0) {
      width = height = 1;
      depth = 1;
    }
    if (width < 0 || height < 0 || width * height > 4 * 1024 * 1024) return 0;
    const bmp = {
      kind: 'bitmap',
      width,
      height,
      depth,
      surface: { width, height, buffer: new Uint32Array(width * height).fill(0xff000000) }
    };
    return p.handle('gdi', bmp);
  };
  const pixelsOf = (bmp) => {
    if (!bmp.surface) {
      const buf = new Uint32Array(bmp.width * bmp.height);
      for (let i = 0; i < buf.length; i++)
        buf[i] =
          0xff000000 | (bmp.rgba[i * 4] << 16) | (bmp.rgba[i * 4 + 1] << 8) | bmp.rgba[i * 4 + 2];
      bmp.surface = { width: bmp.width, height: bmp.height, buffer: buf };
    }
    return bmp.surface;
  };
  const rgbaOf = (bmp) => {
    if (!bmp.changed && bmp.rgba) return bmp.rgba;
    const buf = pixelsOf(bmp).buffer;
    const rgba = new Uint8Array(4 * buf.length);
    for (let i = 0; i < buf.length; i++) {
      const n = buf[i];
      rgba[i * 4] = n >>> 16;
      rgba[i * 4 + 1] = n >>> 8;
      rgba[i * 4 + 2] = n;
      rgba[i * 4 + 3] = 255;
    }
    bmp.rgba = rgba;
    bmp.changed = false;
    return rgba;
  };
  gui.bitmapRGBA = rgbaOf;
  api.add('gdi32.dll', 'CreateCompatibleBitmap', 3, (hdc, w, h) => {
    const dc = api.gui.dc(hdc);
    if (!dc) return api.fail(6);
    const selected = p.object(dc.bitmap, 'gdi');
    return make(w | 0, h | 0, selected?.depth || 32);
  });
  api.add('gdi32.dll', 'CreateCompatibleDC', 1, (h) => {
    if (h && !api.gui.dc(h)) return api.fail(6);
    const handle = api.gui.newDC(0),
      dc = api.gui.dc(handle);
    dc.memory = true;
    dc.defaultBitmap = dc.bitmap = make(1, 1, 1);
    return handle;
  });
  api.add('gdi32.dll', 'DeleteDC', 1, (h) => {
    const dc = api.gui.dc(h);
    if (!dc?.memory) return api.fail(6);
    p.releaseHandle(dc.defaultBitmap);
    return p.releaseHandle(h) ? 1 : 0;
  });
  const originalDib = gui.dib;
  gui.dib = function (hdc, rect, bits, info) {
    if (![1, 4, 8].includes(m.u16(info + 14))) return originalDib.call(this, hdc, rect, bits, info);
    const image = resourceBitmap(api, { address: info, size: 40 }, bits);
    if (!image) return api.fail(11);
    const sourceY =
      m.i32(info + 8) > 0
        ? image.height - rect.sourceY - Math.abs(rect.sourceHeight)
        : rect.sourceY;
    this.draw(hdc, {
      op: 'pixels',
      ...rect,
      sourceY,
      pixelWidth: image.width,
      pixelHeight: image.height,
      rgba: image.rgba
    });
    return image.height;
  };
  const originalDraw = gui.draw;
  gui.draw = function (h, command) {
    const dc = this.dc(h);
    if (!dc?.memory) return originalDraw.call(this, h, command);
    const b = p.object(dc.bitmap, 'gdi');
    if (b?.kind !== 'bitmap') return 0;
    drawMemoryBitmap(pixelsOf(b), command);
    b.changed = true;
    return 1;
  };
  const stretch = (dst, x, y, w, h, src, sx, sy, sw, sh, rop) => {
    const dest = api.gui.dc(dst),
      source = api.gui.dc(src);
    if (!dest) return api.fail(6);
    const box = { x: x | 0, y: y | 0, width: w | 0, height: h | 0 };
    if (rop === 0x42 || rop === 0xff0062 || rop === 0xf00021) {
      const brush = api.gui.drawingObject(dest, dest.brush);
      return api.gui.draw(dst, {
        op: 'fill',
        ...box,
        color: rop === 0x42 ? 0 : rop === 0xff0062 ? 0xffffff : brush?.color || 0
      });
    }
    const bmp = p.object(source?.bitmap, 'gdi');
    if (!bmp || rop !== 0xcc0020) return api.fail(50);
    // Snapshot the source when a blit overlaps the selected destination bitmap.
    const rgba = rgbaOf(bmp);
    return api.gui.draw(dst, {
      op: 'pixels',
      ...box,
      sourceX: sx | 0,
      sourceY: sy | 0,
      sourceWidth: sw | 0,
      sourceHeight: sh | 0,
      pixelWidth: bmp.width,
      pixelHeight: bmp.height,
      rgba
    });
  };
  api.add('gdi32.dll', 'StretchBlt', 11, stretch);
  api.add('gdi32.dll', 'BitBlt', 9, (dst, x, y, w, h, src, sx, sy, rop) =>
    stretch(dst, x, y, w, h, src, sx, sy, w, h, rop)
  );

  for (const wide of [false, true]) {
    const suffix = wide ? 'W' : 'A';
    api.add('user32.dll', 'LoadBitmap' + suffix, 2, (h, id) => {
      if (!h) return api.fail(1814); // No OEM bitmap set is installed.
      const mod = api.module(h);
      if (!id || !mod) return api.fail(87);
      const resource = p.loader.resource(mod, 2, id < 65536 ? id : api.str(id, wide));
      if (!resource) return api.fail(1814);
      const bitmap = resourceBitmap(api, resource);
      return bitmap ? p.handle('gdi', bitmap) : api.fail(11);
    });
    const original = api.lookup('gdi32.dll', 'GetObject' + suffix).fn;
    api.add('gdi32.dll', 'GetObject' + suffix, 3, (h, n, out) => {
      const bmp = p.object(h, 'gdi');
      if (bmp?.kind !== 'bitmap') return original(h, n, out);
      if (!out) return 24;
      if (n < 24) return 0;
      checkBuffer(m, out, 24);
      m.fill(out, 24);
      m.w32(out + 4, bmp.width);
      m.w32(out + 8, bmp.height);
      m.w32(out + 12, Math.ceil((bmp.width * bmp.depth) / 16) * 2);
      m.w16(out + 16, 1);
      m.w16(out + 18, bmp.depth);
      return 24;
    });
  }
}
