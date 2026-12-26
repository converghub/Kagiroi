// The application and NetworkOS have separate Wasm memories. Only the holder
// runs between handoffs. Four CPU pages are synchronized before switching
// holders; neither module receives the other's memory object.
const FIRST_PAGE = 0x00e00000;
const PAGE = 4096;
const PAGE_RIGHTS = 0x43; // R | W | D
const EVENT_RIGHTS = 0x63; // R | W | S | D
const NETWORK_PID = 4;
const NET_DOMAIN = 2;
const PID_DOMAIN = 3;
function nonce() {
  let value;
  do value = crypto.getRandomValues(new BigUint64Array(1))[0];
  while (!value);
  return value;
}
function memory(actor, ptr, length) {
  const buf = actor.api.memory.buffer;
  ptr >>>= 0;
  if (ptr > buf.byteLength || length > buf.byteLength - ptr) return null;
  return new DataView(buf, ptr, length);
}
function writeToken(view, offset, token) {
  view.setUint32(offset, token.id, true);
  view.setUint32(offset + 4, token.rights, true);
  view.setBigUint64(offset + 8, token.mac, true);
}
function writeStats(out, e) {
  new Uint8Array(out.buffer, out.byteOffset, 72).fill(0);
  [
    1,
    0,
    e.id & 0xfffffff,
    e.owner,
    e.target,
    e.rate,
    e.burst,
    e.credits,
    +e.pending,
    1 // The stats record describes this authenticated event.
  ].forEach((v, i) => out.setUint32(i * 4, v, true));
  out.setBigUint64(48, e.signals, true);
  out.setBigUint64(56, e.suppressed, true);
  out.setBigUint64(64, e.coalesced, true);
}
function authenticated(actor, ptr) {
  if (!ptr) return null;
  const v = memory(actor, ptr, 16);
  if (!v) return null;
  const entry = actor.tokens.get(v.getUint32(0, true));
  return entry &&
    entry.rights === v.getUint32(4, true) &&
    entry.mac === v.getBigUint64(8, true)
    ? entry
    : null;
}
function boot(actor, pages) {
  const v = memory(actor, actor.api.browser_net_cap_buffer(), 4 * 16);
  if (!v || !pages.every((p) => actor.tokens.get(p.id) === p))
    throw Error('通信ページの権限が揃っていません。');
  pages.forEach((token, i) => writeToken(v, i * 16, token));
  const ptr = actor.api.browser_net_bootinfo();
  if (!ptr) throw Error('通信ページの起動情報が不正です。');
  return ptr;
}
export class LocalNetworkSlot {
  constructor(pid, onDatagram, onReady) {
    if (pid === NETWORK_PID || !pid)
      throw Error('通信クライアントの識別子が不正です。');
    this.client = { pid, tokens: new Map(), maps: new Map() };
    this.server = { pid: NETWORK_PID, tokens: new Map(), maps: new Map() };
    this.pages = Array.from({ length: 4 }, (_, i) => ({
      id: FIRST_PAGE + i,
      rights: PAGE_RIGHTS,
      mac: nonce(),
      owner: pid,
      bytes: new Uint8Array(PAGE)
    }));
    for (const page of this.pages) this.client.tokens.set(page.id, page);
    this.events = [];
    this.onDatagram = onDatagram;
    this.onReady = onReady;
    this.active = true;
    this.peer = 0;
    this.port = 0;
    this.signals = 0;
  }
  trap(actor, nr, a = 0, b = 0, c = 0, d = 0) {
    if (!this.active) return -1;
    if (actor !== this.client && actor !== this.server) return -1;
    const peer = actor === this.client ? this.server : this.client;
    const v = (ptr) => authenticated(actor, ptr);
    switch (nr) {
      case 503: {
        // Data pages are NET, EventTx notifications are PID (abi/src/cap.rs).
        const token = v(b);
        if (
          !token ||
          token.owner !== actor.pid ||
          !(token.rights & 64) ||
          a !== peer.pid ||
          c !== (token.bytes ? NET_DOMAIN : PID_DOMAIN)
        )
          return -1;
        peer.tokens.set(token.id, token);
        return 0;
      }
      case 504: {
        const page = v(b);
        if (a !== 0 || !page?.bytes || d !== 3) return -1;
        const index = page.id - FIRST_PAGE;
        const ptr = actor.api.browser_net_page_address(index) >>> 0;
        if (!ptr || ptr !== c >>> 0 || ptr % PAGE || !memory(actor, ptr, PAGE))
          return -14;
        if (!actor.maps.has(index)) {
          new Uint8Array(actor.api.memory.buffer, ptr, PAGE).set(page.bytes);
          actor.maps.set(index, ptr);
        }
        return 0;
      }
      case 572: {
        const view = memory(actor, a, 16);
        const target = d || actor.pid;
        const limit = actor === this.client ? 2 : 1;
        if (!a || !view) return -14;
        if (
          // No Root in this private pair. Reserve the sole server event for
          // the request doorbell once the client maps its four pages.
          (actor === this.server && this.client.maps.size !== 4) ||
          target !== actor.pid ||
          b <= 0 ||
          c <= 0 ||
          this.events.filter((e) => e.owner === actor.pid).length >= limit
        )
          return -1;
        const event = {
          id: (0xd0000000 + this.events.length + 1) >>> 0,
          rights: EVENT_RIGHTS,
          // Stable for this event, renewed even if a later slot reuses its ID.
          incarnation: nonce(),
          epoch: nonce(),
          mac: nonce(),
          owner: actor.pid,
          target,
          rate: b,
          burst: c,
          credits: c,
          tick: this.tick(),
          signals: 0n,
          suppressed: 0n,
          coalesced: 0n,
          pending: false
        };
        this.events.push(event);
        actor.tokens.set(event.id, event);
        writeToken(view, 0, event);
        return 0;
      }
      case 573: {
        const e = v(a);
        if (!e || e.bytes || !(e.rights & 2)) return -1;
        e.signals++;
        this.refill(e);
        if (e.credits) {
          e.credits--;
          e.pending = false;
        } else {
          e.pending = true;
          e.suppressed++;
        }
        this.signals++;
        return 0;
      }
      case 574: {
        if (!a || b < 72 || d !== 0) return -22;
        const e = this.events.find(
          (e) => (e.id & 0xfffffff) === c >>> 0 && actor.tokens.has(e.id)
        );
        const out = memory(actor, a, 72);
        if (!out) return -14;
        if (!e) return -1;
        writeStats(out, e);
        return 0;
      }
      case 644: {
        // SYS_EXO_EVENTTX_OBSERVE_V1, abi/src/eventtx.rs. An event ID
        // alone never authorizes an observation. Only an exact holder can
        // receive the owner's identity and the counters for this event.
        if (c !== 0) return -22;
        const request = memory(actor, a, 24);
        const reply = memory(actor, b, 112);
        if (!a || !b || !request || !reply) return -14;
        if (
          request.getUint16(0, true) !== 1 ||
          request.getUint16(2, true) !== 24 ||
          request.getUint32(4, true) !== 0
        )
          return -22;
        const e = v(request.byteOffset + 8);
        if (!e || e.bytes || !(e.rights & 1)) return -1;
        reply.setUint16(0, 1, true);
        reply.setUint16(2, 112, true);
        reply.setUint32(4, 0, true);
        writeToken(reply, 8, e);
        reply.setBigUint64(24, e.incarnation, true);
        reply.setBigUint64(32, e.epoch, true);
        writeStats(new DataView(reply.buffer, reply.byteOffset + 40, 72), e);
        return 0;
      }
      case 39:
        return actor.pid;
      default:
        return -38;
    }
  }
  tick() {
    return Math.floor(performance.now() / 10);
  }
  refill(event) {
    const tick = this.tick();
    event.credits = Math.min(
      event.burst,
      event.credits + (tick - event.tick) * event.rate
    );
    event.tick = tick;
  }
  save(actor) {
    for (const [index, ptr] of actor.maps)
      this.pages[index].bytes.set(
        new Uint8Array(actor.api.memory.buffer, ptr, PAGE)
      );
  }
  restore(actor) {
    for (const [index, ptr] of actor.maps)
      new Uint8Array(actor.api.memory.buffer, ptr, PAGE).set(
        this.pages[index].bytes
      );
  }
  async open(app, module) {
    this.client.api = app;
    const trap = (...args) => this.trap(this.server, ...args);
    this.server.api = (
      await WebAssembly.instantiate(module, {
        kagiroi: {
          syscall: trap,
          kernel_syscall: trap,
          monotonic_ticks: () => BigInt(Math.floor(performance.now() * 1e6))
        }
      })
    ).exports;
    const ptr = boot(this.client, this.pages);
    if (!app.browser_delegate_net_slot(ptr))
      throw Error('NetworkOS へのページ再委譲が拒否されました。');
    if (
      !this.server.api.socket_slot_open(boot(this.server, this.pages)) ||
      this.server.maps.size !== 4
    )
      throw Error('NetworkOS が通信リングを開けません。');
    this.save(this.server);
    return ptr;
  }
  step() {
    if (!this.active || this.client.maps.size !== 4)
      throw Error('通信ページを利用できません。');
    const s = this.server.api;
    for (const event of this.events) {
      this.refill(event);
      if (event.pending && event.credits) {
        event.pending = false;
        event.credits--;
        event.coalesced++;
      }
    }
    this.save(this.client);
    this.restore(this.server);
    const port = s.socket_slot_step(this.client.pid);
    this.save(this.server);
    this.restore(this.client);
    if (port === -11) return true; // Recv has completed with EAGAIN. A datagram or a timer can resume the client.
    if (port < 0) throw Error('NetworkOS が通信リングを拒否しました。');
    if (port && !this.port) {
      this.port = port;
      this.onReady({
        port,
        pages: this.client.maps.size,
        delegated: this.server.maps.size
      });
    }
    if (this.peer && s.udp_readable(this.peer) > 0) {
      const n = s.udp_recv(this.peer, s.udp_capacity());
      if (n < 0 || s.udp_source_port() !== this.port)
        throw Error('通信相手が一致しません。');
      const bytes = new Uint8Array(s.memory.buffer, s.udp_buffer(), n).slice();
      s.udp_close(this.peer);
      this.peer = 0;
      this.onDatagram(bytes, this.signals);
    }
  }
  send(bytes, sourcePort = 0) {
    const s = this.server.api;
    if (
      !this.active ||
      !this.port ||
      this.peer ||
      !(bytes instanceof Uint8Array) ||
      bytes.length > s.udp_capacity() ||
      !Number.isInteger(sourcePort) ||
      sourcePort < 0 ||
      sourcePort > 65535
    )
      return false;
    const peer = s.udp_bind(sourcePort);
    if (peer <= 0) return false;
    this.peer = peer;
    new Uint8Array(s.memory.buffer, s.udp_buffer(), bytes.length).set(bytes);
    const delivered = s.udp_send(this.peer, this.port, bytes.length) > 0;
    if (delivered) this.resume?.();
    else {
      s.udp_close(this.peer);
      this.peer = 0;
    }
    return delivered;
  }
  async handoff() {
    if (!this.step()) return;
    await new Promise((resolve) => {
      const wake = () => {
        clearTimeout(timer);
        this.resume = null;
        resolve();
      };
      const timer = setTimeout(wake, 1000);
      this.resume = wake;
    });
  }
  close() {
    this.resume?.();
    this.active = false;
    for (const actor of [this.client, this.server]) {
      actor.tokens.clear();
      actor.maps.clear();
    }
    for (const p of this.pages) p.bytes.fill(0);
    this.events.length = 0;
  }
}

// Binaryen saves only the Wasm frames that reach the platform wait import.
// Yield to browser messages with both guest stacks stopped at a handoff.
export function resumableWait(app, handoff, timesliceMs) {
  const capacity = 65536,
    area = app.browser_map_shared(capacity) >>> 0;
  if (!area || area + capacity > app.memory.buffer.byteLength)
    throw Error('待機スタックを確保できません。');
  const bounds = new DataView(app.memory.buffer, area, 8);
  bounds.setUint32(0, area + 8, true);
  bounds.setUint32(4, area + capacity, true);
  return {
    wait() {
      if (app.asyncify_get_state() === 2) {
        app.asyncify_stop_rewind();
        return;
      }
      app.asyncify_start_unwind(area);
    },
    async run(ptr) {
      for (;;) {
        app._start(ptr);
        if (app.asyncify_get_state() !== 1)
          throw Error('通信アプリが待機状態を維持できません。');
        app.asyncify_stop_unwind();
        await handoff();
        await new Promise((resolve) => setTimeout(resolve, timesliceMs));
        app.asyncify_start_rewind(area);
      }
    }
  };
}
