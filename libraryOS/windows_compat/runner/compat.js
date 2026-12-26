// SPDX-License-Identifier: MIT
import { installDeviceContexts } from './device-contexts.js';
import { installFileSupport } from './file-support.js';
import { installStringFormatting } from './format.js';
import { installFiberStorage } from './fiber-storage.js';
import { installClipboard } from './clipboard.js';
import { installX87 } from './x87.js';
import { installComboBox } from './combobox.js';
import { installDialogs } from './dialogs.js';
import { installMapping } from './gdi-mapping.js';
import { installBitmaps } from './bitmaps.js';
import { installStatusBar } from './status-bar.js';
import { installToolbar } from './toolbar.js';
import { ansiDecode } from './runtime/memory.js';
import { Win32 } from './runtime/win32.js';
import { checkBuffer } from './runtime/files.js';
import { installFontEnumeration } from './font-api.js';
import { GUI } from './runtime/gui.js';
import { installProcessParameters } from './process-parameters.js';
import { installCodePages } from './code-page.js';
import { installHeapFree } from './heap.js';
import { windowOrigin } from './runtime/window-coordinates.js';

// Install before the PE loader resolves its IAT, including imports needed by CRT startup.
export function installWindowsApis() {
  installX87();
  installHeapFree();
  const systemModule = Win32.prototype.isSystemModule;
  Win32.prototype.isSystemModule = function (name) {
    return (
      ['d2d1.dll', 'dwrite.dll', 'msvfw32.dll'].includes(name.toLowerCase()) ||
      systemModule.call(this, name)
    );
  };
  const installGUI = GUI.prototype.install;
  GUI.prototype.install = function () {
    installGUI.call(this);
    // The legacy Help viewer has no open session in this profile. HELP_QUIT
    // releases that session; requests to open a help file need a viewer.
    for (const suffix of ['A', 'W'])
      this.api.add('user32.dll', 'WinHelp' + suffix, 4,
        (_hwnd, _file, command) => command === 2 ? 1 : this.api.fail(2));
    const showWindow = this.api.lookup('user32.dll', 'ShowWindow').fn;
    this.api.add('user32.dll', 'ShowWindow', 2, (hwnd, command) => {
      const w = this.window(hwnd);
      if (w) w.hiddenByOwner = false;
      return showWindow(hwnd, command);
    });
    this.api.add('user32.dll', 'ShowOwnedPopups', 2, (owner, show) => {
      if (!this.window(owner)) return this.api.fail(1400);
      const popups = [...this.windows.values()].filter(
        w => w.parent === owner && (w.style & 0x80000000) && !(w.style & 0x40000000)
      );
      let index = 0;
      const next = () => {
        while (index < popups.length) {
          const w = popups[index++];
          if (this.window(w.hwnd) !== w || (show ? !w.hiddenByOwner : !w.visible)) continue;
          w.hiddenByOwner = !show;
          return this.send(w.hwnd, 0x18, +!!show, show ? 3 : 1, w.wide, next);
        }
        return 1;
      };
      return next();
    });
    installFontEnumeration(this.api);
    installBitmaps(this);
    installMapping(this);
    installComboBox(this);
    installDialogs(this);
    installStatusBar(this);
    installToolbar(this);
    const menuOffset = (h, includeSelf = true) => {
      let w = this.window(h),
        dy = 0;
      if (!includeSelf) w = w?.style & 0x40000000 ? this.window(w.parent) : null;
      while (w) {
        dy += w.menu ? 22 : 0;
        w = w.style & 0x40000000 ? this.window(w.parent) : null;
      }
      return dy;
    };
    for (const name of ['GetWindowRect', 'GetClientRect', 'ClientToScreen', 'ScreenToClient']) {
      const query = this.api.lookup('user32.dll', name).fn;
      this.api.add('user32.dll', name, 2, (h, ptr) => {
        const result = query(h, ptr);
        if (!result) return result;
        const window = this.window(h);
        if (name === 'GetClientRect')
          this.m.w32(ptr + 12, Math.max(0, this.m.i32(ptr + 12) - (window.menu ? 22 : 0)));
        else {
          const windowRect = name === 'GetWindowRect',
            dy = menuOffset(h, !windowRect) * (name === 'ScreenToClient' ? -1 : 1);
          this.m.w32(ptr + 4, this.m.i32(ptr + 4) + dy);
          if (windowRect) this.m.w32(ptr + 12, this.m.i32(ptr + 12) + dy);
        }
        return result;
      });
    }
    const mapPoints = this.api.lookup('user32.dll', 'MapWindowPoints').fn;
    this.api.add('user32.dll', 'MapWindowPoints', 4, (from, to, ptr, count) => {
      if ((from && !this.window(from)) || (to && !this.window(to)) || (count && !ptr))
        return this.api.fail(87);
      const old = mapPoints(from, to, ptr, count),
        dy = menuOffset(from) - menuOffset(to);
      if (dy)
        for (let i = 0; i < count; i++)
          this.m.w32(ptr + 8 * i + 4, this.m.i32(ptr + 8 * i + 4) + dy);
      return (old & 65535) | ((((old >> 16) + dy) & 65535) << 16);
    });
    installDeviceContexts(this);
  };
  // Windows hook procedures execute only inside the emulated process.
  function callHooks(gui, type, code, w, l, done) {
    const api = gui.api;
    const chain = api.windowHooks.filter((h) => gui.p.object(h, 'window-hook')?.hookType === type);
    function invoke(index, c, wp, lp, finish) {
      while (index < chain.length) {
        const hook = gui.p.object(chain[index++], 'window-hook');
        if (!hook) continue;
        const following = index;
        api.hookDispatch.push((nc, nw, nl) => invoke(following, nc, nw, nl, (v) => v));
        return {
          call: { address: hook.fn, args: [c, wp, lp] },
          then: (value) => {
            api.hookDispatch.pop();
            return finish(value);
          }
        };
      }
      return finish(0);
    }
    return invoke(0, code, w, l, done);
  }
  const defaultWindow = GUI.prototype.defWindow;
  GUI.prototype.defWindow = function (hwnd, msg, wp, lp, wide = false) {
    if (msg === 0x18 && (lp === 1 || lp === 3)) {
      const w = this.window(hwnd);
      if (w) {
        w.visible = !!wp;
        w.style = (wp ? w.style | 0x10000000 : w.style & ~0x10000000) >>> 0;
        this.notify(w);
        if (wp) this.queuePaint(w);
      }
      return 0;
    }
    if (msg !== 0x47) return defaultWindow.call(this, hwnd, msg, wp, lp, wide);
    const w = this.window(hwnd);
    if (!w || !lp) return 0;
    const flags = this.m.u32(lp + 24);
    const sized = () =>
      flags & 1 ? 0 : this.send(hwnd, 5, 0, ((w.height & 65535) << 16) | (w.width & 65535), wide);
    return flags & 2
      ? sized()
      : this.send(hwnd, 3, 0, ((w.y & 65535) << 16) | (w.x & 65535), wide, sized);
  };
  const send = GUI.prototype.send;
  GUI.prototype.send = function (hwnd, message, wp, lp, ...args) {
    if (!this.api.windowHooks.length) return send.call(this, hwnd, message, wp, lp, ...args);
    const block = this.p.heap.alloc(16, true);
    if (!block) throw Error('no memory for CWPSTRUCT');
    [lp, wp, message, hwnd].forEach((v, i) => this.m.w32(block + 4 * i, v));
    return callHooks(this, 4, 0, 1, block, () => {
      this.p.heap.free(block);
      return send.call(this, hwnd, message, wp, lp, ...args);
    });
  };
  GUI.prototype.beforeWindowCreate = function (w, cs, initialize, reject) {
    if (!this.api.windowHooks.length) return initialize();
    const block = this.p.heap.alloc(8, true);
    if (!block) throw Error('no memory for CBT_CREATEWND');
    this.m.w32(block, cs);
    return callHooks(this, 5, 3, w.hwnd, block, (prevent) => {
      this.p.heap.free(block);
      if (prevent) return reject(true);
      w.height = this.m.i32(cs + 16);
      w.width = this.m.i32(cs + 20);
      w.y = this.m.i32(cs + 24);
      w.x = this.m.i32(cs + 28);
      return initialize();
    });
  };
  const input = GUI.prototype.input;
  const writeMessage = GUI.prototype.msgStruct;
  GUI.prototype.msgStruct = function (out, msg) {
    if (msg.keyboardState) {
      this.keys = new Set(msg.keyboardState);
      this.keyChars.set(msg.wParam, msg.character);
    }
    return writeMessage.call(this, out, msg);
  };
  GUI.prototype.input = function (event) {
    if (event.kind === 'dismiss-menu') {
      const w = this.window(event.hwnd);
      if (w?.menuPath?.length) {
        w.menuPath = [];
        this.paintMenu(w);
        this.queuePaint(w);
      }
      return;
    }
    if (event.kind === 'mouse') {
      const origin = windowOrigin(this, event.hwnd);
      if (event.screenX !== undefined) this.pointerPosition = [event.screenX, event.screenY];
      else if (origin) this.pointerPosition = [origin[0] + event.x, origin[1] + event.y];
    }
    if (event.kind !== 'key') return input.call(this, event);
    const queue = this.p.messageQueue,
      start = queue.length,
      dispatched = this.keys;
    this.keys = this.physicalKeys ||= new Set();
    try {
      const result = input.call(this, event);
      for (const message of queue.slice(start)) {
        message.keyboardState = [...this.keys];
        message.character = event.char || '';
      }
      return result;
    } finally {
      this.keys = dispatched;
    }
  };
  const installKernel = Win32.prototype.installKernel;
  Win32.prototype.installKernel = function () {
    installKernel.call(this);
    installCodePages(this);
    installProcessParameters(this);
    installFileSupport(this);
    for (const suffix of ['A', 'W']) {
      const byName = this.lookup('kernel32.dll', 'GetModuleHandle' + suffix).fn;
      this.add('kernel32.dll', 'GetModuleHandleEx' + suffix, 3, (flags, name, out) => {
        if (!out || (flags & ~7) || (flags & 3) === 3) return this.fail(87);
        checkBuffer(this.m, out, 4);
        let handle;
        if (flags & 4) {
          const image = this.p.loader.order.find(mod => name >= mod.base && name - mod.base < mod.size);
          const bridge = this.traps.get(name);
          handle = image?.base ?? (bridge ? this.systemHandle(bridge.dll) : 0);
        } else handle = byName(name);
        // Loaded PE images and imported system modules stay resident until process exit.
        this.m.w32(out, handle || 0);
        return handle ? 1 : this.fail(126);
      });
    }
    // GlobalLock returns the allocation address for both movable and fixed blocks.
    this.add('kernel32.dll', 'GlobalHandle', 1, ptr => {
      for (const [handle, block] of this.p.handles)
        if (block.type === 'global' && block.ptr === ptr) return handle;
      return this.p.heap.blocks.has(ptr) ? ptr : this.fail(6);
    });
    for (const wide of [false, true])
      this.add(
        'kernel32.dll',
        'CompareString' + (wide ? 'W' : 'A'),
        6,
        (lcid, flags, a, na, b, nb) => {
          if (![0, 0x7f, 0x400, 0x800, 0x409, 0x411].includes(lcid) || !a || !b)
            return this.fail(87);
          if (flags & ~(1 | 2 | 4 | 0x1000 | 0x10000 | 0x20000)) return this.fail(1004);
          const get = (ptr, n) => {
            let value;
            n |= 0;
            if (n < 0) value = this.str(ptr, wide);
            else {
              if (n > 1048576) throw Error('comparison string exceeds limit');
              checkBuffer(this.m, ptr, n * (wide ? 2 : 1), 'r');
              value = wide
                ? Array.from({ length: n }, (_, i) =>
                    String.fromCharCode(this.m.u16(ptr + i * 2))
                  ).join('')
                : ansiDecode(this.m.read(ptr, n));
            }
            if (flags & 0x20000) value = value.normalize('NFKC');
            if (flags & 0x10000)
              value = value.replace(/[ァ-ヶ]/g, (c) => String.fromCharCode(c.charCodeAt(0) - 0x60));
            if (flags & 1) value = value.toLowerCase();
            if (flags & 2) value = value.normalize('NFD').replace(/\p{M}/gu, '');
            if (flags & 4) value = value.replace(/[\p{P}\p{S}\s]/gu, '');
            return value;
          };
          const result = get(a, na).localeCompare(get(b, nb));
          return result < 0 ? 1 : result > 0 ? 3 : 2;
        }
      );
    this.add('shell32.dll', 'DragAcceptFiles', 2, (h, accept) => {
      const w = this.gui.window(h);
      if (!w) return this.fail(1400);
      w.exStyle = accept ? w.exStyle | 16 : w.exStyle & ~16;
      return 0;
    });
    this.add('user32.dll', 'GetLastActivePopup', 1, (h) => {
      const w = this.gui.window(h);
      if (!w) return this.fail(1400);
      let cur = this.gui.window(this.gui.focus);
      while (cur && cur.style & 0x40000000) cur = this.gui.window(cur.parent);
      if (cur?.parent === h) w.lastActivePopup = cur.hwnd;
      return this.gui.window(w.lastActivePopup)?.parent === h ? w.lastActivePopup : h;
    });
    installClipboard(this);
    for (const suffix of ['W', 'A'])
      this.add('shlwapi.dll', 'SHSetValue' + suffix, 6, (key, sub, name, type, data, size) => {
        const set = this.lookup('advapi32.dll', 'RegSetValueEx' + suffix).fn;
        if (!sub || !(suffix === 'W' ? this.m.u16(sub) : this.m.u8(sub)))
          return set(key, name, 0, type, data, size);
        const ptr = this.p.heap.alloc(4, true);
        if (!ptr) return 8;
        try {
          const error = this.lookup('advapi32.dll', 'RegCreateKeyEx' + suffix).fn(
            key,
            sub,
            0,
            0,
            0,
            2,
            0,
            ptr,
            0
          );
          if (error) return error;
          const h = this.m.u32(ptr);
          try {
            return set(h, name, 0, type, data, size);
          } finally {
            this.lookup('advapi32.dll', 'RegCloseKey').fn(h);
          }
        } finally {
          this.p.heap.free(ptr);
        }
      });
    for (const suffix of ['W', 'A'])
      this.add('shlwapi.dll', 'SHGetValue' + suffix, 6, (key, sub, name, type, data, size) => {
        const query = this.lookup('advapi32.dll', 'RegQueryValueEx' + suffix).fn;
        if (!sub || !(suffix === 'W' ? this.m.u16(sub) : this.m.u8(sub)))
          return query(key, name, 0, type, data, size);
        const ptr = this.p.heap.alloc(4, true);
        if (!ptr) return 8;
        try {
          const error = this.lookup('advapi32.dll', 'RegOpenKeyEx' + suffix).fn(
            key,
            sub,
            0,
            1,
            ptr
          );
          if (error) return error;
          const h = this.m.u32(ptr);
          try {
            return query(h, name, 0, type, data, size);
          } finally {
            this.lookup('advapi32.dll', 'RegCloseKey').fn(h);
          }
        } finally {
          this.p.heap.free(ptr);
        }
      });
    this.add('kernel32.dll', 'IsValidLocale', 2, (lcid, flags) =>
      (flags === 1 || flags === 2) && lcid === 0x409 ? 1 : 0
    );
    this.add('kernel32.dll', 'IsValidLocaleName', 1, (name) =>
      name && ['en-us', 'en', ''].includes(this.m.wstr(name).toLowerCase()) ? 1 : 0
    );
    this.add('kernel32.dll', 'GetThreadLocale', 0, () => 0x409);
    this.add('kernel32.dll', 'SetThreadLocale', 1, (lcid) =>
      [0x409, 0x400, 0x800].includes(lcid) ? 1 : this.fail(87)
    );
    for (const wide of [true, false])
      this.add('kernel32.dll', 'EnumSystemLocales' + (wide ? 'W' : 'A'), 2, (proc, flags) => {
        if (!proc || flags & ~7 || (flags & 3) === 3) return this.fail(87);
        const name = this.p.heap.alloc(9 * (wide ? 2 : 1), true);
        if (!name) return this.fail(8);
        this.m.string(name, '00000409', wide, 9);
        return this.p.call(proc, [name], () => {
          this.p.heap.free(name);
          return 1;
        });
      });
    installFiberStorage(this);
    installStringFormatting(this);
    this.add('user32.dll', 'GetSystemMenu', 2, (h, reset) => {
      const w = this.gui.window(h);
      if (!w) return this.fail(1400);
      if (reset) {
        if (w.systemMenu) this.lookup('user32.dll', 'DestroyMenu').fn(w.systemMenu);
        w.systemMenu = 0;
        return 0;
      }
      if (!(w.style & 0x00080000)) return 0;
      if (!w.systemMenu)
        w.systemMenu = this.p.handle('menu', {
          items: [
            [0xf120, 'Restore'],
            [0xf010, 'Move'],
            [0xf000, 'Size'],
            [0xf020, 'Minimize'],
            [0xf030, 'Maximize'],
            [0, ''],
            [0xf060, 'Close']
          ].map(([id, text]) => ({ id, text, flags: id ? 0 : 0x800, submenu: 0 }))
        });
      return w.systemMenu;
    });
    this.add('user32.dll', 'GetForegroundWindow', 0, () =>
      this.lookup('user32.dll', 'GetActiveWindow').fn()
    );
    this.add('user32.dll', 'SetForegroundWindow', 1, (h) => {
      if (!this.gui.window(h)) return 0;
      this.lookup('user32.dll', 'SetActiveWindow').fn(h);
      return 1;
    });
    this.add('user32.dll', 'SetParent', 2, (h, parent) => {
      const w = this.gui.window(h);
      if (!w || (parent && !this.gui.window(parent))) return this.fail(1400);
      const seen = new Set([h]);
      for (let cur = this.gui.window(parent); cur; cur = this.gui.window(cur.parent)) {
        if (seen.has(cur.hwnd)) return this.fail(87);
        seen.add(cur.hwnd);
      }
      const old = w.parent;
      w.parent = parent;
      this.gui.notify(w);
      return old;
    });
    // Classic GDI is the installed renderer; no visual-style files are installed.
    this.add('uxtheme.dll', 'IsAppThemed', 0, () => 0);
    this.add('uxtheme.dll', 'IsThemeActive', 0, () => 0);
    this.add('uxtheme.dll', 'GetThemeAppProperties', 0, () => 0);
    this.add('uxtheme.dll', 'OpenThemeData', 2, () => 0);
    this.add('user32.dll', 'IsZoomed', 1, (h) =>
      Number(!!(this.gui.window(h)?.style & 0x01000000))
    );
    this.add('user32.dll', 'IsIconic', 1, (h) =>
      Number(!!(this.gui.window(h)?.style & 0x20000000))
    );
    const adjust = (r, style, menu, ex) => {
      if (!r) return this.fail(87);
      checkBuffer(this.m, r, 16);
      const frame =
        (style & 0x40000 ? 4 : style & 0xc00000 ? 1 : 0) + (ex & 0x200 ? 2 : ex & 0x20000 ? 1 : 0);
      const caption = (style & 0xc00000) === 0xc00000 ? (ex & 0x80 ? 18 : 22) : 0;
      const delta = [-frame, -frame - caption - (menu ? 20 : 0), frame, frame];
      delta.forEach((v, i) => this.m.w32(r + i * 4, this.m.i32(r + i * 4) + v));
      return 1;
    };
    this.add('user32.dll', 'AdjustWindowRectEx', 4, adjust);
    this.add('user32.dll', 'AdjustWindowRect', 3, (r, style, menu) => adjust(r, style, menu, 0));
    const children = (h) =>
      [...this.gui.windows.values()]
        .filter((w) => (w.style & 0x40000000 ? w.parent : 0) === h)
        .sort((a, b) => (b.zOrder ?? b.hwnd) - (a.zOrder ?? a.hwnd));
    this.add('user32.dll', 'BringWindowToTop', 1, (h) =>
      this.lookup('user32.dll', 'SetWindowPos').fn(h, 0, 0, 0, 0, 0, 3)
    );
    this.add('user32.dll', 'GetTopWindow', 1, (h) =>
      h && !this.gui.window(h) ? this.fail(1400) : children(h)[0]?.hwnd || 0
    );
    this.add('user32.dll', 'GetWindow', 2, (h, cmd) => {
      const w = this.gui.window(h);
      if (!w) return this.fail(1400);
      const siblings = children(w.style & 0x40000000 ? w.parent : 0),
        i = siblings.findIndex((s) => s.hwnd === h);
      if (cmd === 4) return w.style & 0x40000000 ? 0 : w.parent || 0;
      if (cmd === 5) return children(h)[0]?.hwnd || 0;
      if (cmd === 6) return children(0).find((s) => s.parent === h && s.enabled)?.hwnd || h;
      return (
        { 0: siblings[0], 1: siblings.at(-1), 2: siblings[i + 1], 3: siblings[i - 1] }[cmd]?.hwnd ||
        0
      );
    });
    this.add('user32.dll', 'BeginDeferWindowPos', 1, (count) =>
      (count | 0) < 0 ? this.fail(87) : this.p.handle('deferred-layout', { updates: [] })
    );
    this.add('user32.dll', 'DeferWindowPos', 8, (group, ...args) => {
      const batch = this.p.object(group, 'deferred-layout');
      if (!batch) return this.fail(6);
      if (!this.gui.window(args[0]) || batch.updates.length >= 4096) {
        this.p.releaseHandle(group);
        return this.fail(87);
      }
      batch.updates.push(args);
      return group;
    });
    this.add('user32.dll', 'EndDeferWindowPos', 1, (group) => {
      const batch = this.p.object(group, 'deferred-layout');
      if (!batch) return this.fail(6);
      this.p.releaseHandle(group);
      const move = this.lookup('user32.dll', 'SetWindowPos').fn;
      let index = 0;
      const after = (r, next) =>
        r?.call ? { ...r, then: (v) => after(r.then ? r.then(v) : v, next) } : next(r);
      const apply = (ok) =>
        ok && index < batch.updates.length ? after(move(...batch.updates[index++]), apply) : ok;
      return apply(1);
    });
    this.add('user32.dll', 'SetWindowPos', 7, (hwnd, after, x, y, cx, cy, flags) => {
      const gui = this.gui,
        w = gui.window(hwnd);
      if (!w) return this.fail(1400);
      if (!(flags & 4) && ![0, 1, 0xfffffffe, 0xffffffff].includes(after) && !gui.window(after))
        return this.fail(1400);
      const record = this.p.heap.alloc(28, true);
      if (!record) return this.fail(8);
      [hwnd, after, x, y, cx, cy, flags].forEach((v, i) => this.m.w32(record + 4 * i, v));
      const finish = () => {
        this.p.heap.free(record);
        return 1;
      };
      const apply = () => {
        flags = this.m.u32(record + 24);
        if (!(flags & 4)) {
          const insertAfter = this.m.u32(record + 4);
          if (insertAfter !== hwnd) {
            const group = children(w.style & 0x40000000 ? w.parent : 0)
              .filter((child) => child !== w)
              .reverse();
            const target = group.findIndex((child) => child.hwnd === insertAfter);
            const index = insertAfter === 1 ? 0 : target < 0 ? group.length : target;
            group.splice(index, 0, w);
            group.forEach((child, i) => {
              child.zOrder = i;
            });
            this.p.emit('window', { op: 'order', order: group.map((child) => child.hwnd) });
          }
        }
        if (!(flags & 2)) {
          w.x = this.m.i32(record + 8);
          w.y = this.m.i32(record + 12);
        }
        if (!(flags & 1)) {
          w.width = Math.max(0, this.m.i32(record + 16));
          w.height = Math.max(0, this.m.i32(record + 20));
        }
        if (flags & 64) {
          w.style |= 0x10000000;
          w.visible = true;
        }
        if (flags & 128) {
          w.style &= ~0x10000000;
          w.visible = false;
        }
        gui.notify(w);
        if (w.visible && !(flags & 8)) gui.queuePaint(w);
        return gui.send(hwnd, 0x47, 0, record, w.wide, finish);
      };
      return flags & 0x400 ? apply() : gui.send(hwnd, 0x46, 0, record, w.wide, apply);
    });
    for (const suffix of ['A', 'W']) {
      const wide = suffix === 'W';
      this.add('user32.dll', 'GetClassInfo' + suffix, 3, (instance, ptr, out) => {
        if (!ptr || !out) return this.fail(87);
        const cls =
          ptr < 65536
            ? [...this.gui.classes.values()].find((c) => c.atom === ptr)
            : this.gui.classes.get(this.str(ptr, wide).toLowerCase());
        if (!cls || (instance && cls.instance && cls.instance !== instance)) return this.fail(1411);
        checkBuffer(this.m, out, 40);
        cls.menuBuffers ||= {};
        const intern = (key, value) => {
          if (!cls.menuBuffers[key]) cls.menuBuffers[key] = this.p.heap.string(value, wide);
          return cls.menuBuffers[key];
        };
        const menu = cls.menu < 65536 ? cls.menu : intern(suffix, cls.menuName);
        const name = intern('class' + suffix, cls.name);
        [
          cls.style,
          cls.proc,
          cls.classExtra,
          cls.windowExtra,
          cls.instance,
          cls.icon,
          cls.cursor,
          cls.background,
          menu,
          name
        ].forEach((v, i) => this.m.w32(out + i * 4, v));
        return 1;
      });
    }
    this.add('kernel32.dll', 'GetTimeZoneInformation', 1, (out) => {
      if (!out) return this.fail(87, 0xffffffff);
      checkBuffer(this.m, out, 172);
      this.m.fill(out, 172);
      this.m.string(out + 4, 'UTC', true, 32);
      this.m.string(out + 88, 'UTC', true, 32);
      return 0; // The guest clock is UTC and does not observe daylight saving time.
    });
    let filter = 0;
    const comCall = (object, slot, then) => ({
      call: { address: this.m.u32(this.m.u32(object) + 4 * slot), args: [object] },
      then
    });
    this.add('ole32.dll', 'CoRegisterMessageFilter', 2, (incoming, out) => {
      if (apartment !== 2 || !comRefs) return 1;
      if (out) checkBuffer(this.m, out, 4);
      const replace = () => {
        const old = filter;
        filter = incoming;
        if (out) this.m.w32(out, old);
        else if (old) return comCall(old, 2, () => 0);
        return 0;
      };
      return incoming ? comCall(incoming, 1, replace) : replace();
    });
    let apartment = null,
      comRefs = 0,
      oleRefs = 0;
    const initialize = (reserved, flags) => {
      if (reserved || flags & ~14) return 0x80070057;
      const mode = flags & 2;
      if (comRefs && mode !== apartment) return 0x80010106;
      apartment = mode;
      return comRefs++ ? 1 : 0;
    };
    const uninitialize = () => {
      if (comRefs && !--comRefs) apartment = null;
    };
    this.add('ole32.dll', 'CoInitializeEx', 2, initialize);
    this.add('ole32.dll', 'CoInitialize', 1, (reserved) => initialize(reserved, 2));
    this.add('ole32.dll', 'CoUninitialize', 0, uninitialize);
    // The supported apartments have no COM-loaded in-process servers.
    // Ordinary PE imports belong to the module loader, not this idle sweep.
    this.add('ole32.dll', 'CoFreeUnusedLibraries', 0, () => 0);
    this.add('ole32.dll', 'CoDisconnectObject', 2, (object, reserved) => {
      if (!object || reserved) return 0x80070057;
      const tmp = this.p.heap.alloc(20, true);
      this.m.write(tmp, Uint8Array.of(3, 0, 0, 0, 0, 0, 0, 0, 0xc0, 0, 0, 0, 0, 0, 0, 0x46));
      return {
        call: { address: this.m.u32(this.m.u32(object)), args: [object, tmp, tmp + 16] },
        then: hr => {
          const marshal = this.m.u32(tmp + 16);
          this.p.heap.free(tmp);
          // The standard marshaler has no external connections in this profile.
          if ((hr >>> 0) === 0x80004002) return 0;
          if (hr) return hr;
          if (!marshal) return 0x80004003;
          return {
            call: { address: this.m.u32(this.m.u32(marshal) + 32), args: [marshal, 0] },
            then: result => comCall(marshal, 2, () => result)
          };
        }
      };
    });
    this.add('ole32.dll', 'OleInitialize', 1, (reserved) => {
      const hr = initialize(reserved, 2);
      if (hr === 0 || hr === 1) ++oleRefs;
      return hr;
    });
    this.add('ole32.dll', 'OleUninitialize', 0, () => {
      if (oleRefs) {
        --oleRefs;
        uninitialize();
      }
    });

    let cookie;
    const pointer = (value) => {
      if (cookie === undefined) cookie = windowsPointerCookie();
      return (value ^ cookie) >>> 0;
    };
    this.add('kernel32.dll', 'EncodePointer', 1, pointer);
    this.add('kernel32.dll', 'DecodePointer', 1, pointer);
    this.add('shlwapi.dll', 'PathFindFileNameW', 1, (ptr) => {
      if (!ptr) return 0;
      const path = this.m.wstr(ptr);
      let start = 0;
      for (let i = 0; i + 1 < path.length; i++)
        if ('\\/:'.includes(path[i]) && !'\\/'.includes(path[i + 1])) start = i + 1;
      return ptr + start * 2;
    });
    this.add('shlwapi.dll', 'PathRemoveFileSpecW', 1, (ptr) => {
      if (!ptr) return 0;
      const path = this.m.wstr(ptr);
      const root = /^(?:[A-Za-z]:\\|\\\\[^\\]+\\[^\\]+|\\)/.exec(path)?.[0] || '';
      if (path.length <= root.length) return 0;
      const slash = Math.max(path.lastIndexOf('\\'), path.lastIndexOf('/'), root.length);
      this.m.w16(ptr + slash * 2, 0);
      return 1;
    });
    this.add('shlwapi.dll', 'PathFindExtensionW', 1, (ptr) => {
      if (!ptr) return 0;
      const path = this.m.wstr(ptr);
      let extension = path.length;
      for (let i = 0; i < path.length; i++) {
        if (path[i] === '\\' || path[i] === ' ' || path[i] === '/') extension = path.length;
        else if (path[i] === '.') extension = i;
      }
      return ptr + extension * 2;
    });
    let errorMode = 0;
    this.add('kernel32.dll', 'SetErrorMode', 1, (mode) => {
      const old = errorMode;
      errorMode = mode >>> 0;
      return old;
    });
    this.add('kernel32.dll', 'GetErrorMode', 0, () => errorMode);
    function profileInt(api, section, key, fallback, file, wide) {
      if (!section || !key) return fallback;
      let path = file || 'C:/Windows/win.ini';
      if (!/[\\/]/.test(path)) path = 'C:/Windows/' + path;
      if (!api.vfs.exists(path)) return fallback;
      const bytes = api.vfs.readFile(path);
      const text =
        bytes[0] === 255 && bytes[1] === 254
          ? new TextDecoder('utf-16le').decode(bytes.subarray(2))
          : ansiDecode(bytes);
      const wanted = api.str(section, wide).toUpperCase(),
        entry = api.str(key, wide).toUpperCase();
      let active = false;
      for (let line of text.split(/\r?\n/)) {
        line = line.trim();
        if (line.startsWith('[') && line.endsWith(']')) {
          active = line.slice(1, -1).trim().toUpperCase() === wanted;
          continue;
        }
        if (!active || line.startsWith(';')) continue;
        const sep = line.indexOf('=');
        if (sep < 0 || line.slice(0, sep).trim().toUpperCase() !== entry) continue;
        const value = parseInt(line.slice(sep + 1).trim(), 0);
        return Number.isFinite(value) ? value >>> 0 : 0;
      }
      return fallback;
    }
    for (const suffix of ['A', 'W']) {
      const wide = suffix === 'W';
      this.add('kernel32.dll', 'GetProfileInt' + suffix, 3, (s, k, d) =>
        profileInt(this, s, k, d, null, wide)
      );
      this.add('kernel32.dll', 'GetPrivateProfileInt' + suffix, 4, (s, k, d, f) =>
        profileInt(this, s, k, d, f ? this.str(f, wide) : null, wide)
      );
    }
    const monitor = this.p.handle('monitor', {});
    this.add('user32.dll', 'EnumDisplayMonitors', 4, (dc, clip, proc, param) => {
      if (!proc || (dc && !this.gui.dc(dc))) return this.fail(87);
      let rect = [0, 0, 960, 640];
      if (clip) {
        checkBuffer(this.m, clip, 16, 'r');
        rect = rect.map((v, i) => (i < 2 ? Math.max : Math.min)(v, this.m.u32(clip + 4 * i) | 0));
      }
      if (rect[2] <= rect[0] || rect[3] <= rect[1]) return 1;
      const temp = this.p.heap.alloc(16, true);
      if (!temp) return this.fail(8);
      rect.forEach((v, i) => this.m.w32(temp + 4 * i, v));
      return {
        call: { address: proc, args: [monitor, dc, temp, param] },
        then: (ok) => {
          this.p.heap.free(temp);
          return ok ? 1 : 0;
        }
      };
    });
    for (const suffix of ['A', 'W'])
      this.add('user32.dll', 'GetMonitorInfo' + suffix, 2, (h, out) => {
        if (h !== monitor || !out) return this.fail(87);
        const size = this.m.u32(out),
          extended = suffix === 'W' ? 104 : 72;
        if (size !== 40 && size !== extended) return this.fail(87);
        checkBuffer(this.m, out, size);
        [0, 0, 960, 640, 0, 0, 960, 640, 1].forEach((v, i) => this.m.w32(out + 4 + i * 4, v));
        if (size === extended) this.m.string(out + 40, '\\\\.\\DISPLAY1', suffix === 'W', 32);
        return 1;
      });
    this.add('user32.dll', 'MonitorFromPoint', 3, (x, y, flags) =>
      ((x | 0) >= 0 && (x | 0) < 960 && (y | 0) >= 0 && (y | 0) < 640) || flags ? monitor : 0
    );
    this.add('user32.dll', 'MonitorFromRect', 2, (r, flags) => {
      if (!r) return 0;
      checkBuffer(this.m, r, 16, 'r');
      return flags ||
        ((this.m.u32(r) | 0) < 960 &&
          (this.m.u32(r + 4) | 0) < 640 &&
          (this.m.u32(r + 8) | 0) > 0 &&
          (this.m.u32(r + 12) | 0) > 0)
        ? monitor
        : 0;
    });
    this.add('user32.dll', 'MonitorFromWindow', 2, (h, flags) =>
      this.gui.window(h) || flags ? monitor : 0
    );
    this.add('gdi32.dll', 'GetTextCharsetInfo', 3, (dc, signature, flags) => {
      if (!this.gui.dc(dc) || flags) return this.fail(87, 1);
      if (signature) {
        checkBuffer(this.m, signature, 24);
        this.m.fill(signature, 24);
        this.m.w32(signature, 1);
        this.m.w32(signature + 16, 1);
      }
      return 0; // ANSI_CHARSET in the current Latin system-font backend
    });
    for (const suffix of ['A', 'W'])
      this.add('user32.dll', 'SystemParametersInfo' + suffix, 4, (action, size, out, flags) => {
        const wide = suffix === 'W';
        if (!out || flags) return this.fail(87);
        if (action === 0x29) {
          // SPI_GETNONCLIENTMETRICS, XP and Vista+ layouts
          if (!(wide ? [500, 504] : [340, 344]).includes(size) || this.m.u32(out) !== size)
            return this.fail(87);
          checkBuffer(this.m, out, size);
          this.m.fill(out + 4, size - 4);
          for (const [off, n] of [
            [4, 1],
            [8, 17],
            [12, 17],
            [16, 18],
            [20, 22],
            [116, 16],
            [120, 18],
            [216, 18],
            [220, 20]
          ])
            this.m.w32(out + off - (wide ? 0 : off >= 216 ? 64 : off >= 116 ? 32 : 0), n);
          const face = systemFonts()[0]?.face;
          if (!face) return this.fail(2);
          for (const off of wide ? [24, 124, 224, 316, 408] : [24, 92, 160, 220, 280]) {
            this.m.w32(out + off, -16);
            this.m.w32(out + off + 16, off === 24 ? 700 : 400);
            this.m.string(out + off + 28, face, wide, 32);
          }
          return 1;
        }
        if (action === 0x42 && size === 12 && this.m.u32(out) === 12) {
          checkBuffer(this.m, out, 12);
          this.m.w32(out + 4, 0);
          this.m.w32(out + 8, 0);
          return 1;
        }
        if (action === 0x30) {
          checkBuffer(this.m, out, 16);
          [0, 0, 960, 640].forEach((n, i) => this.m.w32(out + i * 4, n));
          return 1;
        }
        // The virtual desktop has no OS-wide preference changes.
        return this.fail(1439);
      });
    // Match the virtual OS version exposed by GetVersionEx in this personality (XP 5.1).
    const fields = [
      [2, 4, 5],
      [1, 8, 1],
      [0x20, 276, 0],
      [0x10, 278, 0],
      [4, 12, 2600],
      [8, 16, 2],
      [0x40, 280, 0],
      [0x80, 282, 1]
    ];
    this.add('kernel32.dll', 'VerSetConditionMask', 4, (lo, hi, type, condition) => {
      let mask = (BigInt(hi) << 32n) | BigInt(lo);
      for (let i = 0; i < 8; i++)
        if (type & (1 << i)) mask |= BigInt(condition & 7) << BigInt(i * 3);
      this.p.cpu.r[2] = Number(mask >> 32n);
      return Number(mask & 0xffffffffn);
    });
    for (const suffix of ['W', 'A'])
      this.add('kernel32.dll', 'VerifyVersionInfo' + suffix, 4, (info, types, lo, hi) => {
        const size = suffix === 'W' ? 284 : 156;
        if (!info || this.m.u32(info) !== size || !types || types & ~255) return this.fail(87);
        checkBuffer(this.m, info, size, 'r');
        const mask = (BigInt(hi) << 32n) | BigInt(lo);
        let group = 0,
          strict = false;
        for (const [bit, offset, actual] of fields) {
          if (!(bit & types)) continue;
          const at = info + offset - (offset >= 276 && suffix === 'A' ? 128 : 0);
          const required =
            offset < 276 ? this.m.u32(at) : offset === 282 ? this.m.u8(at) : this.m.u16(at);
          const condition = Number((mask >> BigInt((31 - Math.clz32(bit)) * 3)) & 7n);
          const relation = Math.sign(actual - required);
          if (bit === 0x40) {
            if (condition !== 6 && condition !== 7) return this.fail(87);
            if (
              condition === 6 ? (actual & required) !== required : required && !(actual & required)
            )
              return this.fail(1150);
          } else {
            if (condition < 1 || condition > 5) return this.fail(87);
            const ordered = [2, 1, 0x20, 0x10].includes(bit);
            const result = ordered && group ? group : relation;
            if (ordered && !group) group = relation;
            if (ordered && (condition === 2 || condition === 4)) strict = true;
            if (
              (condition === 1 && result !== 0) ||
              ((condition === 2 || condition === 3) && result < 0) ||
              ((condition === 4 || condition === 5) && result > 0) ||
              (!ordered && (condition === 2 || condition === 4) && !result)
            )
              return this.fail(1150);
          }
        }
        return strict && !group ? this.fail(1150) : 1;
      });
    // WH_CALLWNDPROC observes messages delivered to this emulated thread.
    this.windowHooks = [];
    this.hookDispatch = [];
    for (const suffix of ['A', 'W'])
      this.add('user32.dll', 'SetWindowsHookEx' + suffix, 4, (type, fn, module, tid) => {
        if (!fn) return this.fail(87);
        if (tid !== this.lookup('kernel32.dll', 'GetCurrentThreadId').fn()) return this.fail(1428);
        if (type !== 4 && type !== 5) return this.fail(1426);
        const h = this.p.handle('window-hook', { fn, hookType: type });
        this.windowHooks.unshift(h);
        return h;
      });
    this.add('user32.dll', 'UnhookWindowsHookEx', 1, (h) => {
      if (!this.p.object(h, 'window-hook')) return this.fail(1404);
      this.windowHooks = this.windowHooks.filter((id) => id !== h);
      this.p.releaseHandle(h);
      return 1;
    });
    this.add('user32.dll', 'CallNextHookEx', 4, (_h, code, wp, lp) => {
      const dispatch = this.hookDispatch.at(-1);
      return dispatch ? dispatch(code, wp, lp) : 0;
    });
    this.add('msvfw32.dll', 'DrawDibOpen', 0, () => this.p.handle('drawdib', {}));
    this.add('msvfw32.dll', 'DrawDibClose', 1, (h) => {
      if (!this.p.object(h, 'drawdib')) return 0;
      return this.p.releaseHandle(h) ? 1 : 0;
    });
    this.add(
      'msvfw32.dll',
      'DrawDibDraw',
      13,
      (h, dc, x, y, w, ht, info, bits, sx, sy, sw, sh, flags) => {
        if (!this.p.object(h, 'drawdib') || !info || !bits || flags) return 0;
        const width = this.m.u32(info + 4) | 0,
          height = Math.abs(this.m.u32(info + 8) | 0);
        if ((sw | 0) === -1) sw = width;
        if ((sh | 0) === -1) sh = height;
        if ((w | 0) === -1) w = sw;
        if ((ht | 0) === -1) ht = sh;
        const n = this.lookup('gdi32.dll', 'StretchDIBits').fn(
          dc,
          x,
          y,
          w,
          ht,
          sx,
          sy,
          sw,
          sh,
          bits,
          info,
          0,
          0x00cc0020
        );
        return n && (n | 0) !== -1 ? 1 : 0;
      }
    );
    this.add(
      'kernel32.dll',
      'GetVolumeInformationW',
      8,
      (root, label, nlabel, serial, max, flags, fs, nfs) => {
        if (root && !/^c:[\\/]$/i.test(this.m.wstr(root))) return this.fail(3);
        const name = 'Kagiroi',
          type = 'Browser86';
        if ((label && nlabel <= name.length) || (fs && nfs <= type.length)) return this.fail(234);
        for (const [ptr, bytes] of [
          [label, (name.length + 1) * 2],
          [fs, (type.length + 1) * 2],
          [serial, 4],
          [max, 4],
          [flags, 4]
        ])
          if (ptr) checkBuffer(this.m, ptr, bytes);
        if (label) this.m.string(label, name, true);
        if (fs) this.m.string(fs, type, true);
        if (serial) this.m.w32(serial, globalThis.volumeSerial);
        if (max) this.m.w32(max, 255);
        if (flags) this.m.w32(flags, 0x00000002 | 0x00000004); // preserved case, Unicode
        return 1;
      }
    );
    this.add('shlwapi.dll', 'PathIsUNCW', 1, (path) =>
      path && this.m.u16(path) === 92 && this.m.u16(path + 2) === 92 ? 1 : 0
    );
    this.add('shlwapi.dll', 'PathStripToRootW', 1, (path) => {
      if (!path) return 0;
      const value = this.m.wstr(path);
      const root = /^(?:[A-Za-z]:\\|\\\\[^\\]+\\[^\\]+(?=\\|$)|\\(?!\\))/.exec(value);
      if (!root) return 0;
      this.m.string(path, root[0], true);
      return 1;
    });
    // The software GDI backend exposes no Direct2D/DirectWrite COM interfaces.
    const noInterface = (kind, iid, out) => {
      if (!out) return 0x80004003;
      this.m.w32(out, 0);
      return !iid || kind > 1 ? 0x80070057 : 0x80004002;
    };
    const d2dFactory = (kind, iid, options, out) => noInterface(kind, iid, out);
    this.add('d2d1.dll', 'D2D1CreateFactory', 4, d2dFactory);
    this.add('d2d1.dll', 1, 4, d2dFactory);
    this.add('dwrite.dll', 'DWriteCreateFactory', 3, noInterface);
    const rotate = (angle, x, y, out) => {
      const bits = new DataView(new ArrayBuffer(4));
      const float = (n) => {
        bits.setUint32(0, n, true);
        return bits.getFloat32(0, true);
      };
      const r = (float(angle) * Math.PI) / 180,
        cx = float(x),
        cy = float(y);
      const c = Math.cos(r),
        s = Math.sin(r);
      checkBuffer(this.m, out, 24);
      [c, s, -s, c, cx * (1 - c) + cy * s, cy * (1 - c) - cx * s].forEach((n, i) => {
        bits.setFloat32(0, n, true);
        this.m.w32(out + i * 4, bits.getUint32(0, true));
      });
    };
    this.add('d2d1.dll', 'D2D1MakeRotateMatrix', 4, rotate);
    this.add('d2d1.dll', 2, 4, rotate);
    this.add('user32.dll', 'GetCursorPos', 1, (out) => {
      if (!out) return this.fail(87);
      checkBuffer(this.m, out, 8);
      const [x, y] = this.gui.pointerPosition || [0, 0];
      this.m.w32(out, x);
      this.m.w32(out + 4, y);
      return 1;
    });
    this.add('kernel32.dll', 'LCMapStringW', 6, (locale, flags, src, length, dst, capacity) => {
      length |= 0;
      capacity |= 0;
      if (!src || length < -1 || !length || capacity < 0 || (capacity && !dst))
        return this.fail(87);
      if (![0x100, 0x200].includes(flags)) return this.fail(1004);
      // Locale-specific casing outside the implemented locales is explicitly unsupported.
      const language = locale & 0x3ff;
      if (![0, 9, 17, 0x7f].includes(language)) return this.fail(87);
      let text;
      if (length === -1) text = this.m.wstr(src) + '\0';
      else {
        checkBuffer(this.m, src, length * 2, 'r');
        text = '';
        for (let i = 0; i < length; i++) text += String.fromCharCode(this.m.u16(src + i * 2));
      }
      const mapped = flags === 0x100 ? text.toLowerCase() : text.toUpperCase();
      if (!capacity) return mapped.length;
      if (capacity < mapped.length) return this.fail(122);
      checkBuffer(this.m, dst, mapped.length * 2, 'w');
      for (let i = 0; i < mapped.length; i++) this.m.w16(dst + i * 2, mapped.charCodeAt(i));
      return mapped.length;
    });
  };
}
