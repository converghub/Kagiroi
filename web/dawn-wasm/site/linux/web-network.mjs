// Files opened by the guest carry one browser transport each. The package
// owner selects origins. Guest code can select a URL only within those origins.
import { waitFor } from './wait.mjs';
import { GuestError } from './machine.mjs';

const MAX_BYTES = 4 * 1024 * 1024;
const MAX_MESSAGES = 1024;
const fail = (errno) => {
  throw new GuestError(errno);
};
export const transports = new Map([
  ['/dev/kagiroi/https', 'https:'],
  ['/dev/kagiroi/websocket', 'wss:']
]);

export class WebNetwork {
  constructor(origins, site) {
    this.origins = new Set(origins);
    this.connections = new Set();
    const current = new URL(site);
    if (current.protocol === 'https:') {
      this.origins.add(current.origin);
      current.protocol = 'wss:';
      this.origins.add(current.origin);
    }
  }
  open(protocol) {
    if (this.connections.size >= 16) fail(24);
    const conn = new Connection(this.origins, protocol, () =>
      this.connections.delete(conn)
    );
    this.connections.add(conn);
    return conn;
  }
}

class Connection {
  constructor(origins, protocol, release) {
    this.release = release;
    this.origins = origins;
    this.protocol = protocol;
    this.state = 'new';
    this.abort = new AbortController();
    this.queue = [];
    this.bytes = 0;
    this.waiters = new Set();
  }
  async write(data) {
    if (this.state === 'new') {
      if (!data.length || data.length > 4096) fail(22);
      let url;
      try {
        const text = new TextDecoder('utf-8', { fatal: true }).decode(data);
        if (/[\u0000-\u0020\u007f]/.test(text)) fail(22);
        url = new URL(text);
      } catch {
        fail(22);
      }
      if (
        url.protocol !== this.protocol ||
        url.username ||
        url.password ||
        url.hash ||
        !this.origins.has(url.origin)
      )
        fail(13);
      this.state = 'connecting';
      try {
        if (this.protocol === 'https:') {
          const response = await fetch(url, {
            mode: 'cors',
            credentials: 'omit',
            redirect: 'error',
            cache: 'no-store',
            referrerPolicy: 'no-referrer',
            signal: this.abort.signal
          });
          if (this.abort.signal.aborted) fail(9);
          if (!response.ok) fail(response.status === 404 ? 2 : 5);
          this.reader = response.body?.getReader();
          this.state = this.reader ? 'open' : 'eof';
          if (this.reader) this.receiveBody();
        } else {
          await this.connectSocket(url);
        }
      } catch (e) {
        this.close();
        if (e instanceof GuestError) throw e;
        fail(5);
      }
      return data.length;
    }
    if (this.protocol !== 'wss:') fail(95);
    if (this.state !== 'open') fail(32);
    if (this.socket.bufferedAmount + data.length > MAX_BYTES) fail(11);
    this.socket.send(data);
    return data.length;
  }
  connectSocket(url) {
    return new Promise((resolve, reject) => {
      const ws = new WebSocket(url);
      this.socket = ws;
      ws.binaryType = 'arraybuffer';
      ws.onopen = () => {
        this.state = 'open';
        resolve();
      };
      ws.onmessage = ({ data }) => {
        const bytes =
          typeof data === 'string'
            ? new TextEncoder().encode(data)
            : new Uint8Array(data);
        if (!bytes.length) return;
        if (
          bytes.length + this.bytes > MAX_BYTES ||
          this.queue.length >= MAX_MESSAGES
        ) {
          this.close(105);
          return;
        }
        this.bytes += bytes.length;
        this.queue.push(bytes);
        this.wake();
      };
      ws.onerror = () => {
        this.close(5);
        reject(new GuestError(5));
      };
      ws.onclose = (event) => {
        if (this.state !== 'closed') {
          this.state = event.wasClean ? 'eof' : 'closed';
          if (!event.wasClean) this.errno = 104;
        }
        this.wake();
        reject(new GuestError(this.errno || 104));
      };
    });
  }
  async receiveBody() {
    let total = 0;
    try {
      while (this.state === 'open') {
        const { value, done } = await this.reader.read();
        if (this.state !== 'open') break;
        if (done) {
          this.state = 'eof';
          this.wake();
          break;
        }
        total += value.length;
        if (total > MAX_BYTES) {
          this.close(27);
          break;
        }
        if (value.length) {
          this.queue.push(value);
          this.bytes += value.length;
          this.wake();
        }
      }
    } catch {
      this.close(5);
    }
  }
  wake() {
    for (const ready of this.waiters) ready();
    this.waiters.clear();
  }
  async read(n, signal) {
    if (!n) return new Uint8Array();
    if (this.busy) fail(11);
    this.busy = true;
    try {
      while (!this.queue.length) {
        if (this.state === 'eof') return new Uint8Array();
        if (this.state !== 'open') fail(this.errno || 107);
        await waitFor(this.waiters, signal);
      }
      const chunk = this.queue[0];
      const part = chunk.subarray(0, n);
      if (part.length === chunk.length) this.queue.shift();
      else this.queue[0] = chunk.subarray(n);
      this.bytes -= part.length;
      return part;
    } finally {
      this.busy = false;
    }
  }
  close(errno = 9) {
    this.release();
    if (this.state === 'closed') return;
    this.state = 'closed';
    this.errno = errno;
    this.abort.abort();
    this.reader?.cancel().catch(() => {});
    this.socket?.close();
    this.queue = [];
    this.bytes = 0;
    this.wake();
  }
}
