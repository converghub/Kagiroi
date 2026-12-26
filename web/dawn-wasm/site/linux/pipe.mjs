import { waitFor } from './wait.mjs';
import { GuestError } from './machine.mjs';

// Pipes are owned by guest file descriptors. Closing the last endpoint wakes
// blocked peers, including when a process exits or exec closes a descriptor.
export class Pipe {
  constructor(files) {
    this.files = files;
    this.api = files.api;
    this.id = this.api.pipe_new();
    if (!this.id) throw new GuestError(23);
    this.readers = 0;
    this.writers = 0;
    this.waiters = new Set();
    files.bells.set(this.id, () => this.wake());
  }
  change(write, delta) {
    if (write) this.writers += delta;
    else this.readers += delta;
    if (delta < 0 && (!this.writers || !this.readers)) {
      this.api.pipe_close(
        this.id,
        Number(!this.readers),
        Number(!this.writers)
      );
      this.wake();
      if (!this.readers && !this.writers) this.files.bells.delete(this.id);
    }
  }
  wake() {
    for (const resolve of this.waiters) resolve();
    this.waiters.clear();
  }
  async read(n, signal, nonblocking) {
    if (!n) return new Uint8Array();
    for (;;) {
      const size = this.api.pipe_read(this.id, Math.min(n, 16384));
      if (size < 0) throw new GuestError(-size);
      if (size) {
        const b = new Uint8Array(
          this.api.memory.buffer,
          this.api.pipe_buffer(),
          size
        ).slice();
        this.wake();
        return b;
      }
      if (!this.writers) return new Uint8Array();
      if (nonblocking) throw new GuestError(11);
      await waitFor(this.waiters, signal);
    }
  }
  async write(data, signal, nonblocking) {
    let off = 0;
    while (off < data.length) {
      if (!this.readers) {
        if (off) return off;
        throw new GuestError(32);
      }
      const n = Math.min(16384, data.length - off);
      new Uint8Array(this.api.memory.buffer, this.api.pipe_buffer(), n).set(
        data.subarray(off, off + n)
      );
      const sent = this.api.pipe_write(this.id, n);
      if (sent < 0) throw new GuestError(-sent);
      if (!sent) {
        if (nonblocking) {
          if (off) return off;
          throw new GuestError(11);
        }
        try {
          await waitFor(this.waiters, signal);
        } catch (error) {
          if (off) return off;
          throw error;
        }
        continue;
      }
      off += sent;
    }
    return off;
  }
}
export class TerminalInput {
  constructor(onWait) {
    this.queue = [];
    this.ended = false;
    this.waiters = new Set();
    this.onWait = onWait;
  }
  push(bytes) {
    this.queue.push(bytes);
    for (const ready of this.waiters) ready();
  }
  end() {
    this.ended = true;
    for (const ready of this.waiters) ready();
  }
  // `program` says that not the shell but what it runs asks for input.
  async read(size, signal, program) {
    if (!size) return new Uint8Array();
    while (!this.queue.length && !this.ended) {
      const wait = waitFor(this.waiters, signal);
      this.onWait(program);
      await wait;
    }
    if (!this.queue.length) return new Uint8Array();
    const bytes = this.queue[0],
      n = Math.min(bytes.length, size);
    if (n === bytes.length) this.queue.shift();
    else this.queue[0] = bytes.subarray(n);
    return bytes.subarray(0, n);
  }
}
