// Exercise the packaged, original process entry's capability imports in two
// independent instances. No token is synthesized to acquire a valid grant.
import assert from 'node:assert/strict';
import { readFile } from 'node:fs/promises';
import { join } from 'node:path';
import { LocalNetworkSlot } from '../site/native-network.mjs';

const dir = process.argv[2];
if (!dir) throw Error('Pass the content-addressed package directory');
const load = async (path) =>
  WebAssembly.compile(await readFile(join(dir, path)));
const [app, server] = await Promise.all([
  load('system/net_socket_v1_demo.wasm'),
  load('network.wasm')
]);
async function open(pid) {
  const slot = new LocalNetworkSlot(
    pid,
    () => {},
    () => {}
  );
  const trap = (nr, ...args) => slot.trap(slot.client, nr, ...args);
  const { exports: api } = await WebAssembly.instantiate(app, {
    kagiroi: {
      syscall: trap,
      kernel_syscall: trap,
      wait() {
        throw Error('unexpected wait');
      },
      monotonic_ticks: () => 0n
    }
  });
  await slot.open(api, server);
  return { slot, api };
}
const { slot, api } = await open(4112);
const ptr = api.browser_net_cap_buffer(),
  addr = api.browser_net_page_address(0);
const token = new DataView(api.memory.buffer, ptr, 16);
const mac = token.getBigUint64(8, true),
  rights = token.getUint32(4, true);
const check = (nr, ...args) => slot.trap(slot.client, nr, ...args);
assert.equal(rights, 0x43);
assert.equal(slot.server.maps.size, 4);
assert.equal(check(503, 17, ptr, 2), -1); // Unrelated target.
assert.equal(check(503, 4, ptr, 3), -1); // Wrong influence domain.
assert.equal(check(504, 0, ptr, addr, 7), -1); // Execute permission.
assert.equal(check(504, 0, ptr, addr + 4096, 3), -14);
assert.equal(check(504, 1, ptr, addr, 3), -1);
assert.equal(api.browser_net_page_address(4), 0);
token.setUint32(4, rights | 8, true);
assert.equal(api.browser_net_bootinfo(), 0);
assert.equal(check(504, 0, ptr, addr, 3), -1);
token.setUint32(4, rights, true);
token.setBigUint64(8, mac ^ 1n, true);
assert.equal(check(503, 4, ptr, 2), -1);
token.setBigUint64(8, mac, true);
assert.equal(check(504, 0, ptr, addr, 3), 0);
const event = api.browser_map_shared(4096),
  stats = event + 16;
assert.equal(check(572, event, 1, 1, 4133), -1);
slot.tick = () => 100; // Hold device time constant during the burst.
assert.equal(check(572, event, 1, 1, 0), 0);
const ev = new DataView(api.memory.buffer, event, 16);
const id = ev.getUint32(0, true) & 0xfffffff;
assert.equal(check(573, event), 0);
assert.equal(check(573, event), 0);
assert.equal(check(574, stats, 72, id, 0), 0);
const view = new DataView(api.memory.buffer, stats, 72);
assert.equal(view.getBigUint64(48, true), 2n);
assert.equal(view.getBigUint64(56, true), 1n);
assert.equal(view.getUint32(32, true), 1);
assert.equal(check(574, stats, 72, id, 1), -22);
// NetworkOS must authenticate the complete PID-domain EventTx, never
// just its ID or the fact that a peer copied its bytes into a ring.
const { server: net } = slot;
const req = net.api.browser_map_shared(4096),
  reply = req + 24;
assert(req);
const request = new DataView(net.api.memory.buffer, req, 24);
request.setUint16(0, 1, true);
request.setUint16(2, 24, true);
request.setUint32(4, 0, true);
const copyCap = (p) => new Uint8Array(net.api.memory.buffer, req + 8, 16)
  .set(new Uint8Array(api.memory.buffer, p, 16));
const observe = (reserved = 0) => slot.trap(net, 644, req, reply, reserved);
copyCap(ptr);
assert.equal(observe(), -1); // A delegated RAM page is not an event.
copyCap(event);
assert.equal(check(503, 4, event, 2), -1);
assert.equal(check(503, 1, event, 3), -1);
assert.equal(observe(), -1);
assert.equal(check(503, 4, event, 3), 0);
assert.equal(observe(1), -22);
request.setUint32(4, 1, true);
assert.equal(observe(), -22);
request.setUint32(4, 0, true);
request.setUint16(2, 23, true);
assert.equal(observe(), -22);
request.setUint16(2, 24, true);
request.setUint32(12, 1, true);
assert.equal(observe(), -1);
copyCap(event);
request.setBigUint64(16, ev.getBigUint64(8, true) ^ 1n, true);
assert.equal(observe(), -1);
copyCap(event);
assert.equal(slot.trap(net, 644, req, net.api.memory.buffer.byteLength - 111), -14);
assert.equal(observe(), 0);
const observed = new DataView(net.api.memory.buffer, reply, 112);
assert.equal(observed.getUint16(0, true), 1);
assert.equal(observed.getUint16(2, true), 112);
assert.equal(observed.getUint32(4, true), 0);
assert.equal(observed.getUint32(8, true), ev.getUint32(0, true));
assert.equal(observed.getUint32(12, true), ev.getUint32(4, true));
assert(observed.getBigUint64(16, true) === ev.getBigUint64(8, true));
assert(observed.getBigUint64(24, true) && observed.getBigUint64(32, true));
assert.equal(observed.getUint32(48, true), id);
assert.equal(observed.getUint32(52, true), 4112);
assert.equal(observed.getUint32(56, true), 4112);
assert.equal(observed.getBigUint64(88, true), 2n);
assert.equal(slot.trap(net, 503, 4112, req + 8, 3), -1);
slot.close();
assert.equal(observe(), -1);
assert.equal(check(503, 4, ptr, 2), -1);
assert.equal(check(573, event), -1);
assert(slot.pages.every((page) => page.bytes.every((byte) => byte === 0)));
const next = await open(4113);
const nextPtr = next.api.browser_net_cap_buffer();
const nextCap = new DataView(next.api.memory.buffer, nextPtr, 16);
assert.notEqual(nextCap.getBigUint64(8, true), mac);
nextCap.setBigUint64(8, mac, true);
assert.equal(next.slot.trap(next.slot.client, 503, 4, nextPtr, 2), -1);
next.slot.close();
console.log(
  JSON.stringify({
    tests: [
      'four-page-map',
      'exact-peer-and-domain',
      'rights-and-mac',
      'event-burst-and-query',
      'pid-domain-authenticated-observation',
      'revoke-and-generation'
    ],
    role: 'diagnostic_fallback',
    acceptance_eligible: false,
    release_proof: false
  })
);
