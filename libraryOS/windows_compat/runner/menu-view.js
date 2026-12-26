// SPDX-License-Identifier: MIT
// Older MENU resources encode a separator as an empty string with command ID zero.
export function isMenuSeparator(item) {
  return Boolean(item.flags & 0x800) || (!item.submenu && !item.id && !item.text);
}

export function paintMenu(gui, w, hits, label) {
  if (!w.menu) return;
  const draw = (command) => gui.draw(w.dc, { ...command, surface: 'nonclient' });
  const font = { height: 13, face: 'Arial', weight: 400 };
  const text = (x, y, value, color) => draw({ op: 'text', x, y, text: value, color, font, align: 0 });
  const line = (x, y, x2, y2, color) => draw({ op: 'line', x, y, x2, y2, pen: { color, width: 1 } });
  draw({ op: 'fill', x: 0, y: 0, width: w.width, height: 22, color: 0xf0f0f0 });
  const panels = new Map();
  for (const hit of hits) {
    const { item, x, y, width, height, level } = hit;
    if (level) {
      if (!panels.has(level)) panels.set(level, []);
      panels.get(level).push(hit);
    } else {
      if (item.submenu && item.submenu === w.menuPath?.[0]?.handle) {
        draw({ op: 'fill', x: x + 1, y: 1, width: width - 2, height: height - 2, color: 0xe7d4bd });
      }
      text(x + 8, y + 4, label(item.text), item.flags & 3 ? 0x808080 : 0);
    }
  }
  for (const rows of panels.values()) {
    const first = rows[0], last = rows.at(-1);
    draw({ op: 'rectangle', x: first.x, y: first.y, width: first.width,
      height: last.y + last.height - first.y, pen: { color: 0x999999, width: 1 }, brush: { color: 0xf6f6f6 } });
    for (const { item, x, y, width, height } of rows) {
      const middle = y + Math.floor(height / 2);
      if (isMenuSeparator(item)) {
        line(x + 7, middle, x + width - 7, middle, 0xc9c9c9);
        continue;
      }
      const color = item.flags & 3 ? 0x808080 : 0;
      const [caption, shortcut] = label(item.text).split('\t');
      if (item.flags & 8) {
        line(x + 4, middle, x + 7, middle + 3, color);
        line(x + 7, middle + 3, x + 12, middle - 3, color);
      }
      text(x + 17, y + 4, caption, color);
      if (shortcut) text(x + width - 12 - gui.menuTextWidth(shortcut), y + 4, shortcut, color);
      if (item.submenu) {
        line(x + width - 11, middle - 3, x + width - 8, middle, color);
        line(x + width - 8, middle, x + width - 11, middle + 3, color);
      }
    }
  }
}
