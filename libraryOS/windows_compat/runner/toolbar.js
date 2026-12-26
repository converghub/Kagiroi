// SPDX-License-Identifier: MIT
import { checkBuffer } from './runtime/files.js';

export function installToolbar(gui) {
  const api = gui.api,
    p = gui.p,
    m = gui.m;
  function layout(w, t) {
    let x = 0,
      y = 0;
    return t.buttons.map((b) => {
      if (b.state & 8) return null;
      const width = b.style & 1 ? (b.bitmap > 0 ? b.bitmap : 8) : t.width;
      const rect = { x, y, width, height: t.height };
      x += width;
      if (b.state & 32) {
        x = 0;
        y += t.height;
      }
      return rect;
    });
  }
  function paint(w, t) {
    gui.draw(w.dc, { op: 'fill', x: 0, y: 0, width: w.width, height: w.height, color: 0xf0f0f0 });
    layout(w, t).forEach((r, i) => {
      if (!r) return;
      const b = t.buttons[i];
      if (b.style & 1) return;
      gui.draw(w.dc, {
        op: 'rectangle',
        ...r,
        pen: { color: 0xb0b0b0, width: 1 },
        brush: { color: b.state & 3 ? 0xc0c0c0 : 0xf0f0f0 }
      });
      let index = b.bitmap;
      for (const strip of t.images) {
        if (index >= 0 && index < strip.count) {
          const img = strip.source,
            width = t.bitmapWidth,
            height = Math.min(t.bitmapHeight, img.height);
          gui.draw(w.dc, {
            op: 'pixels',
            x: r.x + 2,
            y: r.y + 2,
            width,
            height,
            sourceX: index * width,
            sourceY: 0,
            sourceWidth: width,
            sourceHeight: height,
            pixelWidth: img.width,
            pixelHeight: img.height,
            rgba: gui.bitmapRGBA(img)
          });
          break;
        }
        index -= strip.count;
      }
    });
  }
  function readButton(address) {
    return {
      bitmap: m.i32(address),
      id: m.i32(address + 4),
      state: m.u8(address + 8),
      style: m.u8(address + 9),
      data: m.u32(address + 12),
      string: m.u32(address + 16)
    };
  }
  const proc = api.add('comctl32.dll', '#ToolbarProc', 4, (hwnd, msg, wp, lp) => {
    const w = gui.window(hwnd);
    if (!w) return 0;
    const t = (w.toolbar ||= {
      buttons: [],
      images: [],
      width: 24,
      height: 22,
      bitmapWidth: 16,
      bitmapHeight: 15,
      style: 0,
      extended: 0,
      pressed: -1
    });
    if (msg === 0x81) return 1;
    if (msg === 0xf) {
      w.paintPending = false;
      paint(w, t);
      return 0;
    }
    if (msg === 0x201 || msg === 0x202) {
      const x = (lp << 16) >> 16,
        y = lp >> 16;
      const index = layout(w, t).findIndex(
        (r) => r && x >= r.x && x < r.x + r.width && y >= r.y && y < r.y + r.height
      );
      if (msg === 0x201) t.pressed = index;
      else {
        const button = t.buttons[index];
        if (index === t.pressed && button && button.state & 4 && !(button.style & 1)) {
          if (button.style & 2) button.state ^= 1;
          p.postMessage(w.parent, 0x111, button.id, w.hwnd);
        }
        t.pressed = -1;
      }
      paint(w, t);
      return 0;
    }
    const n = msg - 0x400;
    const index = t.buttons.findIndex((b) => b.id === (wp | 0)),
      b = t.buttons[index];
    if (n >= 1 && n <= 6) {
      if (!b) return 0;
      const bit = [4, 1, 2, 8, 16, 128][n - 1];
      b.state = lp & 65535 ? b.state | bit : b.state & ~bit;
      gui.queuePaint(w);
      return 1;
    }
    if (n >= 9 && n <= 14) return b && b.state & [4, 1, 2, 8, 16, 128][n - 9] ? 1 : 0;
    if (n === 17) {
      if (!b) return 0;
      b.state = lp & 255;
      return 1;
    }
    if (n === 18) return b ? b.state : 0xffffffff;
    if (n === 19) {
      if (!lp || !wp) return 0xffffffff;
      checkBuffer(m, lp, 8, 'r');
      const instance = m.u32(lp),
        id = m.u32(lp + 4);
      const handle = instance ? api.lookup('user32.dll', 'LoadBitmapW').fn(instance, id) : id;
      const source = p.object(handle, 'gdi');
      if (!source || source.kind !== 'bitmap') return 0xffffffff;
      const first = t.images.reduce((sum, item) => sum + item.count, 0);
      t.images.push({ count: wp, source });
      if (instance) p.releaseHandle(handle);
      return first;
    }
    if (n === 20 || n === 68) {
      if (wp > 8192 - t.buttons.length || (!lp && wp)) return 0;
      checkBuffer(m, lp, 20 * wp, 'r');
      for (let i = 0; i < wp; i++) t.buttons.push(readButton(lp + 20 * i));
      gui.queuePaint(w);
      return 1;
    }
    if (n === 21 || n === 67) {
      if (!lp || t.buttons.length >= 8192) return 0;
      checkBuffer(m, lp, 20, 'r');
      t.buttons.splice(Math.min(wp, t.buttons.length), 0, readButton(lp));
      gui.queuePaint(w);
      return 1;
    }
    if (n === 22) {
      if (wp >= t.buttons.length) return 0;
      t.buttons.splice(wp, 1);
      gui.queuePaint(w);
      return 1;
    }
    if (n === 23) {
      const item = t.buttons[wp];
      if (!item || !lp) return 0;
      checkBuffer(m, lp, 20);
      m.fill(lp, 20);
      m.w32(lp, item.bitmap);
      m.w32(lp + 4, item.id);
      m.w8(lp + 8, item.state);
      m.w8(lp + 9, item.style);
      m.w32(lp + 12, item.data);
      m.w32(lp + 16, item.string);
      return 1;
    }
    if (n === 24) return t.buttons.length;
    if (n === 25) return index;
    if (n === 29 || n === 51) {
      const r = layout(w, t)[n === 29 ? wp : index];
      if (!r || !lp) return 0;
      checkBuffer(m, lp, 16);
      [r.x, r.y, r.x + r.width, r.y + r.height].forEach((v, i) => m.w32(lp + i * 4, v));
      return 1;
    }
    if (n === 30) return wp === 20 ? 1 : 0;
    if (n === 31 || n === 32) {
      const width = lp & 65535,
        height = lp >>> 16;
      if (!width || !height) return 0;
      if (n === 31) {
        t.width = width;
        t.height = height;
      } else {
        t.bitmapWidth = width;
        t.bitmapHeight = height;
      }
      gui.queuePaint(w);
      return 1;
    }
    if (n === 33) {
      gui.queuePaint(w);
      return 0;
    }
    if (n === 56) {
      t.style = lp;
      return 0;
    }
    if (n === 57) return t.style;
    if (n === 58) return t.width | (t.height << 16);
    if (n === 83) {
      if (!lp) return 0;
      const r = layout(w, t).filter(Boolean);
      checkBuffer(m, lp, 8);
      m.w32(
        lp,
        r.reduce((a, v) => Math.max(a, v.x + v.width), 0)
      );
      m.w32(
        lp + 4,
        r.reduce((a, v) => Math.max(a, v.y + v.height), 0)
      );
      return 1;
    }
    if (n === 84) {
      const old = t.extended;
      t.extended = wp ? (old & ~wp) | (lp & wp) : lp;
      return old;
    }
    if (n === 85) return t.extended;
    return gui.defWindow(hwnd, msg, wp, lp, true);
  });
  const name = 'ToolbarWindow32';
  gui.classes.set(name.toLowerCase(), {
    name,
    atom: gui.nextAtom++,
    style: 3,
    proc,
    wide: true,
    classExtra: 0,
    windowExtra: 0,
    instance: 0,
    icon: 0,
    cursor: 0,
    menu: 0,
    background: 0,
    smallIcon: 0
  });
}
