// The Linux descriptor holds an opaque NetworkOS socket. NetworkOS owns the
// per-VM port namespace and datagram queues; the Worker delivers readiness.
import { waitFor } from './wait.mjs';
import { GuestError } from './machine.mjs';
const fail = (n) => {
  throw new GuestError(n);
};
const result = (n) => (n < 0 ? fail(-n) : n);
function endpoint(m, ptr, length) {
  if (!ptr || length < 16) fail(22);
  const bytes = m.read(ptr, 16),
    v = new DataView(bytes.buffer, bytes.byteOffset, 16);
  if (v.getUint16(0, true) !== 2) fail(97);
  return { port: v.getUint16(2, false), ip: v.getUint32(4, false) };
}
function copyAddress(m, ptr, lenPtr, port, ip) {
  if (!ptr) return;
  if (!lenPtr) fail(14);
  const raw = m.read(lenPtr, 4),
    len = new DataView(raw.buffer, raw.byteOffset, 4).getUint32(0, true);
  const out = new Uint8Array(16),
    v = new DataView(out.buffer);
  v.setUint16(0, 2, true);
  v.setUint16(2, port, false);
  v.setUint32(4, ip, false);
  m.write(ptr, out.subarray(0, Math.min(16, len)));
  m.write(lenPtr, Uint8Array.of(16, 0, 0, 0));
}
export class DatagramNetwork {
  constructor(api, forward) {
    this.forward = forward;
    this.sequence = 0;
    this.api = api;
    this.capacity = api.udp_capacity();
    this.sockets = new Map();
  }
  setEndpoint(endpoint) {
    if (
      endpoint &&
      this.remote?.pid === endpoint.pid &&
      this.remote.port === endpoint.port
    )
      return true;
    if (this.remote && endpoint) return false;
    if (this.remote) this.api.udp_close(this.remote.id);
    this.remote = null;
    this.inFlight = null;
    if (!endpoint) return true;
    if (!this.forward) return false;
    const id = this.api.udp_bind(endpoint.port);
    if (id > 0) this.remote = { ...endpoint, id };
    return id > 0;
  }
  receiveReply(pid, request, bytes) {
    const r = this.inFlight;
    if (!r || this.remote?.pid !== pid || r.request !== request) return;
    this.inFlight = null;
    if (
      !(bytes instanceof Uint8Array) ||
      bytes.length > this.capacity ||
      this.sockets.get(r.id) !== r.socket
    )
      return;
    new Uint8Array(
      this.api.memory.buffer,
      this.api.udp_buffer(),
      bytes.length
    ).set(bytes);
    const receiver = this.api.udp_send(
      this.remote.id,
      r.sourcePort,
      bytes.length
    );
    if (receiver === r.id) for (const resume of r.socket.waiters) resume();
  }
  descriptor(family, type, protocol) {
    if (family !== 2) fail(97);
    if ((type & ~0x80800) !== 2 || (protocol !== 0 && protocol !== 17))
      fail(93);
    return {
      udp: true,
      flags: 2 | (type & 0x800),
      refs: 0,
      id: 0,
      ip: 0,
      waiters: new Set(),
      peer: null
    };
  }
  bind(d, port, ip) {
    if (d.id) fail(22);
    if (ip !== 0 && ip !== 0x7f000001) fail(99);
    const id = result(this.api.udp_bind(port));
    d.id = id;
    d.ip = ip;
    this.sockets.set(id, d);
  }
  bindAt(d, m, ptr, len) {
    const a = endpoint(m, ptr, len);
    this.bind(d, a.port, a.ip);
    return 0;
  }
  connect(d, m, ptr, len) {
    const a = endpoint(m, ptr, len);
    this.checkPeer(a);
    if (!d.id) this.bind(d, 0, 0x7f000001);
    d.peer = a;
    return 0;
  }
  checkPeer(a) {
    if (a.ip !== 0x7f000001) fail(101);
    if (!a.port) fail(22);
  }
  name(d, m, ptr, len, peer = false) {
    if (peer && !d.peer) fail(107);
    copyAddress(
      m,
      ptr,
      len,
      peer ? d.peer.port : d.id ? result(this.api.udp_port(d.id)) : 0,
      peer ? d.peer.ip : d.ip
    );
    return 0;
  }
  close(d) {
    if (d.id) {
      this.api.udp_close(d.id);
      this.sockets.delete(d.id);
      d.id = 0;
    }
    for (const resume of d.waiters) resume();
    d.waiters.clear();
  }
  send(d, m, ptr, len, flags = 0, addr = 0, addrLen = 0) {
    if ((flags & ~(0x40 | 0x4000)) !== 0) fail(95);
    if (len > this.capacity) fail(90);
    const target = addr ? endpoint(m, addr, addrLen) : d.peer;
    if (!target) fail(89);
    this.checkPeer(target);
    if (!d.id) this.bind(d, 0, 0x7f000001);
    if (this.remote?.port === target.port && this.inFlight) fail(11);
    const bytes = len ? m.read(ptr, len) : new Uint8Array();
    new Uint8Array(this.api.memory.buffer, this.api.udp_buffer(), len).set(
      bytes
    );
    const receiver = result(this.api.udp_send(d.id, target.port, len));
    if (receiver && receiver === this.remote?.id) {
      const n = result(this.api.udp_recv(receiver, this.capacity));
      const sourcePort = this.api.udp_source_port();
      const packet = new Uint8Array(
        this.api.memory.buffer,
        this.api.udp_buffer(),
        n
      ).slice();
      const request = ++this.sequence;
      this.inFlight = { id: d.id, socket: d, sourcePort, request };
      this.forward({
        pid: this.remote.pid,
        port: this.remote.port,
        request,
        sourcePort,
        bytes: packet
      });
    } else {
      for (const resume of this.sockets.get(receiver)?.waiters || []) resume();
    }
    return len;
  }
  async recv(d, m, ptr, len, flags = 0, addr = 0, addrLen = 0, signal) {
    if ((flags & ~0x40) !== 0) fail(95);
    if (!d.id) this.bind(d, 0, 0);
    for (;;) {
      const n = this.api.udp_recv(d.id, Math.min(len, this.capacity));
      if (n !== -11) {
        result(n);
        const port = this.api.udp_source_port();
        if (d.peer && port !== d.peer.port) continue;
        if (n)
          m.write(
            ptr,
            new Uint8Array(this.api.memory.buffer, this.api.udp_buffer(), n)
          );
        copyAddress(m, addr, addrLen, port, 0x7f000001);
        return n;
      }
      if (flags & 0x40 || d.flags & 0x800) fail(11);
      await waitFor(d.waiters, signal);
      if (!d.id) fail(9);
    }
  }
}
