// SPDX-License-Identifier: MIT
// USER's built-in controls use the same glyph advances as GDI and the dialog template.
export function paintControl(gui, w) {
  if (!w.builtin || w.proc) return;
  const kind = w.className.toUpperCase(),
    { width, height } = w,
    selected = gui.p.object(w.font, 'gdi');
  const font = {
    height: Math.max(1, Math.min(256, Math.abs(selected?.height || 14))),
    face: selected?.face || 'DOSGothic',
    weight: selected?.weight || 400
  };
  const draw = (c) => gui.draw(w.dc, c),
    ink = w.enabled ? 0x202020 : 0x808080;
  const measure = (s) =>
    Array.from(
      s,
      (ch) => systemGlyph(ch.codePointAt(0), font.height, font.weight, font.face).advance
    ).reduce((a, b) => a + b, 0);
  const label = (s, x, y) => draw({ op: 'text', x, y, text: s, color: ink, font });
  const box = (op, x, y, width, height, color, edge) =>
    draw({ op, x, y, width, height, pen: { width: 1, color: edge }, brush: { color } });
  const text = w.title || '',
    lineY = Math.max(0, Math.floor((height - font.height) / 2));
  draw({ op: 'fill', x: 0, y: 0, width, height, color: kind === 'EDIT' ? 0xffffff : 0xf0f0f0 });
  if (kind === 'BUTTON') {
    const style = w.style & 15;
    if (style === 11) return;
    const caption = text.replace(/&&|&/g, (m) => (m === '&&' ? '&' : ''));
    if ([2, 3, 4, 5, 6, 9].includes(style)) {
      const mark = Math.max(7, Math.min(13, height - 2)),
        y = Math.max(0, (height - mark) >> 1),
        radio = [4, 9].includes(style);
      box(radio ? 'ellipse' : 'rectangle', 1, y, mark, mark, 0xffffff, 0x777777);
      if (w.checkState) {
        if (radio || w.checkState === 2)
          box(radio ? 'ellipse' : 'rectangle', 4, y + 3, mark - 6, mark - 6, ink, ink);
        else {
          draw({
            op: 'line',
            x: 3,
            y: y + (mark >> 1),
            x2: 6,
            y2: y + mark - 4,
            pen: { width: 1, color: ink }
          });
          draw({
            op: 'line',
            x: 6,
            y: y + mark - 4,
            x2: mark - 2,
            y2: y + 2,
            pen: { width: 1, color: ink }
          });
        }
      }
      label(caption, mark + 4, lineY);
    } else {
      box('rectangle', 0, 0, width, height, 0xf5f5f5, 0x999999);
      label(caption, Math.max(2, (width - measure(caption)) >> 1), lineY);
    }
  } else if (kind === 'STATIC') {
    const align = w.style & 31;
    label(
      text,
      align === 2
        ? Math.max(0, width - measure(text))
        : align === 1
          ? Math.max(0, (width - measure(text)) >> 1)
          : 0,
      w.style & 0x200 ? lineY : 0
    );
  } else if (kind === 'EDIT') {
    box('rectangle', 0, 0, width, height, 0xffffff, 0x888888);
    label(w.style & 32 ? '*'.repeat(text.length) : text, 2, lineY);
  }
}
