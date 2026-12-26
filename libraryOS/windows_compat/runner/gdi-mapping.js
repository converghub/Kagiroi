// SPDX-License-Identifier: MIT
import { checkBuffer } from './runtime/files.js';

// Device coordinates on the virtual display are pixels at 96 dpi in both axes.
function mapping(dc) {
  return (dc.mapping ||= {
    mode: 1,
    windowOrg: [0, 0],
    viewportOrg: [0, 0],
    windowExt: [1, 1],
    viewportExt: [1, 1]
  });
}

function scale(map) {
  let x = map.viewportExt[0] / map.windowExt[0],
    y = map.viewportExt[1] / map.windowExt[1];
  if (map.mode === 7) {
    const both = Math.min(Math.abs(x), Math.abs(y));
    x = Math.sign(x) * both;
    y = Math.sign(y) * both;
  }
  return [x, y];
}

function point(map, x, y, inverse = false) {
  const [sx, sy] = scale(map),
    [wx, wy] = map.windowOrg,
    [vx, vy] = map.viewportOrg;
  const [a, b, c, d, e, f] = map.world || [1, 0, 0, 1, 0, 0];
  if (!inverse)
    return [
      Math.round((a * x + c * y + e - wx) * sx + vx),
      Math.round((b * x + d * y + f - wy) * sy + vy)
    ];
  const xx = (x - vx) / sx + wx - e,
    yy = (y - vy) / sy + wy - f,
    det = a * d - b * c;
  return [Math.round((d * xx - c * yy) / det), Math.round((a * yy - b * xx) / det)];
}

export function installMapping(gui) {
  const api = gui.api,
    m = gui.m;
  const add = (name, count, fn) => api.add('gdi32.dll', name, count, fn);
  const identity = [1, 0, 0, 1, 0, 0];
  const view = new DataView(new ArrayBuffer(4));
  const readMatrix = (ptr) => {
    checkBuffer(m, ptr, 24, 'r');
    return Array.from({ length: 6 }, (_, i) => {
      view.setUint32(0, m.u32(ptr + i * 4), true);
      return view.getFloat32(0, true);
    });
  };
  const writeMatrix = (ptr, v) => {
    checkBuffer(m, ptr, 24);
    v.forEach((n, i) => {
      view.setFloat32(0, n, true);
      m.w32(ptr + i * 4, view.getUint32(0, true));
    });
  };
  const compose = ([a, b, c, d, e, f], [g, h, i, j, k, l]) => [
    a * g + b * i,
    a * h + b * j,
    c * g + d * i,
    c * h + d * j,
    e * g + f * i + k,
    e * h + f * j + l
  ];
  add('GetGraphicsMode', 1, (h) =>
    gui.dc(h) ? mapping(gui.dc(h)).graphicsMode || 1 : api.fail(6)
  );
  add('SetGraphicsMode', 2, (h, mode) => {
    const dc = gui.dc(h);
    if (!dc) return api.fail(6);
    if (![1, 2].includes(mode)) return api.fail(87);
    const map = mapping(dc),
      old = map.graphicsMode || 1;
    if (mode === 1 && map.world && !map.world.every((v, i) => v === identity[i]))
      return api.fail(87);
    map.graphicsMode = mode;
    return old;
  });
  add('GetWorldTransform', 2, (h, ptr) => {
    if (!gui.dc(h) || !ptr) return api.fail(87);
    writeMatrix(ptr, mapping(gui.dc(h)).world || identity);
    return 1;
  });
  const change = (h, ptr, mode) => {
    const dc = gui.dc(h);
    if (!dc) return api.fail(6);
    const map = mapping(dc);
    if (map.graphicsMode !== 2 || (!ptr && mode !== 1) || mode < 1 || mode > 4) return api.fail(87);
    const old = map.world || identity,
      v = mode === 1 ? identity : readMatrix(ptr);
    const world = mode === 2 ? compose(v, old) : mode === 3 ? compose(old, v) : v;
    if (!world.every(Number.isFinite) || world[0] * world[3] === world[1] * world[2])
      return api.fail(87);
    map.world = world;
    return 1;
  };
  add('SetWorldTransform', 2, (h, ptr) => change(h, ptr, 4));
  add('ModifyWorldTransform', 3, change);
  add('CombineTransform', 3, (out, a, b) => {
    if (!out || !a || !b) return api.fail(87);
    const result = compose(readMatrix(a), readMatrix(b));
    if (!result.every(Number.isFinite)) return api.fail(87);
    writeMatrix(out, result);
    return 1;
  });
  add('GetROP2', 1, (h) => (gui.dc(h) ? gui.dc(h).rop2 || 13 : api.fail(6)));
  add('SetROP2', 2, (h, mode) => {
    const dc = gui.dc(h);
    if (!dc) return api.fail(6);
    if (mode < 1 || mode > 16) return api.fail(87);
    const previous = dc.rop2 || 13;
    dc.rop2 = mode;
    return previous;
  });
  const write = (ptr, coords) => {
    checkBuffer(m, ptr, 8);
    m.w32(ptr, coords[0]);
    m.w32(ptr + 4, coords[1]);
  };
  add('GetMapMode', 1, (h) => (gui.dc(h) ? mapping(gui.dc(h)).mode : api.fail(6)));
  add('SetMapMode', 2, (h, mode) => {
    const dc = gui.dc(h);
    if (!dc) return api.fail(6);
    if (mode < 1 || mode > 8) return api.fail(87);
    const map = mapping(dc),
      previous = map.mode;
    const units = [0, 1, 254, 2540, 100, 1000, 1440, 254];
    if (mode !== 8 && !(mode === 7 && previous === 7)) {
      map.windowExt = [units[mode], units[mode]];
      map.viewportExt = mode === 1 ? [1, 1] : [96, -96];
    }
    map.mode = mode;
    return previous;
  });
  for (const space of ['Window', 'Viewport'])
    for (const field of ['Org', 'Ext']) {
      const key = space.toLowerCase() + field,
        extent = field === 'Ext';
      add('Get' + space + field + 'Ex', 2, (h, out) => {
        if (!gui.dc(h) || !out) return api.fail(87);
        write(out, mapping(gui.dc(h))[key]);
        return 1;
      });
      add('Set' + space + field + 'Ex', 4, (h, x, y, out) => {
        if (!gui.dc(h)) return api.fail(6);
        const map = mapping(gui.dc(h));
        if (extent && map.mode >= 7 && (!x || !y)) return api.fail(87);
        if (out) write(out, map[key]);
        if (!extent || map.mode >= 7) map[key] = [x | 0, y | 0];
        return 1;
      });
      if (!extent)
        add('Offset' + space + 'OrgEx', 4, (h, x, y, out) => {
          if (!gui.dc(h)) return api.fail(6);
          const map = mapping(gui.dc(h)),
            prev = map[key];
          if (out) write(out, prev);
          map[key] = [(prev[0] + x) | 0, (prev[1] + y) | 0];
          return 1;
        });
    }
  for (const [name, inverse] of [
    ['LPtoDP', false],
    ['DPtoLP', true]
  ])
    add(name, 3, (h, buf, n) => {
      if (!gui.dc(h) || !buf || n > 0x100000) return api.fail(87);
      checkBuffer(m, buf, n * 8);
      const map = mapping(gui.dc(h));
      for (let i = 0; i < n; i++) {
        const ptr = buf + 8 * i;
        write(ptr, point(map, m.i32(ptr), m.i32(ptr + 4), inverse));
      }
      return 1;
    });
  const clipBox = api.lookup('gdi32.dll', 'GetClipBox').fn;
  add('GetClipBox', 2, (h, out) => {
    const result = clipBox(h, out),
      map = gui.dc(h)?.mapping;
    if (result > 1 && map) {
      const [l, t, r, b] = [0, 4, 8, 12].map((i) => m.i32(out + i));
      const pts = [
        [l, t],
        [r, t],
        [l, b],
        [r, b]
      ].map(([x, y]) => point(map, x, y, true));
      const xs = pts.map((p) => p[0]),
        ys = pts.map((p) => p[1]);
      [Math.min(...xs), Math.min(...ys), Math.max(...xs), Math.max(...ys)].forEach((n, i) =>
        m.w32(out + 4 * i, n)
      );
    }
    return result;
  });
  const save = api.lookup('gdi32.dll', 'SaveDC').fn;
  add('SaveDC', 1, (h) => {
    const level = save(h);
    if (level) {
      const dc = gui.dc(h);
      Object.assign(dc.savedStates[level - 1], {
        mapping: structuredClone(mapping(dc)),
        bitmap: dc.bitmap,
        rop2: dc.rop2 || 13
      });
    }
    return level;
  });
  const draw = gui.draw;
  gui.draw = function (h, command) {
    if (command.surface === 'nonclient') return draw.call(this, h, command);
    const dc = gui.dc(h),
      map = dc?.mapping;
    if (dc?.rop2 && dc.rop2 !== 13 && command.op !== 'pixels' && command.op !== 'text')
      command = { ...command, rop2: dc.rop2 };
    if (!map || command.x === undefined) return draw.call(this, h, command);
    const [x, y] = point(map, command.x, command.y);
    const c = { ...command, x, y };
    if (command.x2 !== undefined) [c.x2, c.y2] = point(map, command.x2, command.y2);
    if (command.width !== undefined) {
      const [r, b] = point(map, command.x + command.width, command.y + command.height);
      c.x = Math.min(x, r);
      c.y = Math.min(y, b);
      c.width = Math.abs(r - x);
      c.height = Math.abs(b - y);
    }
    if (command.font)
      c.font = {
        ...command.font,
        height: Math.max(1, Math.round(Math.abs(scale(map)[1] * command.font.height)))
      };
    return draw.call(this, h, c);
  };
}
