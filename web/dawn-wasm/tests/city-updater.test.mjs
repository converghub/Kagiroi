import test from 'node:test';
import assert from 'node:assert/strict';
import { gzipSync } from 'node:zlib';
import { createHash } from 'node:crypto';
import { build, openVersion } from '../site/city/updater-builder.mjs';
import { original, transfer, validPlan } from '../site/city/updater-transfer.mjs';

const describe = bytes => ({
  size: bytes.length, integrity: 'sha256-' + createHash('sha256').update(bytes).digest('base64')
});

function fixture() {
  const modules = new Map();
  const manifest = { programs: {} };
  const add = (name, entry) => {
    const bytes = Buffer.from([0, 97, 115, 109, 1, 0, 0, 0, 1, 4, 1, 96, 0, 0, 3, 2, 1, 0,
      7, entry.length + 4, 1, entry.length, ...Buffer.from(entry), 0, 0, 10, 4, 1, 2, 0, 11,
      0, 2, 0, modules.size]);
    const gzip = gzipSync(bytes);
    modules.set('./' + name + '.wasm', bytes);
    modules.set('./' + name + '.wasm.pack', gzip);
    return { ...describe(bytes), gzip: describe(gzip) };
  };
  for (const [name, entry] of Object.entries({ kernel: 'kernel_entry', storage: 'open_session',
    network: 'udp_bind', orchestrator: 'boot' })) manifest[name] = add(name, entry);
  for (let n = 0; n < 8; n++) manifest.programs['app' + n] = add('system/app' + n, '_start');
  const calls = [];
  const send = async (url, options) => {
    if (url.startsWith('file:')) url = './' + url.split('/site/').at(-1);
    calls.push({ url, ...options });
    assert.equal(options.redirect, 'error');
    if (options.method === 'HEAD') return new Response(null, { status: 200 });
    assert.ok(options.integrity);
    const bytes = modules.get(url);
    if (!bytes) throw Error('Unknown module');
    // As a browser does: bytes that do not match the requested integrity never arrive.
    if (options.integrity !== describe(bytes).integrity) throw TypeError('fetch failed');
    return new Response(bytes, { headers: { 'Content-Type': 'application/wasm' } });
  };
  return { calls, send, manifest, modules };
}

test('Wasm decisions at LEB boundaries, no imports or memory, stored code is never executed', async () => {
  for (const rawBelow of [0, 63, 64, 127, 128, 65535, 262144]) {
    const plan = { v: 1, rawBelow, retry: true, reuse: true };
    const { spec, api } = await build(plan, 4);
    assert.equal(api.route(rawBelow, -1), 6);
    assert.equal(api.route(rawBelow + 1, -1), 7);
    assert.equal(api.route(rawBelow + 1, 0), 6);
    assert.equal(api.route(rawBelow, 1), 7);
    const module = await WebAssembly.compile(Buffer.from(spec.code, 'hex'));
    assert.deepEqual(WebAssembly.Module.imports(module), []);
    assert.ok(WebAssembly.Module.exports(module).every(item => item.kind === 'function'));
    await assert.rejects(openVersion({ ...spec, generation: 1, code: '00' }), /一致/);
    await assert.rejects(openVersion({ ...spec, generation: 1, hash: '00' }), /一致/);
  }
  for (const value of [null, {}, { ...original, exec: 'run' }, { ...original, reuse: true },
    { ...original, rawBelow: 262145 }, { ...original, rawBelow: 1.5 }]) assert.ok(!validPlan(value));
  await assert.rejects(build(original, 8));
});

test('alternative only on confirmed outage, never on denial, malformed data or digest failure', async () => {
  const { manifest, modules, calls, send } = fixture();
  const program = await build({ ...original, retry: true, reuse: true });
  const url = './kernel.wasm';
  for (const status of [403, 500, 302]) {
    let n = 0;
    const load = transfer(program, { send: async () => { n++; return new Response(null, { status }); }, report() {} });
    await assert.rejects(load(url, manifest.kernel));
    assert.equal(n, 1);
  }
  const load = transfer(program, { send, report() {} });
  await assert.rejects(load(url, { ...manifest.kernel, size: 4 }));
  await assert.rejects(load(url, { ...manifest.kernel, integrity: manifest.storage.integrity }));
  const packed = modules.get(url + '.pack');
  modules.set(url + '.pack', modules.get('./storage.wasm.pack'));
  await assert.rejects(load(url, manifest.kernel));
  assert.ok(calls.every(item => item.url === url + '.pack'));
  modules.set(url + '.pack', packed);
  let missed = 0;
  const fallback = transfer(program, { report() {}, send: (path, options) => {
    if (path === url + '.pack') { missed++; return new Response(null, { status: 410 }); }
    return send(path, options);
  } });
  await fallback(url, manifest.kernel);
  await fallback(url, manifest.kernel);
  assert.equal(missed, 1);
  modules.set(url, modules.get('./storage.wasm'));
  await assert.rejects(fallback(url, manifest.kernel)); // route reuse never waives SRI
});

let session = 0;
function environment(t) {
  const data = fixture();
  const rows = new Map();
  function use(object, key, value) {
    const prior = Object.getOwnPropertyDescriptor(object, key);
    Object.defineProperty(object, key, { configurable: true, value });
    t.after(() => { if (prior) Object.defineProperty(object, key, prior); else delete object[key]; });
  }
  const localStorage = {
    getItem: key => rows.get(key) ?? null, setItem: (key, value) => rows.set(key, value)
  };
  use(globalThis, 'fetch', data.send);
  use(globalThis, 'window', {});
  use(globalThis, 'location', { search: '' });
  const locks = new Set();
  use(globalThis, 'navigator', { locks: { request: async (name, ...args) => {
    const callback = args.at(-1);
    if (locks.has(name)) return callback(null);
    locks.add(name);
    try { return await callback({ name }); }
    finally { locks.delete(name); }
  } } });
  use(globalThis, 'localStorage', localStorage);
  use(performance, 'timeOrigin', performance.timeOrigin);
  async function reload() {
    Object.defineProperty(performance, 'timeOrigin', { value: performance.timeOrigin + 1000000 });
    const api = await import('../site/city/updater.mjs?doc=' + (++session));
    await api.loadUpdate('./kernel.wasm', data.manifest.kernel);
    return api;
  }
  return { ...data, rows, reload };
}

test('a live switch pins old transfers and exercises the installed Wasm before revealing holdouts', async t => {
  const { manifest, calls, reload, send } = environment(t);
  const api = await reload();
  await assert.rejects(api.activateUpdate(manifest), /承認/);
  const { proposal } = await api.trainUpdate(manifest);
  await assert.rejects(api.activateUpdate(manifest), /承認/);
  const approved = await api.approveUpdate();
  assert.ok(approved.canActivate && !approved.canCompare);
  assert.equal(approved.runningGeneration, 0);
  await assert.rejects(api.activateUpdate({ kernel: manifest.storage }), /承認/);
  const entered = Promise.withResolvers(), finish = Promise.withResolvers();
  const old = './network.wasm', newer = './storage.wasm';
  const marker = calls.length;
  const paths = [];
  globalThis.fetch = async (path, options) => {
    paths.push(path);
    if (path === old + '.pack') { entered.resolve(); await finish.promise; }
    if (path.startsWith(newer) && paths.filter(url => url.startsWith(newer)).length === 1)
      return new Response(null, { status: 503 });
    return send(path, options);
  };
  const incoming = api.loadUpdate(old, manifest.network);
  await entered.promise;
  const switched = await api.activateUpdate(manifest);
  assert.ok(switched.canCompare && !switched.canActivate && !switched.needsRestart);
  assert.equal(switched.runningGeneration, 1);
  assert.equal(switched.hint, null);
  assert.equal(switched.activation.inFlight, 1);
  assert.equal(switched.activation.method, 'live');
  assert.equal(switched.activation.kernel, manifest.kernel.integrity);
  assert.equal(switched.activation.hash, proposal.hash);
  assert.equal(switched.activation.parent, proposal.parent);
  assert.equal(switched.activation.acceptance_eligible, false);
  assert.equal(switched.activation.release_proof, false);
  assert.equal(calls.length, marker + 1);
  assert.equal(calls.at(-1).url, proposal.plan.rawBelow < manifest.kernel.size ?
    './kernel.wasm.pack' : './kernel.wasm');
  await assert.rejects(api.activateUpdate(manifest), /承認/);
  const storage = await api.loadUpdate(newer, manifest.storage);
  assert.ok(WebAssembly.Module.exports(storage).some(e => e.name === 'open_session'));
  // The original policy cannot perform this recovery. Each representation
  // was requested once, and the original transfer was never resubmitted.
  assert.deepEqual(paths.filter(p => p.startsWith(newer)).sort(), [newer, newer+'.pack']);
  finish.resolve();
  const network = await incoming;
  assert.ok(WebAssembly.Module.exports(network).some(e => e.name === 'udp_bind'));
  assert.deepEqual(paths.filter(p => p.startsWith(old)), [old+'.pack']);
  assert.ok(!calls.some(c => c.url.includes('system/')));
  globalThis.fetch = send;
  const result = await api.compareUpdate(manifest);
  assert.equal(result.generation, 1);
  assert.equal(result.comparison.rolledBack, false);
  assert.deepEqual(result.comparison.activation, switched.activation);
  assert.equal(result.comparison.after.solved, 4);
  assert.equal(result.comparison.delivery.after.solved, 4);
  assert.deepEqual(result.comparison.rounds.map(r => r.order), [['before','after'],['after','before']]);
  assert.ok(result.comparison.cases.every(row => !proposal.cases.some(c => c.digest === row.digest)));
  assert.equal(api.updateState(manifest).remaining, 4);
  const next = await reload();
  assert.equal(next.updateState().generation, 1);
  assert.equal(next.updateState().activation, null);
  assert.deepEqual(next.updateState().hint, proposal.plan);
  await next.rollbackUpdate();
  assert.equal(api.updateState().runningGeneration, 0);
  assert.equal(api.updateState().activation, null);
});

test('without a measured saving the owner decides, and nothing claims to be faster', async t => {
  const { manifest, rows, reload } = environment(t);
  t.mock.method(performance, 'now', () => 1); // a clock on which no time ever passes
  const api = await reload();
  await assert.rejects(api.chooseUpdate(), /候補/);
  async function next() {
    const { proposal } = await api.trainUpdate(manifest);
    await api.approveUpdate();
    await api.activateUpdate(manifest);
    return { ...await api.compareUpdate(manifest), proposal };
  }
  // The first successor solves outages which its parent cannot. That needs no clock.
  const first = await next();
  assert.ok(first.proposal.improved && !first.proposal.faster && !first.undecided);
  assert.deepEqual(first.hint, first.proposal.plan);

  const second = await next();
  assert.equal(second.proposal.improved, false);
  assert.ok(second.undecided && !second.canCompare && !second.comparison.faster);
  assert.equal(second.comparison.after.solved, 4);
  assert.equal(second.hint, null);
  await assert.rejects(api.compareUpdate(manifest), /評価/);
  await assert.rejects(api.trainUpdate(manifest), /評価/);
  const [id, held] = [...rows].find(([, text]) => text.includes('"evaluating"'));
  const kept = await api.keepUpdate();
  assert.equal(kept.generation, 2);
  assert.deepEqual(kept.hint, second.proposal.plan);
  assert.equal(kept.comparison.faster, false);
  await assert.rejects(api.keepUpdate(), /更新器/);
  rows.set(id, held);
  assert.equal((await api.rollbackUpdate()).generation, 1);
});

test('a different tab cannot borrow a live switch or commit a revoked in-flight handover', async t => {
  const { manifest, reload, send } = environment(t);
  const first = await reload(), second = await reload();
  await first.trainUpdate(manifest);
  await first.approveUpdate();
  const entered = Promise.withResolvers(), finish = Promise.withResolvers();
  globalThis.fetch = async (path, options) => {
    entered.resolve();
    await finish.promise;
    return send(path, options);
  };
  const preparing = first.activateUpdate(manifest);
  await entered.promise;
  await assert.rejects(second.activateUpdate(manifest), /実行中/);
  assert.equal(second.updateState().runningGeneration, 0);
  await second.rollbackUpdate();
  finish.resolve();
  await assert.rejects(preparing, /承認/);
  assert.equal(first.updateState().generation, 0);
  assert.equal(first.updateState().canCompare, false);
  globalThis.fetch = send;
  await first.trainUpdate(manifest);
  await first.approveUpdate();
  await first.activateUpdate(manifest);
  assert.equal(first.updateState().runningGeneration, 2);
  assert.equal(second.updateState().runningGeneration, 0);
  await assert.rejects(second.compareUpdate(manifest), /切り替え/);
  first.noteUpdateIntervention('before', true);
  const result = await first.compareUpdate(manifest);
  assert.equal(result.generation, 0);
  assert.ok(result.comparison.rolledBack);
  assert.equal(result.comparison.before.patches, 1);
  assert.equal(first.updateState(manifest).remaining, 4);
});

test('lost source, altered approval or damaged program stop a switch before the first transfer', async t => {
  const { manifest, rows, reload, calls } = environment(t);
  const api = await reload();
  await api.trainUpdate(manifest);
  await api.approveUpdate();
  const [id, approved] = [...rows][0];
  for (const change of [
    { source:'peer', from:{ name:'missing', id:'a'.repeat(64), seq:1, digest:'b'.repeat(64) } },
    { authorization_mode:'none' }, { code:'00' }
  ]) {
    const state = JSON.parse(approved);
    Object.assign(state.active, change);
    if (change.source) state.training.candidates.find(c => c.hash === state.active.hash).source = change.source;
    rows.set(id, JSON.stringify(state));
    const count = calls.length;
    await assert.rejects(api.activateUpdate(manifest));
    assert.equal(calls.length, count);
    assert.equal(api.updateState().generation, 0);
    assert.equal(api.updateState().canCompare, false);
    assert.equal(api.updateState(manifest).remaining, 8);
  }
  rows.set(id, approved); // the same record switches when it is intact
  assert.ok((await api.activateUpdate(manifest)).canCompare);
});

test('an integrity error rolls back without masking the error or replaying the damaged transfer', async t => {
  const { manifest, modules, calls, rows, reload } = environment(t);
  const api = await reload();
  await api.trainUpdate(manifest);
  await api.approveUpdate();
  const [id, approved] = [...rows][0];
  for (const phase of ['switch', 'running']) {
    rows.set(id, approved);
    if (phase === 'running') await api.activateUpdate(manifest);
    const name = phase === 'switch' ? 'kernel' : 'storage';
    const prior = new Map(modules);
    for (const suffix of ['', '.pack'])
      modules.set('./'+name+'.wasm'+suffix, modules.get('./network.wasm'+suffix));
    const start = calls.length;
    await assert.rejects(phase === 'switch' ? api.activateUpdate(manifest) :
      api.loadUpdate('./storage.wasm', manifest.storage));
    assert.equal(calls.slice(start).filter(item => item.method !== 'HEAD').length, 1);
    assert.equal(api.updateState().runningGeneration, 0);
    assert.equal(api.updateState().generation, 0);
    assert.equal(api.updateState().canCompare, false);
    for (const [path, bytes] of prior) modules.set(path, bytes);
    assert.ok(await api.loadUpdate('./storage.wasm', manifest.storage));
  }
});

test('an unsaved, abandoned, failing or unsigned policy goes back without recycling its jobs', async t => {
  const { manifest, reload, rows, send } = environment(t);
  const first = await reload();
  const available = first.updateState(manifest).remaining;
  await first.trainUpdate(manifest);
  await first.approveUpdate();
  const [id, approved] = [...rows][0];
  const refused = after => {
    assert.equal(after.generation, 0);
    assert.equal(after.canCompare, false);
    assert.equal(after.hint, null);
  };

  // The comparison cannot be written down.
  const current = await reload();
  const write = localStorage.setItem;
  localStorage.setItem = (key, text) => {
    if (JSON.parse(text).comparison) throw Error('quota');
    write(key, text);
  };
  await assert.rejects(current.compareUpdate(manifest), /quota/);
  localStorage.setItem = write;
  refused(current.updateState());

  // It leaves an unseen problem unsolved. That is never offered for approval.
  rows.set(id, approved);
  const failing = await reload();
  globalThis.fetch = async (url, options) => {
    if (url.includes('system/')) throw Object.assign(new TypeError('outage'), { unavailable: true });
    return send(url, options);
  };
  const failed = await failing.compareUpdate(manifest);
  globalThis.fetch = send;
  assert.ok(failed.comparison.rolledBack && failed.comparison.after.solved < 4);
  assert.match(failed.lastRollback.reason, /解けず/);
  refused(failed);

  // Preserve the exact bytes from the reservation write. A second tab
  // opening while the comparison is still owned must leave them alone.
  rows.set(id, approved);
  const candidate = await reload();
  let reserved, observer;
  const complete = await candidate.compareUpdate(manifest, () => {
    if (!reserved) {
      reserved = rows.get(id);
      assert.equal(JSON.parse(reserved).evaluating, JSON.parse(approved).active.hash);
      observer = reload();
    }
  });
  assert.equal((await observer).updateState().generation, 1);
  assert.equal(complete.generation, 1);
  rows.set(id, reserved);
  const after = (await reload()).updateState(manifest);
  refused(after);
  assert.equal(after.remaining, available - 4);
  assert.match(after.lastRollback.reason, /途中/);

  // A stored pending record alone cannot substitute for the signed ledger.
  // If the verifier runs too late the corrupt code will already have failed.
  const state = JSON.parse(approved);
  Object.assign(state.active, { source: 'peer', code: '00',
    from: { name: 'test', id: 'a'.repeat(64), seq: 1, digest: 'b'.repeat(64) } });
  rows.set(id, JSON.stringify(state));
  const restarted = (await reload()).updateState();
  refused(restarted);
  assert.equal(restarted.from, null);
  assert.match(restarted.lastRollback.reason, /照合/);
});
