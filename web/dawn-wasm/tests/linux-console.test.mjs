// Drive the same terminal event handlers as the page. A manually clocked Worker
// lets each test put a stop, a late message or a second sender between events.
import assert from 'node:assert/strict';
import test from 'node:test';

let generation = 0;
async function shell(t) {
  const nodes = new Map(), workers = [], timers = new Map();
  function element(id) {
    if (!nodes.has(id)) nodes.set(id, {
      value: '', textContent: '', dataset: {}, classList: { toggle() {} },
      append(text) { this.textContent += text; },
      replaceChildren() { this.textContent = ''; },
      querySelector: element, addEventListener() {}, focus() {},
      setAttribute() {}, removeAttribute() {}
    });
    return nodes.get(id);
  }
  class TerminalWorker {
    constructor() { workers.push(this); this.messages = []; this.closed = false; }
    postMessage(data) { assert.equal(this.closed, false); this.messages.push(data); }
    terminate() { this.closed = true; }
    emit(type, fields = {}) { this.onmessage({ data: { type, ...fields } }); }
    write(text, fd = 1) { this.emit('output', {fd, bytes: new TextEncoder().encode(text)}); }
    lines() { return this.messages.filter(m => m.type === 'line').map(m => m.text); }
  }
  const listeners = [];
  const globals = {
    Worker: TerminalWorker, location: { hash: '#dawn' }, addEventListener(type, fn) { if (type === 'keydown') listeners.push(fn); },
    getSelection: () => element('selection').value,
    document: { querySelector() { return null; }, getElementById: element, createTextNode: text => text, createElement: element }
  };
  for (const [name, value] of Object.entries(globals)) {
    const previous = Object.getOwnPropertyDescriptor(globalThis, name);
    Object.defineProperty(globalThis, name, {value, configurable: true});
    t.after(() => {
      if (previous) Object.defineProperty(globalThis, name, previous);
      else delete globalThis[name];
    });
  }
  t.mock.method(globalThis, 'setTimeout', (fn, ms) => { timers.set(fn, ms); return fn; });
  t.mock.method(globalThis, 'clearTimeout', fn => timers.delete(fn));
  function expire(ms) {
    const found = [...timers].filter(([, delay]) => delay === ms);
    assert.equal(found.length, 1);
    timers.delete(found[0][0]);
    found[0][0]();
  }
  const api = await import('../site/linux/terminal.mjs?test=' + ++generation);
  let allowed = true;
  const network = api.startNetwork({}, () => allowed);
  const first = workers[0];
  first.emit('network-ready');
  await network;
  api.setDesktopReady(true);
  t.after(() => assert.equal(timers.size, 0, 'no pending timer after settlement'));
  return { ...api, first, workers, element, expire, listeners, revoke() { allowed = false; } };
}

test('one shell serves both inputs without submitting or erasing the other draft', async t => {
  const {runLinuxLine, first, workers, element} = await shell(t);
  const line = runLinuxLine('cd /tmp');
  assert.equal(first.messages.filter(m => m.type === 'start').length, 1);
  await assert.rejects(runLinuxLine('duplicate'), /使用中/);
  await element('open').onclick();
  first.write('boot banner');
  assert.deepEqual(first.lines(), []);
  first.emit('input');
  assert.deepEqual(first.lines(), ['cd /tmp']);
  assert.equal(element('run').disabled, true);
  element('command').value = 'draft';
  element('command-form').onsubmit({ preventDefault() {} });
  element('eof').onclick();
  assert.equal(first.messages.some(m => m.type === 'eof'), false);
  first.emit('input');
  assert.equal(await line, '');
  const second = runLinuxLine('pwd');
  const bytes = new TextEncoder().encode('/tmp/日本語\n');
  first.emit('output', {fd: 1, bytes: bytes.slice(0, 6)});
  first.emit('output', {fd: 1, bytes: bytes.slice(6)});
  first.write('error\n', 2);
  // A program that asks for input has not finished the line.
  first.emit('input', {program: true});
  assert.equal(element('command').disabled, false);
  await assert.rejects(runLinuxLine('ls'), /使用中/);
  first.emit('input');
  assert.equal(await second, '/tmp/日本語\nerror\n');
  assert.equal(element('command').value, 'draft');
  assert.equal(element('command').disabled, false);
  assert.match(element('output').textContent, /\$ pwd\n\/tmp\/日本語\nerror\n/);
  element('command-form').onsubmit({ preventDefault() {} });
  await assert.rejects(runLinuxLine('busy'), /使用中/);
  assert.deepEqual(first.lines(), ['cd /tmp', 'pwd', 'draft']);
  first.emit('input');
  element('command').onkeydown({key: 'ArrowUp', preventDefault() {}});
  assert.equal(element('command').value, 'draft');
  const empty = runLinuxLine('');
  first.emit('input');
  assert.equal(await empty, '');
  assert.equal(workers.length, 1);
});

test('no command reaches an unavailable shell, an unauthorized shell or an exited shell', async t => {
  const {runLinuxLine, first, workers, setLinuxUserland, setDesktopReady, revoke} = await shell(t);
  setLinuxUserland(false);
  await assert.rejects(runLinuxLine('lite'), {
    message: '軽量版に Linux 端末はありません。導入手順は web/dawn-wasm/README.md をご覧ください。'
  });
  setLinuxUserland(true);
  for (const invalid of [null, 'a\nb', 'a\rb', 'a\0b', 'x'.repeat(16385)])
    await assert.rejects(runLinuxLine(invalid), /1 行/);
  assert.equal(first.messages.some(m => m.type === 'start'), false);
  const cold = runLinuxLine('early');
  first.emit('exit', {code: 1});
  await assert.rejects(cold, /送信前.*1/);
  assert.deepEqual(first.lines(), []);
  const badNetwork = runLinuxLine('missing');
  workers[1].emit('error', {message: 'network unavailable'});
  await assert.rejects(badNetwork, /準備.*network unavailable/);
  const denied = runLinuxLine('denied');
  workers[2].emit('network-ready');
  await Promise.resolve();
  revoke();
  workers[2].emit('input');
  await assert.rejects(denied, /権限/);
  assert.deepEqual(workers[2].lines(), []);
  setDesktopReady(false, 'halted');
  await assert.rejects(runLinuxLine('halted'), /利用できる状態/);
  assert.equal(workers.length, 3);
});

test('timeout releases only the desktop waiter, never resends or steals late output', async t => {
  const {runLinuxLine, first, element, expire} = await shell(t);
  const old = new AbortController();
  const slow = runLinuxLine('slow', old.signal);
  first.emit('input');
  expire(30000);
  await assert.rejects(slow, /応答がタイムアウト/);
  await assert.rejects(runLinuxLine('too soon'), /使用中/);
  assert.equal(element('run').disabled, true);
  first.write('late');
  first.emit('input');
  const next = runLinuxLine('next');
  old.abort();
  assert.equal(first.closed, false);
  first.write('ok');
  first.emit('input');
  assert.equal(await next, 'ok');
  assert.deepEqual(first.lines(), ['slow', 'next']);
});

test('abort owns only its own active request, including network preparation', async t => {
  const {runLinuxLine, first, workers, element} = await shell(t);
  await assert.rejects(runLinuxLine('cancelled', AbortSignal.abort()), /中止/);
  const prior = new AbortController();
  const ok = runLinuxLine('done', prior.signal);
  first.emit('input');
  first.emit('input');
  assert.equal(await ok, '');
  element('command').value = 'from terminal';
  element('command-form').onsubmit({preventDefault() {}});
  const busy = new AbortController();
  await assert.rejects(runLinuxLine('blocked', busy.signal), /使用中/);
  busy.abort();
  prior.abort();
  assert.equal(first.closed, false);
  first.emit('input');
  // The shell stays: it answers the interrupt by asking for its next line.
  const current = new AbortController();
  const active = runLinuxLine('running', current.signal);
  first.write('part');
  current.abort();
  assert.equal(first.messages.at(-1).type, 'interrupt');
  first.write('\n', 2);
  first.emit('input');
  assert.equal(await active, 'part\n');
  assert.equal(first.closed, false);
  element('linux-stop').onclick();
  assert.equal(first.closed, true);
  const opening = new AbortController();
  const pending = runLinuxLine('never sent', opening.signal);
  opening.abort();
  await assert.rejects(pending, /起動を中止/);
  assert.equal(workers[1].closed, true);
  const next = runLinuxLine('replacement');
  first.emit('input');
  workers[1].emit('network-ready');
  workers[2].emit('network-ready');
  await Promise.resolve();
  workers[2].emit('input');
  first.emit('exit', {code: 8});
  workers[2].emit('exit', {code: 0});
  assert.equal(await next, 'シェルの終了コード 0');
  assert.deepEqual(workers[1].lines(), []);
  assert.deepEqual(workers[2].lines(), ['replacement']);
});

test('Ctrl+C interrupts a started shell and leaves copying alone, Tab completes a command', async t => {
  const {first, element, listeners} = await shell(t);
  const field = element('command');
  Object.defineProperty(field, 'selectionStart', {get: () => field.value.length});
  field.setRangeText = (text, at) => { field.value = field.value.slice(0, at) + text; };
  const press = (fields, on = field.onkeydown) => {
    let taken = false;
    on({key: 'c', preventDefault() { taken = true; }, ...fields});
    return taken;
  };
  const ctrlC = () => press({ctrlKey: true}, e => listeners.forEach(fn => fn(e)));
  const interrupts = () => first.messages.filter(m => m.type === 'interrupt').length;
  location.hash = '#linux';
  element('open').onclick();
  await Promise.resolve();
  assert.equal(ctrlC(), false);
  first.emit('mounted', {profile: {args: [], env: []}, commands: [['ls', '並べる'], ['ln', '名前'], ['grep', '探す']]});
  first.emit('input');
  for (const [typed, taken, completed] of [['gr', true, 'grep '], ['cat x | l', true, 'cat x | l'],
    ['cat gr', false, 'cat gr'], ['', false, '']]) {
    field.value = typed;
    assert.deepEqual([press({key: 'Tab'}), field.value], [taken, completed]);
  }
  assert.match(element('output').textContent, /ls  ln\n$/);
  field.value = 'sleep 9';
  element('command-form').onsubmit({preventDefault() {}});
  element('selection').value = 'selected';
  assert.equal(ctrlC(), false);
  assert.equal(interrupts(), 0);
  element('selection').value = '';
  assert.equal(ctrlC(), true);
  assert.equal(interrupts(), 1);
  first.emit('input');
  element('linux-stop').onclick();
});
