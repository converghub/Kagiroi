// SPDX-License-Identifier: MIT
import { checkBuffer } from './runtime/files.js';

// Register a system window procedure. The guest can subclass it just like an application class.
export function installStatusBar(gui) {
  const api = gui.api,
    p = gui.p,
    m = gui.m;
  const paint = (w) => {
    gui.draw(w.dc, { op: 'fill', x: 0, y: 0, width: w.width, height: w.height, color: 0xf0f0f0 });
    const state = w.statusBar;
    if (!state) return;
    let left = 0;
    const edges = state.simple ? [-1] : state.edges;
    for (let index = 0; index < edges.length; index++) {
      const right = edges[index] < 0 ? w.width : edges[index],
        item = state.text.get(state.simple ? 255 : index);
      if (item?.text)
        gui.draw(w.dc, {
          op: 'text',
          x: left + 4,
          y: 2,
          text: item.text,
          color: 0x202020,
          font: { height: 15 }
        });
      if (right < w.width)
        gui.draw(w.dc, {
          op: 'line',
          x: right - 1,
          y: 2,
          x2: right - 1,
          y2: w.height - 2,
          pen: { color: 0xc0c0c0, width: 1 }
        });
      left = right;
    }
  };
  const proc = api.add('comctl32.dll', '#StatusBarProc', 4, (h, msg, wp, lp) => {
    const w = gui.window(h);
    if (!w) return 0;
    const s = (w.statusBar ||= {
      edges: [-1],
      text: new Map(),
      icons: new Map(),
      simple: false,
      minHeight: 18,
      font: 0
    });
    if (msg === 0x81) return 1;
    if (msg === 0x30) {
      s.font = wp;
      if (lp) paint(w);
      return 0;
    }
    if (msg === 0x31) return s.font;
    if (msg === 0xf) {
      w.paintPending = false;
      paint(w);
      return 0;
    }
    if (msg === 0x404) {
      if (wp < 1 || wp > 256 || !lp) return 0;
      checkBuffer(m, lp, wp * 4, 'r');
      s.edges = Array.from({ length: wp }, (_, i) => m.i32(lp + 4 * i));
      paint(w);
      return 1;
    }
    if (msg === 0x406) {
      const count = Math.min(wp, s.edges.length);
      if (lp) {
        checkBuffer(m, lp, count * 4);
        for (let i = 0; i < count; i++) m.w32(lp + 4 * i, s.edges[i]);
      }
      return s.edges.length;
    }
    if (msg === 0x407) {
      if (!lp) return 0;
      checkBuffer(m, lp, 12);
      [1, 1, 1].forEach((n, i) => m.w32(lp + 4 * i, n));
      return 1;
    }
    if (msg === 0x408) {
      s.minHeight = Math.max(1, wp | 0);
      return 0;
    }
    if (msg === 0x409) {
      s.simple = !!wp;
      paint(w);
      return 1;
    }
    if (msg === 0x40e) return Number(s.simple);
    const part = wp & 255,
      wide = msg === 0x40b || msg === 0x40c || msg === 0x40d;
    if (part >= s.edges.length && part !== 255) return 0;
    if (msg === 0x40a) {
      if (!lp) return 0;
      checkBuffer(m, lp, 16);
      [
        part > 0 ? s.edges[part - 1] : 0,
        0,
        s.edges[part] < 0 ? w.width : s.edges[part],
        w.height
      ].forEach((v, i) => m.w32(lp + 4 * i, v));
      return 1;
    }
    if (msg === 0x401 || msg === 0x40b) {
      const flags = wp & 0xff00;
      const text = lp && !(flags & 0x1000) ? api.str(lp, wide) : '';
      s.text.set(part, { text, flags, data: lp });
      paint(w);
      return 1;
    }
    if ([0x402, 0x403, 0x40c, 0x40d].includes(msg)) {
      const entry = s.text.get(part) || { text: '', flags: 0 };
      if (entry.flags & 0x1000) return entry.data;
      if ((msg === 0x402 || msg === 0x40d) && lp) m.string(lp, entry.text, wide);
      return entry.text.length | (entry.flags << 16);
    }
    if (msg === 0x40f) {
      s.icons.set(part, lp);
      return 1;
    }
    if (msg === 0x414) return s.icons.get(part) || 0;
    return gui.defWindow(h, msg, wp, lp, true);
  });
  const name = 'msctls_statusbar32';
  gui.classes.set(name, {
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
