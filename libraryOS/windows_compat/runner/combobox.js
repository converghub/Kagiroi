// SPDX-License-Identifier: MIT
import { checkBuffer } from './runtime/files.js';

export function installComboBox(gui) {
  const { api, p, m } = gui;
  const proc = api.add('user32.dll', '#ComboBoxProc', 4, (h, msg, wp, lp) => {
    const w = gui.window(h);
    if (!w) return 0;
    const model = (w.combo ||= {
      items: [],
      selected: -1,
      open: false,
      itemHeight: 18,
      dropHeight: w.height,
      edit: 0
    });
    const redraw = () => {
      gui.notify(w);
      gui.queuePaint(w);
    };
    const notify = (code) =>
      w.parent ? p.postMessage(w.parent, 0x111, (w.id & 65535) | (code << 16), h) : 0;
    const select = (index) => {
      model.selected = index >= 0 && index < model.items.length ? index : -1;
      w.title = model.items[model.selected]?.text || '';
      const edit = gui.window(model.edit);
      if (edit) {
        edit.title = w.title;
        gui.notify(edit);
      }
      redraw();
      return model.selected;
    };
    const dropped = (open) => {
      if (model.open === open) return;
      model.open = open;
      if ((w.style & 3) !== 1)
        w.height = open ? Math.max(model.dropHeight, model.itemHeight * 2) : model.itemHeight + 4;
      redraw();
      notify(open ? 7 : 8);
    };
    if (msg === 1) {
      const variant = w.style & 3;
      if (variant !== 1) w.height = model.itemHeight + 4;
      if (variant === 3) return 0;
      const cls = p.heap.string('Edit', true);
      const result = api
        .lookup('user32.dll', 'CreateWindowExW')
        .fn(
          0,
          cls,
          0,
          0x50000080,
          1,
          1,
          Math.max(1, w.width - 18),
          model.itemHeight,
          h,
          1001,
          w.instance,
          0
        );
      const finish = (r) =>
        r?.call
          ? { ...r, then: (v) => finish(r.then ? r.then(v) : v) }
          : (p.heap.free(cls), (model.edit = r), r ? 0 : 0xffffffff);
      return finish(result);
    }
    if (msg === 0x0f) {
      gui.draw(w.dc, {
        op: 'rectangle',
        x: 0,
        y: 0,
        width: w.width,
        height: w.height,
        pen: { width: 1, color: 0x808080 },
        brush: { color: 0xffffff }
      });
      const display = (s, x, y) =>
        gui.draw(w.dc, { op: 'text', x, y, text: s, color: 0, font: { height: 14 } });
      if (!model.edit) display(w.title, 3, 2);
      display('▾', Math.max(0, w.width - 14), 2);
      if (model.open || (w.style & 3) === 1)
        model.items.forEach((item, i) => {
          if ((i + 1) * model.itemHeight < w.height)
            display(item.text, 3, (i + 1) * model.itemHeight + 2);
        });
      w.paintPending = false;
      return 0;
    }
    if (msg === 0x201) {
      const row = ((lp >> 16) / model.itemHeight) | 0;
      if (model.open && row > 0) {
        select(row - 1);
        notify(1);
        dropped(false);
      } else dropped(!model.open);
      return 0;
    }
    if (msg === 0x100 && [38, 40].includes(wp)) {
      if (model.items.length) {
        select(
          Math.max(0, Math.min(model.items.length - 1, model.selected + (wp === 38 ? -1 : 1)))
        );
        notify(1);
      }
      return 0;
    }
    if (msg === 0x143 || msg === 0x14a) {
      if (!lp || model.items.length >= 16384) return -1;
      const text = m.wstr(lp);
      let i = msg === 0x143 || wp >= model.items.length ? model.items.length : wp;
      if (w.style & 0x100) {
        i = model.items.findIndex((v) => v.text.localeCompare(text) > 0);
        if (i < 0) i = model.items.length;
      }
      model.items.splice(i, 0, { text, data: 0 });
      if (i <= model.selected) model.selected++;
      redraw();
      return i;
    }
    if (msg === 0x144) {
      if (wp >= model.items.length) return -1;
      model.items.splice(wp, 1);
      if (wp === model.selected) select(-1);
      else if (wp < model.selected) model.selected--;
      redraw();
      return model.items.length;
    }
    if (msg === 0x146) return model.items.length;
    if (msg === 0x147) return model.selected;
    if (msg === 0x148 || msg === 0x149) {
      const item = model.items[wp];
      if (!item) return -1;
      if (msg === 0x148) {
        if (!lp) return -1;
        checkBuffer(m, lp, (item.text.length + 1) * 2);
        m.string(lp, item.text, true);
      }
      return item.text.length;
    }
    if (msg === 0x14b) {
      model.items.length = 0;
      select(-1);
      return 0;
    }
    if ([0x14c, 0x14d, 0x158].includes(msg)) {
      if (!lp) return -1;
      const key = m.wstr(lp).toLowerCase();
      for (let n = 0; n < model.items.length; n++) {
        const i = ((wp + 1 + n) >>> 0) % model.items.length,
          s = model.items[i].text.toLowerCase();
        if (msg === 0x158 ? s === key : s.startsWith(key)) return msg === 0x14d ? select(i) : i;
      }
      return -1;
    }
    if (msg === 0x14e) return select(wp | 0);
    if (msg === 0x14f) {
      dropped(!!wp);
      return 1;
    }
    if (msg === 0x150) return model.items[wp]?.data ?? -1;
    if (msg === 0x151) {
      if (!model.items[wp]) return -1;
      model.items[wp].data = lp;
      return 0;
    }
    if (msg === 0x153) {
      if (!lp || lp > 255) return -1;
      model.itemHeight = lp;
      redraw();
      return 0;
    }
    if (msg === 0x154) return model.itemHeight;
    if (msg === 0x157) return model.open ? 1 : 0;
    return gui.defWindow(h, msg, wp, lp, true);
  });
  gui.classes.set('combobox', {
    name: 'ComboBox',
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
