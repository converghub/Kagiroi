// SPDX-License-Identifier: MIT

export function installClipboard(api) {
  // A private clipboard for this emulated desktop, with no host clipboard bridge.
  const formats = new Map(),
    names = new Map();
  let clipboardOpen = false,
    opener = 0,
    clipboardOwner = 0;
  api.add('user32.dll', 'OpenClipboard', 1, (h) => {
    if (clipboardOpen) return api.fail(5);
    if (h && !api.gui.window(h)) return api.fail(1400);
    clipboardOpen = true;
    opener = h;
    return 1;
  });
  api.add('user32.dll', 'CloseClipboard', 0, () => {
    if (!clipboardOpen) return api.fail(1418);
    clipboardOpen = false;
    opener = 0;
    return 1;
  });
  api.add('user32.dll', 'EmptyClipboard', 0, () => {
    if (!clipboardOpen) return api.fail(1418);
    for (const h of new Set(formats.values())) {
      if (api.p.object(h, 'gdi')) api.p.releaseHandle(h);
      else api.lookup('kernel32.dll', 'GlobalFree').fn(h);
    }
    formats.clear();
    clipboardOwner = opener;
    return 1;
  });
  api.add('user32.dll', 'SetClipboardData', 2, (fmt, h) => {
    if (!clipboardOpen || !clipboardOwner) return api.fail(1418);
    if (!h) return api.fail(50);
    if (!fmt || (!api.p.object(h) && !api.p.heap.blocks.has(h))) return api.fail(6);
    formats.set(fmt, h);
    return h;
  });
  api.add('user32.dll', 'GetClipboardData', 1, (fmt) =>
    clipboardOpen ? formats.get(fmt) || 0 : api.fail(1418)
  );
  api.add('user32.dll', 'IsClipboardFormatAvailable', 1, (fmt) => (formats.has(fmt) ? 1 : 0));
  api.add('user32.dll', 'CountClipboardFormats', 0, () => formats.size);
  api.add('user32.dll', 'GetClipboardOwner', 0, () => clipboardOwner);
  for (const wide of [false, true])
    api.add('user32.dll', 'RegisterClipboardFormat' + (wide ? 'W' : 'A'), 1, (ptr) => {
      const name = ptr ? api.str(ptr, wide).toLowerCase() : '';
      if (!name || name.length > 255) return api.fail(87);
      if (!names.has(name)) {
        if (names.size >= 0x4000) return api.fail(8);
        names.set(name, 0xc000 + names.size);
      }
      return names.get(name);
    });
}
