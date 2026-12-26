import test from 'node:test';
import assert from 'node:assert/strict';
import { LinuxJob } from '../site/linux/process.mjs';
import { deliver, send, SETTLING_TURNS, SIGINT } from '../site/linux/signals.mjs';

test('Ctrl+C for a new child waits until the shell\'s handler is gone', () => {
  const handler = new Uint8Array(32);
  handler[1] = 0x40;
  const ended = [];
  const task = { signalMask: 0n, actions: new Map([[SIGINT, handler]]), settling: SETTLING_TURNS, aborter: new AbortController() };
  const group = task.group = { pending: new Set(), tasks: new Set([task]), stop: (...how) => ended.push(how) };
  send(group, SIGINT);
  deliver(task);
  assert.deepEqual([[...group.pending], ended], [[SIGINT], []]);
  task.actions.delete(SIGINT);
  deliver(task);
  assert.deepEqual([[...group.pending], ended], [[], [[130, SIGINT]]]);
});

test('process numbers leave out the slots of the system\'s own services', () => {
  const job = { files: { api: { shell_pid: () => 0x1006 } }, lastPid: 0x1ffe, newPid: LinuxJob.prototype.newPid };
  assert.deepEqual([job.newPid(), job.newPid(), job.newPid()], [0x1fff, 0x2006, 0x2007]);
  job.lastPid = 0x0fffffff;
  assert.throws(() => job.newPid(), { errno: 11 });
});
