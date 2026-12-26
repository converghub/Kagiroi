// SPDX-License-Identifier: MIT
// A Win32 desktop in one xdg-toplevel. Child windows keep their local paint buffers.
const WIDTH = 960,
  HEIGHT = 640;
const windows = new Map();
const rgb = (v) => (0xff000000 | ((v & 255) << 16) | (v & 0xff00) | ((v >>> 16) & 255)) >>> 0;
let open = false,
  dirty = false,
  focus = 0,
  buffers = 0;
const frame = new Uint32Array(WIDTH * HEIGHT);
const mods = new Set();
let visibleWindows = null,
  lastPresented = -Infinity;

function pixels(w) {
  if (w.buffer) return w.buffer;
  const count = w.width * w.height;
  if (
    w.width < 1 ||
    w.height < 1 ||
    w.width > 4096 ||
    w.height > 4096 ||
    count + buffers > 16 * 1024 * 1024
  )
    throw Error('window pixel budget exceeded');
  w.buffer = new Uint32Array(count).fill(0xffeeeeee);
  buffers += count;
  return w.buffer;
}

export function drawMemoryBitmap(w, c) {
  bitmap(w, c);
}

function bitmap(w, c) {
  const target = pixels(w);
  const W = w.width,
    H = w.height;
  if (c.transform || c.gdipClip || (c.opacity !== undefined && c.opacity !== 1))
    throw Error('unsupported GDI transform or alpha operation');
  const dy = c.surface !== 'nonclient' ? w.menuHeight || 0 : 0;
  const plot = (x, y, color, alpha = 255) => {
    x = Math.floor(x);
    y = Math.floor(y);
    if (x < 0 || x >= W || y < 0 || y + dy >= H || !alpha) return;
    if (c.clip && !c.clip.some(([l, t, r, b]) => x >= l && y >= t && x < r && y < b)) return;
    const i = (y + dy) * W + x;
    if (c.rop2 && c.rop2 !== 13) {
      const mask = c.rop2 - 1,
        dest = target[i],
        pen = color;
      color =
        0xff000000 |
        (mask & 1 ? ~pen & ~dest : 0) |
        (mask & 2 ? ~pen & dest : 0) |
        (mask & 4 ? pen & ~dest : 0) |
        (mask & 8 ? pen & dest : 0);
    }
    if (alpha === 255) target[i] = color;
    else {
      const old = target[i];
      let value = 0xff000000;
      for (const shift of [0, 8, 16])
        value |=
          Math.round(
            (((color >>> shift) & 255) * alpha + ((old >>> shift) & 255) * (255 - alpha)) / 255
          ) << shift;
      target[i] = value;
    }
  };
  const rect = (x, y, ww, hh, draw) => {
    for (let yy = Math.max(0, y); yy < Math.min(H - dy, y + hh); ++yy)
      for (let xx = Math.max(0, x); xx < Math.min(W, x + ww); ++xx) draw(xx, yy);
  };
  // Opaque SRCCOPY is idempotent across overlapping clip rectangles.
  // For other raster operations each covered pixel must be visited once.
  const spans = (x, y, width, height, color) => {
    const write = (l, t, r, b) => {
      const left = Math.max(x, 0, Math.ceil(l)),
        top = Math.max(y, 0, Math.ceil(t)),
        right = Math.min(x + width, W, Math.ceil(r)),
        bottom = Math.min(y + height, H - dy, Math.ceil(b));
      if (!(right > left && bottom > top)) return;
      if (left === 0 && right === W) {
        target.fill(color, (top + dy) * W, (bottom + dy) * W);
        return;
      }
      for (let row = top; row < bottom; row++) {
        const at = (row + dy) * W;
        target.fill(color, at + left, at + right);
      }
    };
    if (c.clip) {
      for (const [l, t, r, b] of c.clip) write(l, t, r, b);
    } else write(0, 0, W, H);
  };
  const solid = (x, y, width, height, color) => {
    if ((!c.rop2 || c.rop2 === 13) && Number.isSafeInteger(x) && Number.isSafeInteger(y)
        && Number.isSafeInteger(width) && Number.isSafeInteger(height))
      spans(x, y, width, height, color);
    else rect(x, y, width, height, (a, b) => plot(a, b, color));
  };
  const line = (x, y, ex, ey, pen) => {
    if (pen?.null) return;
    const dx = ex - x,
      de = ey - y,
      length = Math.max(Math.abs(dx), Math.abs(de));
    // Clip the segment before stepping, including coordinates far outside the desktop.
    let start = 0,
      end = 1;
    for (const [p, q] of [
      [-dx, x],
      [dx, W - 1 - x],
      [-de, y],
      [de, H - 1 - y]
    ]) {
      if (!p) {
        if (q < 0) return;
        continue;
      }
      if (p < 0) start = Math.max(start, q / p);
      else end = Math.min(end, q / p);
    }
    const color = rgb(pen?.color || 0),
      size = Math.max(1, Math.min(64, pen?.width || 1));
    for (let n = Math.ceil(start * length); n <= Math.floor(end * length); n++) {
      const t = length ? n / length : 0;
      const px = Math.round(x + dx * t), py = Math.round(y + de * t);
      if (size === 1) plot(px, py, color);
      else rect(px, py, size, size, (a, b) => plot(a, b, color));
    }
  };
  switch (c.op) {
    case 'fill':
      solid(c.x, c.y, c.width, c.height, rgb(c.color));
      break;
    case 'invert':
      rect(c.x, c.y, c.width, c.height, (x, y) =>
        plot(x, y, target[(y + dy) * W + x] ^ 0x00ffffff)
      );
      break;
    case 'line':
      line(c.x, c.y, c.x2, c.y2, c.pen);
      break;
    case 'rectangle': {
      const { x, y, width, height, pen, brush } = c;
      const p = Math.max(1, pen?.width || 1);
      if ((!c.rop2 || c.rop2 === 13) && [x, y, width, height, p].every(Number.isSafeInteger)) {
        if (width <= 0 || height <= 0) break;
        if (brush && !brush.null) spans(x, y, width, height, rgb(brush.color));
        if (pen && !pen.null) {
          const color = rgb(pen.color);
          if (2 * p >= width || 2 * p >= height) spans(x, y, width, height, color);
          else {
            spans(x, y, width, p, color);
            spans(x, y + height - p, width, p, color);
            spans(x, y + p, p, height - 2 * p, color);
            spans(x + width - p, y + p, p, height - 2 * p, color);
          }
        }
        break;
      }
      // Non-copy raster operations share the per-pixel path.
    }
    case 'ellipse':
      rect(c.x, c.y, c.width, c.height, (x, y) => {
        const a = x - c.x,
          b = y - c.y,
          p = Math.max(1, c.pen?.width || 1);
        let border = a < p || b < p || a >= c.width - p || b >= c.height - p;
        if (c.op === 'ellipse') {
          const rx = c.width / 2,
            ry = c.height / 2,
            xx = a + 0.5 - rx,
            yy = b + 0.5 - ry;
          if ((xx * xx) / (rx * rx) + (yy * yy) / (ry * ry) > 1) return;
          border = rx <= p || ry <= p || (xx * xx) / (rx - p) ** 2 + (yy * yy) / (ry - p) ** 2 >= 1;
        }
        if (border && c.pen && !c.pen.null) plot(x, y, rgb(c.pen.color));
        else if (c.brush && !c.brush.null) plot(x, y, rgb(c.brush.color));
      });
      break;
    case 'text': {
      const f = c.font || {},
        glyphs = Array.from(c.text || '', (ch) =>
          systemGlyph(
            ch.codePointAt(0),
            Math.max(1, Math.min(256, Math.abs(f.height || 16))),
            f.weight || 400,
            f.face || 'DOSGothic'
          )
        );
      const extent = glyphs.reduce((sum, g) => sum + g.advance, 0);
      let x = c.x - ((c.align & 6) === 6 ? Math.floor(extent / 2) : c.align & 2 ? extent : 0);
      if (c.bkMode === 2 || c.opaque)
        solid(x, c.y, extent, Math.abs(f.height || 16), rgb(c.bkColor ?? c.background ?? 0xffffff));
      const ink = rgb(c.color);
      for (const g of glyphs) {
        const mask = new Uint8Array(g.mask);
        for (let yy = 0; yy < g.height; yy++)
          for (let xx = 0; xx < g.width; xx++) {
            const alpha = mask[yy * g.width + xx];
            if (alpha) plot(x + g.x + xx, c.y + g.y + yy, ink, alpha);
          }
        x += g.advance;
      }
      break;
    }
    case 'pixels':
      rect(c.x, c.y, c.width, c.height, (x, y) => {
        const sx = c.sourceX + Math.floor(((x - c.x) * c.sourceWidth) / c.width);
        const sy = c.sourceY + Math.floor(((y - c.y) * c.sourceHeight) / c.height);
        if (sx < 0 || sy < 0 || sx >= c.pixelWidth || sy >= c.pixelHeight) return;
        const i = 4 * (sy * c.pixelWidth + sx);
        plot(x, y, rgb(c.rgba[i] | (c.rgba[i + 1] << 8) | (c.rgba[i + 2] << 16)), c.rgba[i + 3]);
      });
      break;
    default:
      throw Error('unsupported GDI drawing operation: ' + c.op);
  }
  dirty = true;
}

let modal = null, presentedDialog = null, keyboardFocus = false;

export function focusedDialogId() {
  return keyboardFocus && modal && presentedDialog === modal.id ? modal.id : null;
}
// The compositor can still animate a submitted surface. A recorder can find
// this patch in the actual scanout before it sends input to a visible dialog.
export function dialogFrameReference() {
  if (focusedDialogId() === null) return null;
  if (modal.reference) return modal.reference;
  const { width: stride, height: rows, buffer } = modal.w;
  const inset = 8, width = stride - 2 * inset, height = rows - 2 * inset;
  const rgb = new Uint8Array(width * height * 3);
  let anchorX, anchorY;
  for (let y = 0; y < height; y++) {
    const row = (y + inset) * stride + inset;
    for (let x = 0; x < width; x++) {
      const pixel = buffer[row + x], offset = (y * width + x) * 3;
      rgb[offset] = pixel >>> 16;
      rgb[offset + 1] = pixel >>> 8;
      rgb[offset + 2] = pixel;
      if (anchorX === undefined && x > 0 && x + 16 < width && pixel !== buffer[row + x - 1]) {
        anchorX = x - 1;
        anchorY = y;
      }
    }
  }
  if (anchorX === undefined) return null;
  const offset = (anchorY * width + anchorX) * 3;
  const anchor = Array.from(rgb.subarray(offset, offset + 48), byte => byte.toString(16).padStart(2, '0')).join('');
  return modal.reference = { width, height, anchor_x: anchorX, anchor_y: anchorY, anchor,
    sha256: imageSha256(rgb.buffer) };
}
function drawModalButtons() {
  modal.reference = null;
  for (const [i, b] of modal.buttons.entries()) {
    bitmap(modal.w, {
      op: 'rectangle',
      x: b.x,
      y: b.y,
      width: 94,
      height: 32,
      pen: {
        width: i === modal.selection ? 2 : 1,
        color: i === modal.selection ? 0xb05d23 : 0x888888
      },
      brush: { color: 0xffffff }
    });
    bitmap(modal.w, {
      op: 'text',
      x: b.x + 47,
      y: b.y + 7,
      align: 6,
      color: 0x222222,
      font: { height: 17 },
      text: b.label
    });
  }
  dirty = true;
}
function closeModal(guest, result) {
  guest.inputEvent({ kind: 'dialog', id: modal.id, result });
  buffers -= modal.w.buffer.length;
  modal = null;
  dirty = true;
}

export function present(kind, data) {
  if (kind === 'window') visibleWindows = null;
  if (kind === 'window' && data.op === 'order') {
    data.order.forEach((h, i) => {
      const w = windows.get(h);
      if (w) w.zOrder = i;
    });
    dirty = true;
    return;
  }
  if (kind === 'dialog') {
    if (modal) throw Error('nested MessageBox is not implemented');
    const w = { hwnd: 0, width: 660, height: 230, menuHeight: 0, buffer: null };
    const x = (WIDTH - w.width) >> 1,
      y = (HEIGHT - w.height) >> 1;
    const buttonWidth = 94,
      buttonGap = 12;
    const buttons = data.buttons.map(([label, result], i) => ({
      label,
      result,
      x: w.width - 24 - (data.buttons.length - i) * (buttonWidth + buttonGap) + buttonGap,
      y: 178
    }));
    modal = {
      title: data.caption,
      id: data.id,
      flags: data.flags,
      w,
      x,
      y,
      buttons,
      selection: Math.min((data.flags >>> 8) & 3, buttons.length - 1)
    };
    bitmap(w, { op: 'fill', x: 0, y: 0, width: w.width, height: w.height, color: 0xf3f3f3 });
    bitmap(w, { op: 'fill', x: 0, y: 0, width: w.width, height: 34, color: 0x443224 });
    bitmap(w, {
      op: 'text',
      x: 14,
      y: 7,
      color: 0xffffff,
      font: { height: 18, weight: 700 },
      text: data.caption || 'Windows'
    });
    let row = 51;
    for (const paragraph of data.text.split(/\r?\n/)) {
      let line = '',
        width = 0;
      for (const ch of paragraph) {
        const advance = systemGlyph(ch.codePointAt(0), 18, 400, 'DOSGothic').advance;
        if (width + advance > w.width - 48 && line) {
          bitmap(w, {
            op: 'text',
            x: 24,
            y: row,
            color: 0x202020,
            font: { height: 18 },
            text: line
          });
          row += 23;
          line = '';
          width = 0;
        }
        line += ch;
        width += advance;
      }
      bitmap(w, { op: 'text', x: 24, y: row, color: 0x202020, font: { height: 18 }, text: line });
      row += 23;
    }
    drawModalButtons();
    return;
  }
  if (kind === 'draw') {
    const w = windows.get(data.hwnd);
    if (!w || w.width <= 0 || w.height <= 0) return;
    if (data.surface === 'nonclient' && w.menuHeight) {
      const surface = (w.menuSurface ||= { width: w.width, height: w.height, rects: [] });
      if (data.op === 'fill' && data.x === 0 && data.y === 0) {
        surface.rects = [[0, 0, w.width, w.menuHeight]];
      } else if (data.op === 'rectangle') {
        surface.rects.push([data.x, data.y, data.x + data.width, data.y + data.height]);
      }
      bitmap(surface, data);
    } else bitmap(w, data);
    return;
  }
  const w = data.window,
    previous = windows.get(w.hwnd);
  const resize = previous && (w.width !== previous.width || w.height !== previous.height);
  if (previous && (resize || data.op === 'destroy' || !w.menuHeight)) {
    if (previous.menuSurface?.buffer) buffers -= previous.menuSurface.buffer.length;
    previous.menuSurface = null;
  }
  if (previous?.buffer && (resize || data.op === 'destroy')) {
    buffers -= previous.buffer.length;
    previous.buffer = null;
  }
  if (data.op === 'destroy') {
    windows.delete(w.hwnd);
    dirty = true;
    return;
  }
  windows.set(w.hwnd, {
    ...w,
    buffer: previous?.buffer,
    menuSurface: previous?.menuSurface,
    zOrder: previous?.zOrder ?? w.hwnd
  });
  if (w.visible && !w.parent && !focus) focus = w.hwnd;
  dirty = true;
}

function layout() {
  const groups = new Map();
  for (const w of windows.values()) {
    const parent = w.style & 0x40000000 ? w.parent : 0;
    if (!groups.has(parent)) groups.set(parent, []);
    groups.get(parent).push(w);
  }
  const visible = [];
  function append(parent, ox, oy, left, top, right, bottom) {
    for (const w of (groups.get(parent) || []).sort((a, b) => a.zOrder - b.zOrder)) {
      if (!w.visible) continue;
      const x = ox + w.x,
        y = oy + w.y,
        l = Math.max(left, x),
        t = Math.max(top, y);
      const r = Math.min(right, x + w.width),
        b = Math.min(bottom, y + w.height);
      if (l >= r || t >= b) continue;
      const clip = [l, t, r, b];
      visible.push({ w, x, y, clip, menu: false });
      append(w.hwnd, x, y + w.menuHeight, l, Math.max(t, y + w.menuHeight), r, b);
      if (w.menuHeight) visible.push({ w, x, y, clip, menu: true });
    }
  }
  append(0, 0, 0, 0, 0, WIDTH, HEIGHT);
  return visible;
}

let projection = { x: 0, y: 0, width: WIDTH, height: HEIGHT, caption: 0, root: null },
  projected,
  captionPixels,
  captionKey = '',
  surfaceTitle = '',
  framePress = 0,
  menuPress = null;
function windowPresentation(visible) {
  const roots = visible.filter((layer) => !layer.menu && !layer.w.parent);
  const main = roots.at(-1)?.w;
  if (!main && modal)
    return {
      x: modal.x,
      y: modal.y,
      width: modal.w.width,
      height: modal.w.height,
      caption: 0,
      root: null
    };
  if (!main) return { x: 0, y: 0, width: WIDTH, height: HEIGHT, caption: 0, root: null };
  const layers = visible.filter((l) => !(l.w.style & 0x40000000) && !l.menu);
  let left = Math.min(...layers.map((l) => l.clip[0])),
    top = Math.min(...layers.map((l) => l.clip[1]));
  let right = Math.max(...layers.map((l) => l.clip[2])),
    bottom = Math.max(...layers.map((l) => l.clip[3]));
  if (modal) {
    left = Math.min(left, modal.x);
    top = Math.min(top, modal.y);
    right = Math.max(right, modal.x + modal.w.width);
    bottom = Math.max(bottom, modal.y + modal.w.height);
  }
  return {
    x: left,
    y: top,
    width: right - left,
    height: bottom - top,
    caption: (main.style & 0xc00000) === 0xc00000 ? 28 : 0,
    root: main
  };
}
function windowCaption(width, w) {
  const key = JSON.stringify([width, w.hwnd, w.title, w.style]);
  if (key === captionKey) return captionPixels;
  captionKey = key;
  const bar = { width, height: 28, buffer: new Uint32Array(width * 28).fill(0xfff2f6f9) };
  bitmap(bar, {
    op: 'text',
    x: 10,
    y: 5,
    color: 0x242424,
    font: { height: 16 },
    text: w.title || 'Windows'
  });
  const pen = { width: 1, color: 0x333333 };
  const stroke = (x, y, x2, y2) => bitmap(bar, { op: 'line', x, y, x2, y2, pen });
  if (w.style & 0x20000) stroke(width - 89, 16, width - 80, 16);
  if (w.style & 0x10000) {
    let x = width - 56;
    if (w.style & 0x1000000) {
      stroke(x + 2, 8, x + 10, 8);
      stroke(x + 10, 8, x + 10, 15);
    }
    bitmap(bar, { op: 'rectangle', x, y: 10, width: 9, height: 8, pen, brush: { null: true } });
  }
  if (w.style & 0x80000) {
    stroke(width - 22, 9, width - 14, 17);
    stroke(width - 14, 9, width - 22, 17);
  }
  captionPixels = bar.buffer;
  return captionPixels;
}
function retireSurface() {
  closeSurface();
  open = false;
  keyboardFocus = false;
  presentedDialog = null;
  surfaceTitle = '';
  framePress = 0;
  menuPress = null;
  mods.clear();
}
function sendFrame(view) {
  const { x, y, width, height, caption, root } = view;
  const title = modal?.title || root?.title || 'Windows';
  // A startup dialog and a maximized frame have different desktop placements.
  // Let the compositor place the new toplevel from its own first buffer.
  const wasMaximized = Boolean(projection.root?.style & 0x01000000);
  const becameMaximized = root && root.hwnd === projection.root?.hwnd &&
    Boolean(root.style & 0x01000000) && !wasMaximized;
  if (open && (Boolean(root) !== Boolean(projection.root) || becameMaximized)) retireSurface();
  if (!open) {
    openSurface(title);
    open = true;
    surfaceTitle = title;
  } else if (title !== surfaceTitle) {
    globalThis.setSurfaceTitle?.(title);
    surfaceTitle = title;
  }
  if (!projected || projected.length !== width * (height + caption))
    projected = new Uint32Array(width * (height + caption));
  if (caption) projected.set(windowCaption(width, root));
  if (x === 0 && width === WIDTH) {
    projected.set(frame.subarray(y * WIDTH, (y + height) * WIDTH), caption * width);
  } else {
    for (let i = 0; i < height; i++) {
      const start = (i + y) * WIDTH + x;
      projected.set(frame.subarray(start, start + width), (i + caption) * width);
    }
  }
  if (!submitSurface(projected.buffer, width, height + caption)) return false;
  projection = view;
  presentedDialog = modal?.id ?? null;
  return true;
}

export function pump(guest) {
  if (!open && !dirty) return;
  const visible = (visibleWindows ||= layout()),
    now = performance.now();
  if (dirty && now - lastPresented >= 1000 / 30) {
    lastPresented = now;
    const view = windowPresentation(visible);
    if (!view.root && !modal) {
      if (open) retireSurface();
      dirty = false;
      return;
    }
    frame.fill(0xff30343a);
    for (const { w, x, y, clip, menu } of visible) {
      const source = menu ? w.menuSurface : w;
      if (!source) continue;
      const rects = menu ? source.rects : [[0, 0, w.width, w.height]];
      for (const rect of rects) {
        const left = Math.max(clip[0], x + rect[0]),
          right = Math.min(clip[2], x + rect[2]);
        const top = Math.max(clip[1], y + rect[1]),
          bottom = Math.min(clip[3], y + rect[3]);
        if (right <= left) continue;
        for (let row = top; row < bottom; row++) {
          const at = (row - y) * w.width + left - x;
          if (source.buffer)
            frame.set(source.buffer.subarray(at, at + right - left), row * WIDTH + left);
          else frame.fill(0xffeeeeee, row * WIDTH + left, row * WIDTH + right);
        }
      }
    }
    if (modal) {
      const { w, x, y } = modal;
      for (let row = 0; row < w.height; row++)
        frame.set(w.buffer.subarray(row * w.width, (row + 1) * w.width), (y + row) * WIDTH + x);
    }
    if (sendFrame(view)) dirty = false;
  }
  if (!open) return;
  for (let e of readSurfaceEvents()) {
    if (e.kind === 'configure') {
      recommitSurface();
      continue;
    }
    const popup = visible.findLast(({ w, menu }) => menu && w.menuSurface?.rects.length > 1);
    if (e.kind === 'focus') {
      keyboardFocus = e.event === 'enter';
      if (!keyboardFocus) {
        mods.clear();
        menuPress = null;
        if (popup) guest.inputEvent({ kind: 'dismiss-menu', hwnd: popup.w.hwnd });
      }
      continue;
    }
    if (!modal && popup && e.kind === 'key' && e.event === 'down' && e.scan === 1) {
      guest.inputEvent({ kind: 'dismiss-menu', hwnd: popup.w.hwnd });
      continue;
    }
    if (e.kind === 'mouse') {
      if (e.event === 'up' && e.button === menuPress) {
        menuPress = null;
        continue;
      }
      const v = projection;
      if (v.caption && e.y < v.caption && !modal && !popup) {
        const distance = v.width - e.x,
          style = v.root.style;
        const command =
          distance <= 36 && style & 0x80000
            ? 0xf060
            : distance <= 70 && style & 0x10000
              ? style & 0x1000000
                ? 0xf120
                : 0xf030
              : distance <= 104 && style & 0x20000
                ? 0xf020
                : 0;
        if (e.event === 'down' && e.button === 0) framePress = command;
        if (e.event === 'up' && e.button === 0) {
          if (command && framePress === command)
            guest.inputEvent({ kind: 'frame-command', hwnd: v.root.hwnd, command });
          framePress = 0;
        }
        continue;
      }
      e = { ...e, x: e.x + v.x, y: e.y + v.y - v.caption };
    }
    if (modal) {
      const hit = modal.buttons.findIndex(
        (b) =>
          e.x >= modal.x + b.x &&
          e.x < modal.x + b.x + 94 &&
          e.y >= modal.y + b.y &&
          e.y < modal.y + b.y + 32
      );
      if (e.kind === 'mouse' && e.button === 0 && e.event === 'down' && hit >= 0) {
        modal.pressed = hit;
        modal.selection = hit;
        drawModalButtons();
      } else if (e.kind === 'mouse' && e.button === 0 && e.event === 'up') {
        if (hit >= 0 && modal.pressed === hit) closeModal(guest, modal.buttons[hit].result);
        else modal.pressed = undefined;
      } else if (
        e.kind === 'key' &&
        e.event === 'down' &&
        (e.scan === 15 || e.scan === 105 || e.scan === 106)
      ) {
        modal.selection =
          (modal.selection + (e.scan === 105 ? -1 : 1) + modal.buttons.length) %
          modal.buttons.length;
        drawModalButtons();
      } else if (e.kind === 'key' && e.event === 'down' && e.scan === 28)
        closeModal(guest, modal.buttons[modal.selection].result);
      else if (e.kind === 'close' || (e.kind === 'key' && e.event === 'down' && e.scan === 1)) {
        const cancel =
          modal.buttons.find((b) => b.result === 2) ||
          (modal.buttons.length === 1 ? modal.buttons[0] : null);
        if (cancel) closeModal(guest, cancel.result);
      }
      continue;
    }
    if (e.kind === 'mouse') {
      if (popup && e.event === 'down') menuPress = e.button;
      const hit = popup || visible
        .slice()
        .reverse()
        .find(({ w, x, y, clip, menu }) => {
          if (e.x < clip[0] || e.y < clip[1] || e.x >= clip[2] || e.y >= clip[3]) return false;
          return (
            !menu ||
            w.menuSurface?.rects.some(
              ([l, t, r, b]) => e.x >= x + l && e.x < x + r && e.y >= y + t && e.y < y + b
            )
          );
        });
      if (!hit) continue;
      if (e.event === 'down') focus = hit.w.hwnd;
      guest.inputEvent({
        ...e,
        hwnd: hit.w.hwnd,
        screenX: e.x,
        screenY: e.y,
        x: e.x - hit.x,
        y: e.y - hit.y - hit.w.menuHeight
      });
    } else if (e.kind === 'close') {
      const top = visible.find(({ w, menu }) => !menu && !w.parent);
      if (top) guest.inputEvent({ kind: 'close', hwnd: top.w.hwnd });
    } else if (e.kind === 'key') {
      const keys = {
        1: 27,
        14: 8,
        15: 9,
        28: 13,
        29: 17,
        42: 16,
        54: 16,
        56: 18,
        57: 32,
        97: 17,
        100: 18,
        102: 36,
        103: 38,
        104: 33,
        105: 37,
        106: 39,
        107: 35,
        108: 40,
        109: 34,
        110: 45,
        111: 46
      };
      let ch = '';
      for (const [start, row] of [
        [2, '1234567890'],
        [16, 'QWERTYUIOP'],
        [30, 'ASDFGHJKL'],
        [44, 'ZXCVBNM']
      ])
        if (e.scan >= start && e.scan < start + row.length) ch = row[e.scan - start];
      const code = ch ? ch.charCodeAt(0) : keys[e.scan];
      if (!code) continue;
      if (e.event === 'down') mods.add(code);
      else mods.delete(code);
      guest.inputEvent({
        kind: 'key',
        hwnd: focus,
        code,
        down: e.event === 'down',
        shiftKey: mods.has(16),
        ctrlKey: mods.has(17),
        altKey: mods.has(18),
        char: ch ? (mods.has(16) ? ch : ch.toLowerCase()) : code === 32 ? ' ' : ''
      });
    }
  }
}
