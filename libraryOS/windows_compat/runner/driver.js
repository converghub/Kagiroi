// SPDX-License-Identifier: MIT
import * as std from 'std';
import * as os from 'os';
import { dialogFrameReference, focusedDialogId, present, pump } from './display.js';
import { PEImage } from './runtime/pe.js';
import { takePackageFile } from './image-loader.js';
import { GuestProcess } from './runtime/process.js';
import { installWindowsApis } from './compat.js';
import { selectedDocument } from './documents.js';
import { installedApplication, registerDocumentAssociation } from './catalog-store.js';
import { ProgressNotice } from './progress.js';
import { selectProcessCodePage } from './code-page.js';
import { enableNativeCpu } from './native-cpu.js';
import { cacheSystemGlyphs } from './font-api.js';

const modulesReady = os.now();
const elapsed = value => Math.round(value * 10) / 10;
globalThis.performance = { now: os.now };
globalThis.TextEncoder = class {
  encode(text = '') {
    return new Uint8Array(encodeUtf8(String(text).toWellFormed()));
  }
};
globalThis.TextDecoder = class {
  constructor(encoding = 'utf-8', { fatal = false } = {}) {
    this.encoding = encoding.toLowerCase();
    this.fatal = fatal;
  }
  decode(bytes = new Uint8Array()) {
    const copy = new Uint8Array(bytes).slice();
    if (this.encoding === 'utf-16le') {
      let text = '';
      for (let i = 0; i + 1 < copy.length; i += 2)
        text += String.fromCharCode(copy[i] | (copy[i + 1] << 8));
      if (this.fatal && (copy.length % 2 || !text.isWellFormed()))
        throw new TypeError('Invalid UTF-16');
      return (text + (copy.length % 2 ? '\uFFFD' : '')).toWellFormed();
    }
    if (this.encoding !== 'utf-8') throw new RangeError('Unsupported encoding');
    const text = decodeUtf8(copy.buffer);
    if (this.fatal) {
      const roundTrip = new Uint8Array(encodeUtf8(text));
      if (copy.length !== roundTrip.length || !copy.every((b, i) => b === roundTrip[i]))
        throw new TypeError('Invalid UTF-8');
    }
    return text;
  }
};

function readFile(path, size) {
  const file = std.open(path, 'rb');
  if (!file) throw Error('Cannot open package member ' + path);
  try {
    const data = new Uint8Array(size);
    let pos = 0;
    while (pos < size) {
      const n = file.read(data.buffer, pos, size - pos);
      if (n <= 0) throw Error('Short package member ' + path);
      pos += n;
    }
    if (file.getByte() !== -1) throw Error('Package member size changed');
    return data;
  } finally {
    file.close();
  }
}

// Quote one argument using the Windows C runtime's backslash/quote convention.
export function quoteArg(value) {
  if (value && !/[\s"]/.test(value)) return value;
  return '"' + value.replace(/(\\*)"/g, '$1$1\\"').replace(/\\+$/, '$&$&') + '"';
}

globalThis.systemGlyph = cacheSystemGlyphs(globalThis.systemGlyph);
installWindowsApis();
let args = scriptArgs.slice(1);
let installed, manifest;
if (args[0] === '--installed') {
  args.shift();
  const packageName = args.shift();
  if (!packageName || !/^[a-z0-9][a-z0-9+._-]{0,63}$/.test(packageName)) throw Error('Invalid package name');
  const catalogue = JSON.parse(std.loadFile('/usr/share/kagiroi/pkg/catalog/' + packageName + '/source.json'));
  if (catalogue.name !== packageName) throw Error('Invalid package catalogue');
  installed = installedApplication('/home/dawn/.local/share/kagiroi/pkg', catalogue,
    std.loadFile, text => imageSha256(encodeUtf8(text)));
  manifest = installed.manifest;
} else {
  manifest = JSON.parse(std.loadFile(packageRoot + '/application.json'));
}
if (!manifest) throw Error('Select an installed application with pkg run <name>');
let name = manifest.entry,
  inspect = false,
  source,
  destination,
  ansiCodePage;
let progress = false;
while (['--inspect', '--exe', '--document', '--save-copy', '--progress', '--ansi-code-page'].includes(args[0])) {
  const option = args.shift();
  if (option === '--progress') {
    progress = true;
    continue;
  }
  if (option === '--inspect') {
    inspect = true;
    continue;
  }
  const value = args.shift();
  if (!value || value.startsWith('--')) throw Error('missing value for ' + option);
  if (option === '--ansi-code-page') {
    if (!['1252', '932'].includes(value)) throw Error('unsupported ANSI code page: ' + value);
    ansiCodePage = Number(value);
  }
  if (option === '--exe') name = value;
  if (option === '--document') source = value;
  if (option === '--save-copy') destination = value;
}
const sample = installed && source && Object.hasOwn(manifest.files, source) ? source : null;
if (destination && !source) throw Error('--save-copy requires --document');
if (args[0] === '--') args.shift();
if (manifest.schema !== 'kagiroi.windows.application.v1' || !Object.hasOwn(manifest.images, name))
  throw Error('Unregistered executable');
const packageReady = progress ? os.now() : 0;
let readMs = 0, hashMs = 0;
const entries = Object.entries(manifest.files).map(([relative, size]) => {
  if (
    relative.split('/').some((part) => !part || part === '.' || part === '..') ||
    /[\\:\x00-\x1f]/.test(relative)
  )
    throw Error('Invalid package member');
  const path = 'C:/App/' + relative;
  const openBytes = () => {
    const stored = installed ? installed.objects + manifest.hashes[relative] : packageRoot + '/app/' + relative;
    const measure = progress && relative === name;
    const start = measure ? os.now() : 0;
    const data = readFile(stored, size);
    const read = measure ? os.now() : 0;
    if (imageSha256(data.buffer) !== manifest.hashes[relative])
      throw Error('Package digest mismatch: ' + relative);
    if (measure) {
      readMs = read - start;
      hashMs = os.now() - read;
    }
    return data;
  };
  if (installed && relative !== name && relative !== sample)
    return { path, size, openBytes };
  return { path, data: openBytes() };
});
const main = entries.find((e) => e.path === 'C:/App/' + name);
if (!main || manifest.images[name] !== manifest.hashes[name]) throw Error('Image binding mismatch');
if (inspect) {
  const image = new PEImage(main.data, name);
  std.out.puts(
    JSON.stringify({
      schema: 'kagiroi.windows.image_inspection.v1',
      image: name,
      sha256: manifest.images[name],
      machine: image.architecture,
      imports: image.imports.length,
      execution_observed: false
    }) + '\n'
  );
  std.exit(0);
}
globalThis.volumeSerial = parseInt(manifest.images[name].slice(0, 8), 16);
let guest;
function report(status, detail = {}) {
  std.err.puts(
    JSON.stringify({
      schema: 'kagiroi.windows.execution.v1',
      image_sha256: manifest.images[name],
      status,
      instructions: guest?.cpu.instructions ?? 0,
      api_calls: guest?.apiCalls ?? 0,
      ...(progress && guest?.nativeExecution ? { native_instructions: guest.nativeExecution.instructions,
        translated_instructions: guest.nativeExecution.translated } : {}),
      role: 'diagnostic_fallback',
      acceptance_eligible: false,
      release_proof: false,
      ...detail
    }) + '\n'
  );
  std.err.flush();
}
try {
  const document = sample ? selectedDocument('/' + sample, destination,
    () => entries.find(file => file.path === 'C:/App/' + sample).data)
    : source ? selectedDocument(source, destination) : null;
  const files = entries.map(takePackageFile);
  if (document) {
    files.push(document.entry);
    args.unshift(document.path);
  }
  const processStart = progress ? os.now() : 0;
  guest = new GuestProcess({
    entries: files,
    exePath: 'C:/App/' + name,
    args: args.map(quoteArg).join(' '),
    emit(kind, data) {
      if (kind === 'stdout') {
        const stream = data.stream === 'stderr' ? std.err : std.out;
        stream.puts(data.text);
        stream.flush();
      }
      if (kind === 'window' || kind === 'draw' || kind === 'dialog') {
        present(kind, data);
      }
    }
  });
  if (installed) registerDocumentAssociation(guest, installed.association, 'C:/App/' + manifest.entry);
  selectProcessCodePage(guest, ansiCodePage);
  enableNativeCpu(guest);
  document?.bind(guest.vfs);
  if (progress) {
    const loaded = os.now();
    const start = globalThis.runnerStartMs;
    const prepared = globalThis.runnerPreparedMs;
    report('loaded', { startup_ms: {
      ...(prepared <= modulesReady ? {
        setup: elapsed(prepared - start), quickjs: elapsed(modulesReady - prepared),
        total: elapsed(loaded - start)
      } : {}),
      manifest: elapsed(packageReady - modulesReady),
      exe_read: elapsed(readMs), exe_sha256: elapsed(hashMs),
      other_files: elapsed(processStart - packageReady - readMs - hashMs),
      process: elapsed(loaded - processStart)
    } });
  } else report('loaded');
  guest.traceCalls = progress;
  let nextReport = 25000000, lastSave = null;
  const dialogNotice = new ProgressNotice(progress);
  const windowNotice = new ProgressNotice(progress);
  const saveNotice = new ProgressNotice(progress);
  const configuredWindows = new Set();
  let pointerPresses = 0, nextInputPoll = 0;
  const input = {
    inputEvent(event) {
      if (event.kind === 'frame-command') {
        guest.postMessage(event.hwnd, 0x112, event.command, 0);
        return;
      }
      guest.inputEvent(event);
      if (event.kind === 'mouse' && event.event === 'down') pointerPresses++;
    }
  };
  while (guest.status === 'running') {
    guest.tick(8192, Infinity);
    const now = performance.now();
    if (progress && guest.cpu.instructions >= nextReport) {
      report('running', { last_api: guest.lastApi, eip: guest.cpu.eip });
      nextReport = guest.cpu.instructions + 25000000;
    }
    if (document) {
      const copy = document.poll(guest.vfs);
      if (copy) lastSave = { guest_path: copy, sha256: imageSha256(guest.vfs.get(document.path).data.buffer) };
      if (saveNotice.due(lastSave, now)) {
        report('document_saved', lastSave);
        saveNotice.sent(lastSave, now);
      }
    }
    if (
      guest.waiting?.reason === 'Window messages' &&
      windowNotice.due(pointerPresses, now) &&
      pointerPresses <= 4
    ) {
      const top = [...guest.apis.gui.windows.values()].find((w) => w.visible && !w.parent);
      if (
        top &&
        !configuredWindows.has(top.hwnd) &&
        top.style & 0x40000 &&
        (top.width !== 960 || top.height !== 612)
      ) {
        configuredWindows.add(top.hwnd);
        guest.postMessage(top.hwnd, 0x112, 0xf030, 0);
      } else if (top) {
        report('window_message_wait', {
          title: top.title,
          windows: guest.apis.gui.windows.size,
          pointer_presses: pointerPresses
        });
        windowNotice.sent(pointerPresses, now);
      }
    }
    // Faster native blocks can finish hundreds of times per display frame.
    // Wake a pending Win32 message immediately and poll busy programs at 250 Hz.
    if (guest.waiting || now >= nextInputPoll) {
      pump(input);
      nextInputPoll = now + 4;
    }
    const dialog = focusedDialogId();
    if (dialog === null) dialogNotice.clear();
    else if (dialogNotice.due(dialog, now)) {
      report('dialog_wait', { dialog_id: dialog, dialog_frame: dialogFrameReference() });
      dialogNotice.sent(dialog, now);
    }
    if (guest.waiting) os.sleep(8);
  }
  if (guest.status !== 'exited') throw Error('Unexpected process state ' + guest.status);
  report('exited', { exit_code: guest.exitCode });
  std.exit(guest.exitCode & 255);
} catch (error) {
  report('fault', {
    code: error.code || 'ENGINE_ERROR',
    message: error.message,
    detail: error.detail
  });
  std.exit(1);
}
