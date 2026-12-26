import assert from 'node:assert/strict';
import test from 'node:test';
import { parseTrace } from '../site/city/ink-trace.mjs';
import { displayChanges } from '../site/city/ink-world.mjs';

function chunk({ v2 = false, actor = 2, code = 0x40010, seq = 1n, index = 0n, producer = 5 } = {}) {
  const h = v2 ? 64 : 48;
  const offset = 64 + h;
  const bytes = Buffer.alloc(offset + 40);
  bytes.write('KLG2');
  bytes.writeUInt16LE(1, 4);
  bytes.writeUInt16LE(1, 6);
  bytes.writeBigUInt64LE(index, 8);
  bytes.writeUInt32LE(producer, 16);
  bytes.writeUInt16LE(2, 20);
  bytes.writeUInt16LE(+v2, 22);
  bytes.writeUInt32LE(bytes.length, 32);
  bytes.writeUInt32LE(bytes.length, 36);
  bytes.writeUInt32LE(1, 40);
  bytes.writeUInt32LE(0x1000000 | code, 64);
  bytes.writeBigUInt64LE(seq, 72);
  bytes.writeUInt32LE(actor, 64 + (v2 ? 24 : 16));
  bytes.writeUInt16LE(40, offset - 16);
  bytes[offset - 14] = 1;
  bytes[offset - 13] = 3;
  bytes.writeBigUInt64LE(0xfff0000000000000n, offset + 8);
  bytes.writeBigUInt64LE(0xfff0000000000002n, offset + 16);
  bytes.writeBigUInt64LE(0xfff0000000000010n, offset + 24);
  bytes.writeBigUInt64LE(2048n, offset + 32);
  return bytes;
}

test('the map draws a saving only for a letter that confirmed one',()=>{
  const event=trial=>({id:'a',trial});
  const drawn=trial=>displayChanges({signed:true,id:'a',active:event(trial),history:[]})[0].saved;
  assert.equal(drawn({before:10,after:4}),.6);
  assert.equal(drawn({before:10,after:12,faster:false}),0);
  assert.equal(drawn({before:0,after:0,faster:false}),0);
});

test('a trace shows counters only, and an uncommitted or malformed chunk shows nothing at all',()=>{
  const network = chunk({ v2: true, code: 0xb002e, index: 1n, seq: 2n });
  network.write('secret', 128);
  const events = [chunk(), network, chunk({ producer: 1, actor: 1, code: 1 })];
  const trace = parseTrace(Buffer.concat(events));
  assert.equal(trace.losses, 0);
  assert.equal(trace.streams, 2);
  assert.deepEqual(trace.counts.slice(0, 6), [1,0,2,0,1,0]);
  assert.deepEqual(trace.events[0], { actor: 2, peer: -1, code: 0x40010, subject: 2, style: 0, frameUs: 7813 });
  assert.deepEqual(trace.events[1], { actor: 2, peer: 4, code: 0xb002e, subject: 5, style: 0 });
  assert.equal(JSON.stringify(trace).includes('secret'), false);
  const backwards = chunk();
  backwards.writeBigUInt64LE(0n, 112 + 24);
  assert.equal(parseTrace(backwards).events[0].frameUs, undefined);
  const noClock = chunk({ v2: true });
  noClock.writeBigUInt64LE(0n, 128 + 32);
  assert.equal(parseTrace(noClock).events[0].frameUs, undefined);
  for (const [offset, val] of [[0,0], [4,2], [6,2], [22,2], [36,63], [36,176], [40,2], [40,0], [67,3], [96,41], [96,31], [99,0]]) {
    const bytes = chunk();
    bytes[offset] = val;
    assert.throws(() => parseTrace(bytes));
  }
  assert.throws(() => parseTrace(Buffer.concat([chunk(), chunk()])));
  assert.throws(() => parseTrace(Buffer.concat([chunk(), Buffer.alloc(1)])));
  for (const v2 of [false, true]) {
    const bytes = chunk({ v2 });
    for (let i = 0; i < bytes.length; i++) assert.throws(() => parseTrace(bytes.subarray(0, i)));
  }
});
