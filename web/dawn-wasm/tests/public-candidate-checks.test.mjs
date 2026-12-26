// node --test web/dawn-wasm/tests/public-candidate-checks.test.mjs
import test from 'node:test';
import { readBootPageBinding } from './full-boot-page-binding.mjs';
import assert from 'node:assert/strict';
import { account, inventoried, memoBootAttempt, sha256 } from './public-candidate-checks.mjs';

const bytes = text => Buffer.from(text);
const inventory = { 'index.html': sha256(bytes('page')), 'app.mjs': sha256(bytes('app')), 'system.json': sha256(bytes('{"source_revision":"a"}')) };
const assets = bytes(JSON.stringify(inventory));
const generation = sha256(assets);
const bundle = { generation, assets: inventory, path: '/' + generation + '/', entry: { path: '/', sha256: sha256(bytes('entry')) } };
const got = (path, body, status = 200) => ({ path, status, bytes: bytes(body).length, sha256: sha256(bytes(body)) });

test('a file is read only when its bytes are the ones the inventory names', () => {
  assert.equal(inventoried(bundle, 'system.json', bytes('{"source_revision":"a"}')).toString(), '{"source_revision":"a"}');
  // The same file from another build: its source identity is never read.
  assert.throws(() => inventoried(bundle, 'system.json', bytes('{"source_revision":"b"}')), /not the bytes the inventory names/);
  assert.throws(() => inventoried(bundle, 'other.json', bytes('{}')), /not in the inventory/);
  assert.equal(inventoried(bundle, 'assets.json', assets), assets);
  assert.throws(() => inventoried(bundle, 'assets.json', bytes('{}')), /not the bytes/);
});

test('every response is the entry or a matching file of this generation, or it fails',()=>{
  const result = account([
    got('/', 'entry'),
    got(bundle.path, 'page'),
    got(bundle.path + 'app.mjs', 'app'),
    got(bundle.path + 'assets.json', assets),
  ], bundle);
  assert.deepEqual(result.unexpected, []);
  assert.deepEqual(result.fetched.map(entry => entry.file), ['index.html', 'app.mjs', 'assets.json']);
  assert.equal(result.entry.length, 1);
  {
    const earlier = '/' + '0'.repeat(64) + '/';
    const result = account([
      got('/shared/helper.mjs', 'helper'),
      got(earlier + 'app.mjs', 'app'),
      got('/favicon.ico', '', 404),
      got('/', 'another entry'),
    ], bundle);
    assert.deepEqual(result.fetched, []);
    assert.deepEqual(result.unexpected.map(entry => [entry.path, entry.why]), [
      ['/shared/helper.mjs', 'outside_generation'],
      [earlier + 'app.mjs', 'outside_generation'],
      ['/favicon.ico', 'outside_generation'],
      ['/', 'entry_bytes_differ'],
    ]);
  }
  {
    const result = account([
      got(bundle.path + 'extra.mjs', 'extra'),
      got(bundle.path + 'app.mjs', 'changed'),
      got(bundle.path + 'app.mjs', 'app', 404),
      { path: bundle.path + 'app.mjs', status: 200, unread: true },
    ], bundle);
    assert.deepEqual(result.fetched, []);
    assert.deepEqual(result.unexpected.map(entry => entry.why), ['not_in_inventory', 'bytes_differ', 'status', 'body_unread']);
  }
});

test('every memo boot attempt is a fresh, operable normal boot of the measured generation', () => {
  const seen = new Set(), page = { generation, mode: 'normal', kernel_boot: 'first' };
  const good = { page, operable: true, failed_stage: null };
  assert.equal(memoBootAttempt(good, generation, seen), 'first');
  for (const record of [good, { ...good, page: { ...page, kernel_boot: null } },
    { ...good, page: { ...page, generation: 'elsewhere' } },
    { ...good, page: { ...page, mode: 'recovery' } },
    { ...good, failed_stage: 'display.core' }, { ...good, operable: false }]) {
    assert.throws(() => memoBootAttempt(record, generation, seen), /memo boot/);
  }
  assert.equal(memoBootAttempt({ ...good, page: { ...page, kernel_boot: 'next' } }, generation, seen), 'next');
});

test('the independent page witness reads source identity only from the measured generation', async () => {
  const sys = bytes('{"source_revision":"revision","source_generation":"source"}');
  const list = bytes(JSON.stringify({ 'system.json': sha256(sys) }));
  const origin = 'https://fixture.invalid/' + sha256(list) + '/';
  const calls = [];
  const request = (url, options) => {
    calls.push([url.href, options.redirect]);
    return Promise.resolve(new Response(url.pathname.endsWith('/assets.json') ? list : sys));
  };
  const bound = await readBootPageBinding(origin + '?boot=recovery', request);
  assert.deepEqual(calls, [[origin + 'assets.json', 'error'], [origin + 'system.json', 'error']]);
  assert.deepEqual(bound, { generation: sha256(list), source_revision: 'revision', source_generation: 'source',
    system_sha256: sha256(sys), directory: origin });
  await assert.rejects(readBootPageBinding('https://fixture.invalid/other/', request), /current page/);
  await assert.rejects(readBootPageBinding(origin, url => Promise.resolve(new Response(
    url.pathname.endsWith('/assets.json') ? list : bytes('changed')))), /metadata differs/);
  await assert.rejects(readBootPageBinding(origin, () => Promise.resolve(new Response('', { status: 404 }))), /unable to read/);
});
