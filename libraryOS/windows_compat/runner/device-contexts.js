// SPDX-License-Identifier: MIT
import { checkBuffer } from './runtime/files.js';
import { paintControl } from './standard-controls.js';

export function installDeviceContexts(gui) {
  const { api, p, m } = gui;
  gui.menuTextWidth = (text) =>
    Array.from(text, (ch) => systemGlyph(ch.codePointAt(0), 14, 400, 'DOSGothic').advance).reduce(
      (sum, width) => sum + width,
      0
    );
  const add = (name, n, fn) => api.add('user32.dll', name, n, fn);
  function menuItem(h, key, flags) {
    const root = p.object(h, 'menu');
    if (!root) return null;
    if (flags & 0x400) return root.items[key] || null;
    const pending = [root],
      seen = new Set();
    while (pending.length) {
      const menu = pending.pop();
      if (seen.has(menu)) continue;
      seen.add(menu);
      for (const item of menu.items) {
        if (!item.submenu && item.id === key) return item;
        const child = p.object(item.submenu, 'menu');
        if (child) pending.push(child);
      }
    }
    return null;
  }
  add('GetMenuItemID', 2, (h, index) => {
    const item = menuItem(h, index, 0x400);
    return !item || item.submenu ? 0xffffffff : item.id;
  });
  add('GetMenuState', 3, (h, key, flags) => {
    const item = menuItem(h, key, flags);
    if (!item) return 0xffffffff;
    return item.submenu
      ? ((p.object(item.submenu, 'menu')?.items.length || 0) << 8) | (item.flags & 255) | 16
      : item.flags;
  });
  for (const wide of [false, true])
    add('GetMenuString' + (wide ? 'W' : 'A'), 5, (h, key, out, capacity, flags) => {
      const item = menuItem(h, key, flags),
        text = item?.text || '';
      if (!out || !capacity) return text.length;
      if ((capacity | 0) < 0) return api.fail(87);
      const value = text.slice(0, capacity - 1);
      checkBuffer(m, out, (value.length + 1) * (wide ? 2 : 1));
      m.string(out, value, wide, capacity);
      return value.length;
    });
  for (const suffix of ['A', 'W'])
    for (const replace of [false, true])
      add(
        (replace ? 'ModifyMenu' : 'InsertMenu') + suffix,
        5,
        (handle, pos, flags, newId, data) => {
          const menu = p.object(handle, 'menu');
          if (!menu) return api.fail(1401);
          const byPosition = !!(flags & 0x400);
          const i = byPosition
            ? pos === 0xffffffff && !replace
              ? menu.items.length
              : pos
            : menu.items.findIndex((v) => v.id === pos && !v.submenu);
          if (i < 0 || i > menu.items.length || (replace && i === menu.items.length))
            return api.fail(1456);
          const appended = api
            .lookup('user32.dll', 'AppendMenu' + suffix)
            .fn(handle, flags & ~0x400, newId, data);
          if (!appended) return 0;
          const entry = menu.items.pop();
          menu.items.splice(i, replace ? 1 : 0, entry);
          for (const w of gui.windows.values()) if (w.menu) gui.notify(w);
          return 1;
        }
      );

  function acquire(hwnd, whole = false) {
    const w = gui.window(hwnd);
    if (hwnd && !w) return api.fail(1400);
    const cls = w && gui.classes.get(w.className.toLowerCase());
    if (!whole && cls?.style & 32) return w.dc; // CS_OWNDC
    if (!whole && cls?.style & 64) {
      // CS_CLASSDC
      cls.classDC ||= gui.newDC(hwnd);
      gui.dc(cls.classDC).hwnd = hwnd;
      return cls.classDC;
    }
    const h = gui.newDC(hwnd);
    gui.dc(h).common = true;
    return h;
  }
  function release(hwnd, h) {
    const dc = gui.dc(h);
    if (!dc || dc.hwnd !== hwnd) return api.fail(6);
    if (dc.common) p.releaseHandle(h);
    return 1;
  }
  add('GetDC', 1, (hwnd) => acquire(hwnd));
  add('GetWindowDC', 1, (hwnd) => acquire(hwnd, true));
  add('ReleaseDC', 2, release);
  const invalidate = api.lookup('user32.dll', 'InvalidateRect').fn;
  add('InvalidateRect', 3, (h, rect, erase) => {
    const w = gui.window(h);
    if (w && erase) w.erasePending = true;
    return invalidate(h, rect, erase);
  });
  add('BeginPaint', 2, (h, ps) => {
    const w = gui.window(h);
    if (!w || !ps) return api.fail(87);
    checkBuffer(m, ps, 64);
    const dc = acquire(h);
    m.fill(ps, 64);
    m.w32(ps, dc);
    m.w32(ps + 16, w.width);
    m.w32(ps + 20, Math.max(0, w.height - (w.menu ? 22 : 0)));
    const erase = w.erasePending ?? true;
    w.erasePending = false;
    w.paintPending = false;
    return erase
      ? gui.send(h, 0x14, dc, 0, w.wide, (erased) => {
          m.w32(ps + 4, erased ? 0 : 1);
          return dc;
        })
      : dc;
  });
  add('EndPaint', 2, (h, ps) => {
    if (!ps) return api.fail(87);
    checkBuffer(m, ps, 64, 'r');
    return release(h, m.u32(ps));
  });
  // Dawn gives the foreground resizable Windows desktop one 960 x 640 client surface.
  const show = api.lookup('user32.dll', 'ShowWindow').fn;
  function fit(w, maximize) {
    if (maximize) {
      w.normalPlacement ||= [w.x, w.y, w.width, w.height];
      w.style |= 0x01000000;
    } else w.style &= ~0x01000000;
    const bounds = maximize ? [0, 0, 960, 612] : w.normalPlacement;
    if (!bounds) return 0;
    if (!maximize) w.normalPlacement = null;
    return api.lookup('user32.dll', 'SetWindowPos').fn(w.hwnd, 0, ...bounds, 0x54);
  }
  add('ShowWindow', 2, (h, cmd) => {
    const w = gui.window(h);
    if (!w || w.parent || !(w.style & 0x40000) || !cmd) return show(h, cmd);
    const old = Number(w.visible);
    if (cmd === 3 || (cmd !== 9 && !w.fittedToDesktop)) {
      w.fittedToDesktop = true;
      const result = fit(w, true);
      const finish = (r) => (r?.call ? { ...r, then: (v) => finish(r.then ? r.then(v) : v) } : old);
      return finish(result);
    }
    if (cmd === 9 && w.normalPlacement) {
      const result = fit(w, false);
      const finish = (r) => (r?.call ? { ...r, then: (v) => finish(r.then ? r.then(v) : v) } : old);
      return finish(result);
    }
    return show(h, cmd);
  });
  const metrics = api.lookup('user32.dll', 'GetSystemMetrics').fn;
  add(
    'GetSystemMetrics',
    1,
    (i) =>
      ({ 0: 960, 1: 640, 16: 960, 17: 612, 61: 960, 62: 640, 76: 0, 77: 0, 78: 960, 79: 640 })[i] ??
      metrics(i)
  );
  const def = gui.defWindow;
  gui.defWindow = function (h, msg, wp, lp, wide) {
    const w = this.window(h);
    if (w && msg === 0x112) {
      const cmd = wp & 0xfff0;
      if (cmd === 0xf060) return this.send(h, 0x10, 0, 0, wide);
      if (cmd === 0xf030 || cmd === 0xf120) return fit(w, cmd === 0xf030);
      if (cmd === 0xf020) {
        globalThis.minimizeSurface?.();
        return 0;
      }
    }
    if (!w?.builtin || msg !== 0xf) return def.call(this, h, msg, wp, lp, wide);
    w.paintPending = false;
    if (w.className.toUpperCase() !== 'BUTTON' || (w.style & 15) !== 11) {
      paintControl(this, { ...w, proc: 0 });
      return 0;
    }
    if (!w.parent) return 0;
    const dc = acquire(h),
      item = p.heap.alloc(48, true);
    if (!item) {
      release(h, dc);
      return api.fail(8);
    }
    const state =
      (w.enabled ? 0 : 4) |
      (w.checkState ? 8 : 0) |
      (this.focus === h ? 16 : 0) |
      (w.buttonPressed ? 1 : 0);
    [4, w.id, 0, 1, state, h, dc, 0, 0, w.width, w.height, 0].forEach((v, i) =>
      m.w32(item + 4 * i, v)
    );
    return this.send(w.parent, 0x2b, w.id, item, wide, () => {
      p.heap.free(item);
      release(h, dc);
      return 0;
    });
  };
}
