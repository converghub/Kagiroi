// Linux AArch64 epoll_event is 16 bytes: events at zero and u64 data at 8.
import { GuestError } from './machine.mjs';
import { waitFor } from './wait.mjs';

const LIMIT = 128;
const ONESHOT = 0x40000000;
const INTEREST = 0x201f;
function checked(result) {
  if (result < 0) throw new GuestError(-result);
  return result;
}
export function notify(waiters) {
  for (const wake of [...waiters]) wake();
}
export function newEventDescriptor(job, p, flags, initial) {
  const counter = initial !== undefined;
  const supported = 0x80000 | (counter ? 0x801 : 0);
  if (flags & ~supported) throw new GuestError(22);
  const api = job.files.api;
  const id = checked(counter ? api.counter_new(initial >>> 0, flags & 1) : api.pollset_new());
  const event = counter ? { counter: id } : { pollset: new PollSet(api, id) };
  try {
    return job.addFD(p, { ...event, flags: 2 | (flags & 0x800), waiters: new Set() }, 0, Boolean(flags & 0x80000));
  } catch (error) {
    api.event_handle_close(id);
    throw error;
  }
}
export async function counterIO(api, d, task, ptr, size, write) {
  if (size < 8) throw new GuestError(22);
  const mem = task.mem;
  const bytes = write ? mem.read(ptr, 8) : new Uint8Array(8);
  const view = new DataView(bytes.buffer);
  const value = write ? view.getBigUint64(0, true) : 0n;
  for (;;) {
    if (d.closed) throw new GuestError(9);
    if (!write && (!mem.cpu.host_pointer(BigInt(ptr), 2) || !mem.cpu.host_pointer(BigInt(ptr + 7), 2)))
      throw new GuestError(14);
    const result = api.counter_io(d.counter, write, value);
    if (result !== -11 || d.flags & 0x800) {
      checked(result);
      if (!write) {
        view.setBigUint64(0, api.counter_value(), true);
        mem.write(ptr, bytes);
      }
      notify(d.waiters);
      return result;
    }
    await waitFor(d.waiters, task.aborter.signal);
  }
}

class PollSet {
  constructor(api, id) {
    this.api = api;
    this.id = id;
    this.closed = false;
    this.watches = new Map();
    this.waiters = new Set();
  }
  forget(watch) {
    checked(this.api.pollset_change(this.id, watch.slot, 2, 0));
    watch.target.watches.delete(watch);
    this.watches.delete(watch.slot);
    notify(this.waiters);
  }
  close() {
    this.closed = true;
    for (const watch of this.watches.values()) this.forget(watch);
    this.api.event_handle_close(this.id);
    notify(this.waiters);
  }
  control(task, op, fd, target, ptr) {
    if (target.pollset) throw new GuestError(target.pollset === this ? 22 : 95);
    if (!(target.pipe || target.counter || target.unix || target.udp || target.web || target.stdin))
      throw new GuestError(1);
    const found = [...this.watches.values()].find(w => w.fd === fd && w.target === target);
    if (op === 2) {
      if (!found) throw new GuestError(2);
      this.forget(found);
      return 0;
    }
    if (op !== 1 && op !== 3) throw new GuestError(22);
    if (op === 1 && found) throw new GuestError(17);
    if (op === 3 && !found) throw new GuestError(2);
    const value = new DataView(task.mem.read(ptr, 16).buffer);
    const mask = value.getUint32(0, true);
    if (mask & ~(ONESHOT | INTEREST)) throw new GuestError(95);
    let slot = found?.slot ?? 0;
    if (!found) while (this.watches.has(slot)) slot++;
    if (slot >= LIMIT) throw new GuestError(28);
    checked(this.api.pollset_change(this.id, slot, op, mask & INTEREST));
    const watch = found ?? { set: this, slot, target, fd };
    Object.assign(watch, { data: value.getBigUint64(8, true), oneshot: Boolean(mask & ONESHOT), armed: true });
    this.watches.set(slot, watch);
    (target.watches ??= new Set()).add(watch);
    notify(this.waiters);
    return 0;
  }
  ready(job, queues) {
    if (this.closed) throw new GuestError(9);
    queues.add(this.waiters);
    const ptr = this.api.pollset_ready_buffer();
    let masks = new Uint32Array(this.api.memory.buffer, ptr, LIMIT);
    masks.fill(0);
    for (const watch of this.watches.values())
      if (watch.armed) masks[watch.slot] = job.readiness(watch.target, queues);
    const count = checked(this.api.pollset_collect(this.id));
    if (!count) return [];
    masks = new Uint32Array(this.api.memory.buffer, ptr, LIMIT);
    return [...this.watches.values()].filter(w => masks[w.slot]).map(w => [w, masks[w.slot]]);
  }
  async wait(job, task, ptr, max, timeout) {
    if (max <= 0 || max > 0x7ffffff) throw new GuestError(22);
    const end = timeout < 0 ? Infinity : performance.now() + timeout;
    for (;;) {
      const queues = new Set();
      const ready = this.ready(job, queues).slice(0, max);
      if (ready.length) {
        const bytes = new Uint8Array(ready.length * 16);
        const view = new DataView(bytes.buffer);
        ready.forEach(([watch, mask], i) => {
          view.setUint32(i * 16, mask, true);
          view.setBigUint64(i * 16 + 8, watch.data, true);
        });
        task.mem.write(ptr, bytes);
        for (const [watch] of ready) {
          if (watch.oneshot) watch.armed = false;
          // Rotate level-ready watches when the output buffer is short.
          this.watches.delete(watch.slot);
          this.watches.set(watch.slot, watch);
        }
        return ready.length;
      }
      if (performance.now() >= end) return 0;
      await job.waitReady(task, queues, end);
    }
  }
}
