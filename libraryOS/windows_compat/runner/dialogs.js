// SPDX-License-Identifier: MIT
import { checkBuffer } from './runtime/files.js';

export function dialogTemplate(m, address) {
  let at = address;
  const word = () => {
    const v = m.u16(at);
    at += 2;
    return v;
  };
  const dword = () => {
    const v = m.u32(at);
    at += 4;
    return v;
  };
  const rect = () => Array.from({ length: 4 }, () => (word() << 16) >> 16);
  const field = () => {
    if (m.u16(at) === 0xffff) {
      at += 2;
      return word();
    }
    const s = m.wstr(at, 4096);
    at += 2 * (s.length + 1);
    return s;
  };
  const extended = m.u16(at) === 1 && m.u16(at + 2) === 0xffff;
  let style, exStyle;
  if (extended) {
    at += 8;
    exStyle = dword();
    style = dword();
  } else {
    style = dword();
    exStyle = dword();
  }
  const count = word(),
    area = rect(),
    menu = field(),
    className = field(),
    title = field();
  if (count > 4096) throw Error('dialog control count exceeds limit');
  let font = null;
  if (style & 0x40) {
    const size = word(),
      weight = extended ? word() : 400,
      attributes = extended ? word() : 0;
    font = { size, weight, italic: attributes & 255, charset: attributes >>> 8, face: field() };
  }
  const items = [];
  for (let i = 0; i < count; i++) {
    at = Math.ceil(at / 4) * 4;
    let style, exStyle;
    if (extended) {
      at += 4;
      exStyle = dword();
      style = dword();
    } else {
      style = dword();
      exStyle = dword();
    }
    const area = rect(),
      id = extended ? dword() : word(),
      className = field(),
      title = field();
    const length = word();
    if (!extended && length === 1) throw Error('invalid dialog creation data');
    const bytes = extended ? length : Math.max(0, length - 2),
      param = length ? at : 0;
    if (bytes) checkBuffer(m, at, bytes, 'r');
    at += bytes;
    items.push({ style, exStyle, area, id, className, title, param });
  }
  return { style, exStyle, area, menu, className, title, font, items };
}

function after(result, next) {
  return result?.call
    ? { ...result, then: (value) => after(result.then ? result.then(value) : value, next) }
    : next(result);
}

export function installDialogs(gui) {
  const { p, m, api } = gui;
  const user = (name, args, fn) => api.add('user32.dll', name, args, fn);
  const controlNames = ['Button', 'Edit', 'Static', 'ListBox', 'ScrollBar', 'ComboBox'];
  const dialogProc = (h, msg, wp, lp) => {
    const w = gui.window(h);
    if (!w) return 0;
    const proc = gui.windowExtra(w, 4);
    if (!proc) return gui.defWindow(h, msg, wp, lp, true);
    gui.windowExtra(w, 0, 0);
    return p.call(proc, [h, msg, wp, lp], (value) => {
      if (!value) return gui.defWindow(h, msg, wp, lp, true);
      return [0x110, 0x2e, 0x2f, 0x37, 0x39, 0x138, 0x133, 0x134, 0x135, 0x136, 0x137].includes(msg)
        ? value
        : gui.windowExtra(w, 0);
    });
  };
  const def = user('DefDlgProcW', 4, dialogProc);
  gui.classes.set('#32770', {
    name: '#32770',
    atom: 0x8002,
    style: 8,
    proc: def,
    wide: true,
    classExtra: 0,
    windowExtra: 30,
    instance: 0,
    icon: 0,
    cursor: 0,
    menu: 0,
    background: 0,
    smallIcon: 0
  });
  user('CreateDialogIndirectParamW', 5, (instance, template, parent, procedure, param) => {
    if (!template || (parent && !gui.window(parent))) return api.fail(87);
    const t = dialogTemplate(m, template);
    const tmp = [];
    const str = (v) => {
      if (typeof v === 'number' || !v) return v || 0;
      const address = p.heap.string(v, true);
      tmp.push(address);
      return address;
    };
    const finish = (result) => {
      for (const a of tmp) p.heap.free(a);
      return result;
    };
    const pt = t.font?.size || 9;
    const height = Math.max(1, Math.round((pt * 96) / 72));
    const face = t.font?.face || 'DOSGothic',
      weight = t.font?.weight || 400;
    const widths = 'ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz';
    let sum = 0;
    for (const ch of widths) sum += systemGlyph(ch.codePointAt(0), height, weight, face).advance;
    const baseX = Math.floor((Math.round(sum / 26) + 1) / 2);
    const pixels = (a) =>
      [(a[0] * baseX) / 4, (a[1] * height) / 8, (a[2] * baseX) / 4, (a[3] * height) / 8].map(
        Math.round
      );
    const create = api.lookup('user32.dll', 'CreateWindowExW').fn;
    const menu = t.menu ? gui.loadMenu(instance, t.menu) : 0;
    if (t.menu && !menu) return finish(0);
    const font = t.font
      ? api
          .lookup('gdi32.dll', 'CreateFontW')
          .fn(-height, 0, 0, 0, weight, t.font.italic, 0, 0, t.font.charset, 0, 0, 0, 0, str(face))
      : 0;
    const start = create(
      t.exStyle,
      str(t.className || '#32770'),
      str(t.title),
      t.style & ~0x10000000,
      ...pixels(t.area),
      parent,
      menu,
      instance,
      0
    );
    return after(start, (h) => {
      if (!h) return finish(0);
      const w = gui.window(h);
      gui.windowExtra(w, 4, procedure);
      w.dialogUnits = [baseX, height];
      let next = 0,
        first = 0;
      function addChild() {
        if (next === t.items.length) {
          const show = () => {
            if (t.style & 0x10000000) {
              w.visible = true;
              w.style |= 0x10000000;
              gui.notify(w);
              gui.queuePaint(w);
            }
            return finish(h);
          };
          return gui.send(h, 0x110, first, param, true, (focus) => {
            if (focus && first) return after(api.lookup('user32.dll', 'SetFocus').fn(first), show);
            return show();
          });
        }
        const item = t.items[next++],
          className =
            typeof item.className === 'number'
              ? controlNames[item.className - 128] || item.className
              : item.className;
        if (typeof item.title === 'number') return gui.destroy(h, () => finish(api.fail(50)));
        return after(
          create(
            item.exStyle,
            str(className),
            str(item.title),
            item.style | 0x40000000,
            ...pixels(item.area),
            h,
            item.id,
            instance,
            item.param
          ),
          (child) => {
            if (!child && !(t.style & 16)) return gui.destroy(h, () => finish(0));
            if (child && !first && item.style & 0x10000 && !(item.style & 0x08000000))
              first = child;
            return font && child ? gui.send(child, 0x30, font, 0, true, addChild) : addChild();
          }
        );
      }
      return font ? gui.send(h, 0x30, font, 0, true, addChild) : addChild();
    });
  });
  user('MapDialogRect', 2, (h, rect) => {
    const units = gui.window(h)?.dialogUnits;
    if (!units || !rect) return api.fail(87);
    checkBuffer(m, rect, 16);
    for (let i = 0; i < 4; i++)
      m.w32(rect + 4 * i, Math.round((m.i32(rect + 4 * i) * units[i % 2]) / (i % 2 ? 8 : 4)));
    return 1;
  });
}
