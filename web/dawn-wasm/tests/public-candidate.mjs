// Verification of a packaged public candidate on a static server (#101 PR 3).
//
//   node web/dawn-wasm/tests/public-candidate.mjs <url> <chromium|webkit|firefox> [record.json]
//
// `url` is the address `scripts/serve_dawn_web.py --directory <bundle>` prints
// for a bundle made by `scripts/package_dawn_web.py --without-linux-archive`.
// Nothing but that static server runs. Every boot below starts in a browser
// profile that has never seen the origin, and every request for the system
// emulator, the AArch64 instruction translator, the Linux root filesystem or
// another origin is refused and recorded: a boot that needs one of them
// cannot pass, and a file that is merely listed in the inventory is told
// apart from a file the boot depends on.
//
// Everything a browser receives from the origin is accounted for, in every
// boot including the ones of the memo: it is the entry page that names the
// generation, or a file of that generation whose bytes the inventory names.
// A response from anywhere else (another generation, a shared directory, a
// file the inventory does not list) fails the run. The bundle's own account
// of its source is read only from bytes that passed the same check.
//
// The result is one record per browser (`kagiroi.public_candidate_run.v1`):
// the bundle's identity, what was actually fetched with the hash of the
// bytes received, the Wasm modules actually compiled and where they were
// instantiated, the workers actually created, the boot record of the page,
// and the timings. It is a local development diagnostic, never acceptance
// evidence. It feeds the artifact and operation binding of #169.
import { chromium, firefox, webkit } from 'playwright';
import assert from 'node:assert/strict';
import { mkdtemp, rm, writeFile } from 'node:fs/promises';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { performance } from 'node:perf_hooks';
import { account, inventoried, memoBootAttempt, sha256 } from './public-candidate-checks.mjs';

const [url, engineName = 'chromium', out] = process.argv.slice(2);
const engine = { chromium, firefox, webkit }[engineName];
if (!url || !engine) throw new Error('usage: public-candidate.mjs <url> <chromium|webkit|firefox> [record.json]');

// The lite package retains the LinuxCompat build target. Its desktop
// boot must not fetch it, an instruction translator or a Linux archive.
const COMPAT = { emulator: 'linux.wasm', translator: 'cpu.wasm', translator_jit: 'kwemu-jit.mjs', linux_rootfs: 'rootfs.cpio' };

// The page's own instruments. They observe; the page's code runs unchanged.
function instrument() {
  const seen = (window.__candidate = { workers: [], compiled: [], instantiated: [], handed: [], compositions: 0, storage: null });
  const digests = new WeakMap();
  const hex = async bytes => Array.from(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)), b => b.toString(16).padStart(2, '0')).join('');
  const copy = source => (source instanceof ArrayBuffer ? source.slice(0) : new Uint8Array(source.buffer, source.byteOffset, source.byteLength).slice().buffer);
  const note = (module, bytes) => {
    const digest = hex(bytes);
    digests.set(module, digest);
    seen.compiled.push(digest);
    return module;
  };
  const W = WebAssembly, { compile, compileStreaming, instantiate, instantiateStreaming } = W;
  W.compile = async source => note(await compile.call(W, source), copy(source));
  W.compileStreaming = async source => {
    const response = await source, bytes = response.clone().arrayBuffer();
    return note(await compileStreaming.call(W, response), await bytes);
  };
  W.instantiate = async (source, imports) => {
    if (source instanceof W.Module) {
      seen.instantiated.push(digests.get(source) ?? Promise.resolve('unobserved'));
      return instantiate.call(W, source, imports);
    }
    const bytes = copy(source), result = await instantiate.call(W, source, imports);
    seen.instantiated.push(digests.get(note(result.module, bytes)));
    return result;
  };
  W.instantiateStreaming = async (source, imports) => {
    const response = await source, bytes = response.clone().arrayBuffer();
    const result = await instantiateStreaming.call(W, response, imports);
    seen.instantiated.push(digests.get(note(result.module, await bytes)));
    return result;
  };
  // Workers: which scripts were started, and which modules each was handed.
  const NativeWorker = window.Worker, ending = [];
  // What a worker received can be read only while the worker exists, and the
  // page ends an app's worker as soon as the app has exited. For the page
  // such a worker ends at once, as before: nothing more of it is delivered.
  // The worker itself is ended when the verification has read its responses.
  seen.release = () => { for (const end of ending.splice(0)) end(); };
  window.Worker = class extends NativeWorker {
    terminate() {
      if (!this.appWorker) return super.terminate();
      this.onmessage = this.onerror = null;
      ending.push(() => super.terminate());
    }
    constructor(script, options) {
      super(script, options);
      const path = new URL(script, location.href).pathname;
      this.appWorker = path.endsWith('/native-worker.mjs');
      seen.workers.push(path);
      const post = this.postMessage.bind(this);
      this.postMessage = (message, transfer) => {
        for (const value of Object.values(message ?? {})) {
          if (value instanceof W.Module) seen.handed.push({ worker: path, digest: digests.get(value) ?? Promise.resolve('unobserved') });
        }
        return transfer === undefined ? post(message) : post(message, transfer);
      };
    }
  };
  // A seat on the one channel between the display and the storage workers.
  // It relays every message as it is; a save can be recorded, held back, and
  // a recorded save delivered later, as if it had arrived late.
  const NativeChannel = window.MessageChannel;
  window.MessageChannel = function () {
    const display = new NativeChannel();
    if (seen.storage) return display;
    const storage = new NativeChannel();
    const seat = (seen.storage = { hold: false, held: [], waiting: new Map() });
    display.port2.onmessage = ({ data }) => {
      if (data?.op === 'save' && seat.hold) seat.held.push(data);
      else storage.port1.postMessage(data);
    };
    storage.port1.onmessage = ({ data }) => {
      const waiter = seat.waiting.get(data?.id);
      if (!waiter) return display.port2.postMessage(data);
      seat.waiting.delete(data.id);
      waiter(data);
    };
    seat.deliver = message => new Promise(resolve => { seat.waiting.set(message.id, resolve); storage.port1.postMessage(message); });
    return { port1: display.port1, port2: storage.port2 };
  };
  addEventListener('compositionend', () => { seen.compositions++; }, true);
}

async function session(bundle, run) {
  const profile = await mkdtemp(join(tmpdir(), 'kagiroi-candidate-'));
  const context = await engine.launchPersistentContext(profile, {
    channel: engine === chromium ? 'chromium' : undefined,
    viewport: { width: 1152, height: 900 },
  });
  const origin = new URL(url).origin;
  const net = { responses: [], refused: [], failed: [], pending: [], active: new Map(), entryBodies: new WeakMap() };
  await context.addInitScript(instrument);
  // Refuse what the direct boot must not need, and say that it was asked for.
  await context.route('**/*', async route => {
    const target = new URL(route.request().url());
    const compat = Object.entries(COMPAT).find(([, file]) => target.pathname.split('/').at(-1).startsWith(file));
    if (target.origin !== origin || compat) {
      net.refused.push({ url: target.origin === origin ? target.pathname : target.origin, why: compat ? compat[0] : 'another_origin' });
      return route.abort('blockedbyclient');
    }
    if (route.request().isNavigationRequest() || target.pathname === bundle.entry.path) {
      // Capture navigation bytes before the entry refresh retires the
      // document. This also covers WebKit's direct recovery navigation,
      // whose request can otherwise remain pending after the page loaded.
      // Deliver the actual response, including a broken or changed entry.
      const response = await route.fetch({ maxRedirects: 0 });
      const body = await response.body();
      net.entryBodies.set(route.request(), body);
      return route.fulfill({ response, body });
    }
    return route.continue();
  });
  context.on('request', request => {
    let finish;
    const completed = new Promise(resolve => { finish = resolve; });
    net.active.set(request, { completed, finish });
  });
  const finish = request => {
    net.active.get(request)?.finish();
    net.active.delete(request);
  };
  context.on('requestfinished', finish);
  // A request that got no response at all, and was not one refused above.
  context.on('requestfailed', request => {
    finish(request);
    const target = new URL(request.url());
    net.failed.push({ url: target.origin === origin ? target.pathname : target.origin, error: request.failure()?.errorText ?? '' });
  });
  context.on('response', response => {
    const target = new URL(response.url());
    net.pending.push((async () => {
      // Nothing of another origin is let through; one that answered anyway is kept and fails the run.
      if (target.origin !== origin) return net.responses.push({ path: target.href, status: response.status(), unread: 'another origin' });
      const entry = { path: target.pathname, status: response.status() };
      try {
        const body = net.entryBodies.get(response.request()) ?? await response.body();
        entry.bytes = body.length;
        entry.sha256 = sha256(body);
      } catch (error) { entry.unread = String(error.message).split('\n')[0] || 'unread'; }
      try {
        const sizes = await response.request().sizes();
        entry.transfer = sizes.responseBodySize + sizes.responseHeadersSize;
      } catch { /* this engine reports no sizes */ }
      net.responses.push(entry);
    })());
  });
  try {
    const record = await run(context, net, context.pages()[0] ?? await context.newPage());
    // Closing can expose a late response or an unfinished request. It must
    // not disappear between the last recorded bytes and a passing result.
    const accounted = net.responses.length;
    await context.close();
    await Promise.all(net.pending);
    received(net, bundle);
    assert.deepEqual(net.refused, []);
    assert.equal(net.active.size, 0, 'requests still in flight when the profile closed');
    assert.equal(net.responses.length, accounted, 'response arrived after the record was measured');
    return record;
  } finally {
    await context.close();
    await rm(profile, { recursive: true, force: true });
  }
}

// Waits until every response seen so far was read, then lets the app workers
// that the page has ended go.
const settled = async (net, page) => {
  let timer;
  try {
    const deadline = new Promise((_, reject) => { timer = setTimeout(() => reject(Error('browser requests never finished')), 30000); });
    while (net.active.size || net.pending.length) {
      const work = [...net.active.values()].map(request => request.completed).concat(net.pending.splice(0));
      await Promise.race([Promise.all(work), deadline]);
    }
  } finally { clearTimeout(timer); }
  await page.evaluate(() => window.__candidate?.release());
};
// Everything the session received, accounted for: the files of this bundle,
// byte for byte, and nothing else. Requests that failed without having been
// refused here are not passed over either.
function received(net, bundle) {
  const result = account(net.responses, bundle);
  assert.deepEqual(result.unexpected, [], 'responses that are not files of this generation');
  const refused = new Set(net.refused.map(entry => entry.url));
  assert.deepEqual(net.failed.filter(entry => !refused.has(entry.url)), [], 'requests that failed');
  return result;
}
const pageRecord = page => page.evaluate(async () => {
  const seen = window.__candidate;
  return {
    workers: seen.workers,
    compiled: await Promise.all(seen.compiled),
    instantiated: await Promise.all(seen.instantiated),
    handed: await Promise.all(seen.handed.map(async item => ({ worker: item.worker, digest: await item.digest }))),
    boot: JSON.parse(document.querySelector('#boot-record').textContent || 'null'),
  };
});

async function ready(page, address) {
  await page.goto(address);
  await page.locator('#desktop-line:enabled').waitFor();
}
// A standard app from Dawn's normal UI: selected, run, answered, ended.
async function runApp(page, name, expected) {
  if (!(await page.locator('#native-controls').isVisible())) {
    await page.keyboard.press('F2');
    await page.getByRole('link', { name: 'Kagiroi アプリ' }).click();
  }
  await page.locator('#native-program').selectOption(name);
  await page.locator('#native-run').click();
  await page.waitForFunction(() => document.querySelector('#native-status').textContent === '終了コード 0');
  const output = await page.locator('#native-output').textContent();
  assert.match(output, expected);
  return output;
}

// One boot in a profile of its own, with one standard app run to its end.
async function boot(mode, bundle) {
  return session(bundle, async (context, net, page) => {
    const started = performance.now();
    await ready(page, mode === 'recovery' ? bundle.address + '?boot=recovery#dawn' : url);
    const operable_ms = Math.round(performance.now() - started);
    await settled(net, page);
    const first_transfer = net.responses.reduce((sum, entry) => sum + (entry.transfer ?? entry.bytes ?? 0), 0);
    const hello = await runApp(page, 'hello_world', /^Hello from Kagiroi User Space!\n$/);
    const first_operation_ms = Math.round(performance.now() - started);
    const ipc = await runApp(page, 'proc_ipc_demo', /IPC 応答 · pong\n/);
    await settled(net, page);
    const seen = await pageRecord(page);
    // Everything fetched is a file of this bundle, byte for byte.
    const { fetched, entry } = received(net, bundle);
    if (mode === 'normal') assert(entry.length > 0, 'normal boot did not traverse the public entry');
    // Every module compiled is a module of this bundle, and every worker a script of it.
    // A module is named by the file it was fetched as (or whose packed form
    // was): the inventory can hold the same bytes under more than one name.
    const wasFetched = file => fetched.some(entry => entry.file === file || entry.file === file + '.pack');
    const named = digest => {
      const files = Object.keys(bundle.assets).filter(file => file.endsWith('.wasm') && bundle.assets[file] === digest).sort();
      assert(files.length, 'module ' + digest + ' is not in the inventory');
      return files.find(wasFetched) ?? files[0];
    };
    const workers = seen.workers.map(path => { assert(path.startsWith(bundle.path)); const file = path.slice(bundle.path.length); assert(file in bundle.assets, file); return file; });
    const record = {
      mode,
      operable_ms,
      first_operation_ms,
      first_transfer_bytes: first_transfer,
      transfer_measure: net.responses.some(entry => entry.transfer !== undefined) ? 'response headers and encoded body, until Dawn accepts input' : 'response body bytes, until Dawn accepts input',
      fetched: fetched.map(entry => ({ file: entry.file, bytes: entry.bytes, sha256: entry.sha256 })).sort((a, b) => a.file.localeCompare(b.file)),
      public_entry_responses: entry,
      responses_outside_inventory: 0,
      wasm_compiled: [...new Set(seen.compiled.map(named))].sort(),
      wasm_digests: [...new Set(seen.compiled)].map(digest => ({ file: named(digest), sha256: digest })),
      wasm_instantiated_in_page: seen.instantiated.map(named),
      wasm_handed_to_worker: seen.handed.map(item => ({ worker: item.worker.slice(bundle.path.length), module: named(item.digest) })),
      workers_created: workers,
      refused_requests: net.refused,
      compat: Object.fromEntries(Object.entries(COMPAT).map(([role, file]) => [role, {
        file,
        listed_in_inventory: file in bundle.assets,
        fetched: fetched.some(entry => entry.file === file),
        requested: net.refused.some(entry => entry.why === role),
      }])),
      apps: [{ name: 'hello_world', output: hello, exit: 0 }, { name: 'proc_ipc_demo', output: ipc, exit: 0 }],
      boot_record: seen.boot,
    };
    // The boot did not ask for any of them, and nothing left the origin.
    assert.deepEqual(record.refused_requests, []);
    assert(Object.values(record.compat).every(item => !item.fetched && !item.requested));
    // The page's own account: this bundle, this mode, operable, and the app run from Dawn.
    const steps = seen.boot.steps;
    assert.deepEqual([seen.boot.page.generation, seen.boot.page.mode, seen.boot.operable, seen.boot.failed_stage], [bundle.generation, mode, true, null]);
    assert.equal(steps.filter(step => step.step === 'started').length, 6);
    assert.deepEqual(steps.filter(step => step.step.startsWith('first_app')).map(step => step.app ?? step.outcome), ['hello_world', 0]);
    // The lite bundle's workers: the two services, the network service (it
    // shares its script with the Linux terminal and loads none of its
    // userland), and one worker per app run.
    assert.deepEqual([...new Set(workers)].sort(), ['display.mjs', 'linux/worker.mjs', 'native-worker.mjs', 'storage.mjs']);
    assert.equal(workers.filter(file => file === 'linux/worker.mjs').length, 1);
    assert(record.wasm_instantiated_in_page.includes('kernel.wasm'));
    assert(record.wasm_instantiated_in_page.includes(mode === 'recovery' ? 'system/orchestratoros_recovery.wasm' : 'orchestrator.wasm'));
    assert(!record.wasm_compiled.includes(mode === 'recovery' ? 'orchestrator.wasm' : 'system/orchestratoros_recovery.wasm'));
    return record;
  });
}

// Japanese text entered through a composition, as an input method does it.
async function compose(page, reading, committed) {
  const note = page.locator('#note');
  await note.focus();
  await note.evaluate(node => node.setSelectionRange(node.value.length, node.value.length));
  if (engine === chromium) {
    const cdp = await page.context().newCDPSession(page);
    for (let length = 1; length <= reading.length; length++) {
      await cdp.send('Input.imeSetComposition', { text: reading.slice(0, length), selectionStart: length, selectionEnd: length });
    }
    await cdp.send('Input.imeSetComposition', { text: committed, selectionStart: committed.length, selectionEnd: committed.length });
    await cdp.send('Input.insertText', { text: committed });
    await cdp.detach();
    return 'input_method_protocol';
  }
  // No input-method driver here: the events and edits a composition makes.
  await note.evaluate((node, [reading, committed]) => {
    const start = node.selectionStart;
    const fire = (type, data) => node.dispatchEvent(new CompositionEvent(type, { data, bubbles: true }));
    const edit = (text, previous, type, composing) => {
      node.setRangeText(text, start, start + previous, 'end');
      node.dispatchEvent(new InputEvent('input', { inputType: type, data: text, isComposing: composing, bubbles: true }));
    };
    fire('compositionstart', '');
    let shown = 0;
    for (let length = 1; length <= reading.length; length++) {
      fire('compositionupdate', reading.slice(0, length));
      edit(reading.slice(0, length), shown, 'insertCompositionText', true);
      shown = length;
    }
    fire('compositionupdate', committed);
    edit(committed, shown, 'insertCompositionText', true);
    fire('compositionend', committed);
    node.dispatchEvent(new InputEvent('input', { inputType: 'insertFromComposition', data: committed, bubbles: true }));
  }, [reading, committed]);
  return 'composition_events';
}

async function openNotes(page, address) {
  await ready(page, address);
  await page.keyboard.press('F2');
  await page.locator('#notes-tab').click();
  await page.locator('#note:enabled').waitFor();
  // Showing the memo can trigger a deferred font request. Include it
  // in the inventory before the next boot closes the worker's page.
  await page.locator('#tool-window:not(.arriving)').waitFor();
  await page.locator('#desktop-viewport:not([data-ui-outline="loading"])').waitFor({ state: 'attached' });
}
const status = (page, fragment) => page.waitForFunction(value => document.querySelector('#status')?.textContent.includes(value), fragment);

// A memo in Japanese: composed, saved, read back by the next boot. Input whose
// save never arrived comes back as an unsaved draft, and that save, arriving
// after a newer one, does not replace what is there.
async function memo(bundle) {
  return session(bundle, async (context, net, first) => {
    const stamp = new Date().toISOString();
    const parts = [['こうかいこうほ', '公開候補'], ['のけんしょうめも', 'の検証メモ'], ['ほぞんをたしかめる', '保存を確かめる']];
    const text = parts.map(([, committed]) => committed).join('') + ' ' + stamp;
    const ids = new Set(), attempts = [];
    const open = async page => {
      await openNotes(page, url);
      const boot = JSON.parse(await page.locator('#boot-record').textContent());
      const id = memoBootAttempt(boot, bundle.generation, ids);
      attempts.push({ id, writable: await page.locator('#note').getAttribute('readonly') === null });
      return id;
    };
    const boots = [await open(first)];
    await first.locator('#note').fill('');
    let entered;
    for (const [reading, committed] of parts) entered = await compose(first, reading, committed);
    await first.locator('#note').pressSequentially(' ' + stamp);
    assert.equal(await first.locator('#note').inputValue(), text);
    const compositions = await first.evaluate(() => window.__candidate.compositions);
    assert.equal(compositions, parts.length);
    await first.locator('#save').click();
    await status(first, '版を保存');
    const saved = (await first.locator('#status').textContent()).match(/第 (\d+) 版/)?.[1];
    assert(saved, 'StorageOS confirmed the save');
    // A tab is closed only after what it received was read.
    const close = async page => { await settled(net, page); await page.close(); };
    // The closed tab's writer lease is released when its worker has gone.
    const next = async () => {
      let page = await context.newPage(), id = await open(page);
      for (let waited = 0; waited < 20 && await page.locator('#note').getAttribute('readonly') !== null; waited++) {
        await page.waitForTimeout(250);
        await close(page);
        page = await context.newPage();
        id = await open(page);
      }
      boots.push(id);
      return page;
    };
    await close(first);

    // A new boot of the same origin reads the same string, as the saved version.
    const second = await next();
    assert.equal(await second.locator('#note').inputValue(), text);
    assert.equal(await second.locator('#status').textContent(), '第 ' + saved + ' 版を開きました。');
    // A further save, by this boot, is written but never reaches storage here.
    // The recovery draft of the same input does: it is kept before the save is asked for.
    const late = text + '\n（前の起動の、届かなかった保存）';
    await second.evaluate(() => { window.__candidate.storage.hold = true; });
    await second.locator('#note').fill(late);
    await second.locator('#draft-status[data-phase="protected"]').waitFor({ state: 'attached' });
    await second.locator('#save').click();
    await second.waitForFunction(() => window.__candidate.storage.held.length === 1);
    const held = await second.evaluate(() => window.__candidate.storage.held[0]);
    await close(second);

    // The next boot offers that input as an unsaved draft, on the same saved version.
    const third = await next();
    assert.equal(await third.locator('#note').inputValue(), late);
    assert.match(await third.locator('#status').textContent(), /^未保存の下書きを復元しました。/);
    const newer = text + '\n（新しい起動で書き足した）';
    await third.locator('#note').fill(newer);
    await third.locator('#save').click();
    await status(third, '版を保存');
    const resaved = (await third.locator('#status').textContent()).match(/第 (\d+) 版/)?.[1];
    assert.equal(Number(resaved), Number(saved) + 1);
    // The earlier boot's save arrives now. It names the version it was made for.
    const reply = await third.evaluate(message => window.__candidate.storage.deliver(message), { ...held, id: 'late-save-of-an-earlier-boot' });
    assert.equal(held.revision, Number(saved));
    assert.match(reply.error ?? '', /保存世代が変わりました/);
    await close(third);

    // What the last boot reads is the newer content.
    const last = await context.newPage();
    boots.push(await open(last));
    assert.equal(await last.locator('#note').inputValue(), newer);
    assert.equal(new Set(boots).size, 4);
    // The boots of the memo received only files of this bundle, and asked for nothing refused.
    await settled(net, last);
    const { fetched, entry } = received(net, bundle);
    assert(entry.length >= attempts.length, 'a memo boot did not traverse the public entry');
    assert.deepEqual(net.refused, []);
    return {
      entered_by: entered,
      compositions,
      text,
      text_sha256: sha256(text),
      saved_version: Number(saved),
      read_back_by_next_boot: true,
      unsaved_draft_restored: true,
      late_save: { made_for_version: held.revision, arrived_at_version: Number(resaved), reply: reply.error, replaced_content: false },
      final_text_sha256: sha256(newer),
      kernel_boots: boots,
      boot_attempts: attempts,
      public_entry_responses: entry,
      responses: fetched.length,
      files_fetched: [...new Set(fetched.map(entry => entry.file))].sort(),
      responses_outside_inventory: 0,
      refused_requests: net.refused,
    };
  });
}

// The bundle as the server serves it. The entry page names the generation,
// the generation is the hash of the inventory, and every other file is read
// only after its bytes were checked against the inventory: the source
// identity in the record is the one of the bytes that were verified.
async function describe() {
  const bytesOf = async address => {
    const response = await fetch(address, { redirect: 'error' });
    assert.equal(response.status, 200, address);
    return Buffer.from(await response.arrayBuffer());
  };
  const entry = await bytesOf(url);
  const generation = entry.toString().match(/[0-9a-f]{64}/)?.[0];
  assert(generation, 'the entry page names a generation');
  const address = new URL('./' + generation + '/', url).href;
  const inventory = await bytesOf(address + 'assets.json');
  assert.equal(sha256(inventory), generation, 'the generation is the hash of assets.json');
  const bundle = {
    address, generation, assets: JSON.parse(inventory), path: new URL(address).pathname,
    entry: { path: new URL(url).pathname, sha256: sha256(entry) },
  };
  const read = async file => JSON.parse(inventoried(bundle, file, await bytesOf(address + file)));
  const system = await read('system.json'), modules = await read('modules.json');
  bundle.identity = {
    generation, entry_sha256: bundle.entry.sha256, source_revision: system.source_revision, source_generation: system.source_generation,
    full_boot_verified: system.full_boot_verified, linux_userland: modules.linux_userland !== false,
    inventory_files: Object.keys(bundle.assets).length,
    inventory_bytes_hashed: 'sha256 of every file, in assets.json; the generation is the sha256 of assets.json',
    read_after_verification: { 'system.json': bundle.assets['system.json'], 'modules.json': bundle.assets['modules.json'] },
  };
  return bundle;
}

const bundle = await describe();
assert.equal(bundle.identity.linux_userland, false, 'this verification is for the bundle without the Linux userland');
assert.equal(bundle.identity.full_boot_verified, false);
for (const file of ['cpu.wasm', 'kwemu-jit.mjs', 'cpu.json', 'LICENSE.kwemu', 'LICENSE.kwemu-js',
                    'rootfs.cpio', 'rootfs.seed.gz', 'rootfs.index.gz']) {
  assert(!Object.hasOwn(bundle.assets, file), 'unexpected Linux terminal payload: ' + file);
}
// The browser's version. An engine that cannot start on this host is
// recorded as not run, with what to do and what to expect: it is never
// counted as passed.
let version;
try {
  const launched = await engine.launch({ channel: engine === chromium ? 'chromium' : undefined, timeout: 60000 });
  version = launched.version();
  await launched.close();
} catch (error) {
  const text = JSON.stringify({
    schema: 'kagiroi.public_candidate_run.v1',
    role: 'diagnostic_fallback', acceptance_eligible: false, release_proof: false,
    browser: { engine: engineName, version: null },
    served_from: new URL(url).origin,
    bundle: bundle.identity,
    result: 'not_run',
    reason: 'the browser did not start on this host: ' + String(error.message).split('\n').filter(line => /Timeout|failed|not permitted/.test(line)).slice(0, 2).join(' / '),
    how_to_run: 'node web/dawn-wasm/tests/public-candidate.mjs ' + url + ' ' + engineName + ' <record.json>, on a host where the Playwright build of this browser starts',
    expected: 'the same checks as the other engines: result "passed", no refused request, every fetched byte in the inventory, normal and recovery boot operable, the memo read back by the next boot and the late save refused',
  }, null, 2) + '\n';
  if (out) await writeFile(out, text);
  process.stdout.write(text);
  process.exit(3);
}
const record = {
  schema: 'kagiroi.public_candidate_run.v1',
  role: 'diagnostic_fallback', acceptance_eligible: false, release_proof: false,
  browser: { engine: engineName, version },
  served_from: new URL(url).origin,
  bundle: bundle.identity,
  conditions: {
    profile: 'new for normal, recovery and memo sessions; memo boots share their profile',
    refused: { ...COMPAT, remote: 'every other origin' },
    received: 'every response is the entry page or a file of this generation with the bytes the inventory names; anything else fails the run',
    static_server_only: true,
  },
  normal: await boot('normal', bundle),
  recovery: await boot('recovery', bundle),
  memo: await memo(bundle),
  result: 'passed',
};
const text = JSON.stringify(record, null, 2) + '\n';
if (out) await writeFile(out, text);
process.stdout.write(text);
