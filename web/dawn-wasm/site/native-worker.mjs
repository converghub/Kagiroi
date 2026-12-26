// The native LinuxCompat library imports one trap on wasm32. The arguments
// refer only to this process's private memory; the parent owns its lifetime.
import { LocalNetworkSlot, resumableWait } from './native-network.mjs';
import { WaylandSocket } from './wayland.mjs';
self.onmessage = async ({
  data: { module, pid, mailbox, display, network, policy, networkToken }
}) => {
  self.onmessage = null;
  let wayland,
    memory,
    exitCode,
    written = 0;
  let app, verdict;
  const exitTrap = {};
  let scheduler, slot;
  // A Worker belongs to one execution. Never re-send an accepted envelope,
  // even after its datagram has completed and the socket slot is free.
  let lastDatagram = 0, inFlight = false;
  if (network)
    slot = new LocalNetworkSlot(
      pid,
      (bytes, signals) => {
        if (!inFlight) return;
        inFlight = false;
        self.postMessage(
          { type: 'datagram-reply', request:lastDatagram, networkToken, bytes, signals },
          [bytes.buffer]
        );
      },
      (binding) =>
        self.postMessage({ type: 'datagram-bound', networkToken, ...binding })
    );

  const valid = (ptr, size) =>
    ptr <= memory.buffer.byteLength && size <= memory.buffer.byteLength - ptr;
  function syscall(nr, a, b, c, d, e, f) {
    a >>>= 0;
    b >>>= 0;
    c >>>= 0;
    if (slot && [503, 504, 572, 573, 574].includes(nr))
      return slot.trap(slot.client, nr, a, b, c, d);
    switch (nr) {
      case 63:
        return a === 0 ? 0 : -9; // Non-interactive apps start with stdin at EOF.
      case 64: {
        if (a !== 1 && a !== 2) return -9;
        if (!valid(b, c)) return -14;
        if (c > 1024 * 1024 - written) return -27;
        written += c;
        const bytes = new Uint8Array(memory.buffer, b, c).slice();
        self.postMessage({ type: 'output', fd: a, bytes }, [bytes.buffer]);
        return c;
      }
      case 93:
      case 94:
        exitCode = a & 255;
        throw exitTrap;
      case 113: {
        if (![0, 1].includes(a)) return -22;
        if (!valid(b, 16)) return -14;
        const time = a === 0 ? Date.now() : performance.now();
        const view = new DataView(memory.buffer, b, 16);
        view.setBigInt64(0, BigInt(Math.floor(time / 1000)), true);
        view.setBigInt64(8, BigInt(Math.floor((time % 1000) * 1e6)), true);
        return 0;
      }
      case 172:
        return pid;
      default:
        return wayland?.syscall(nr, a, b, c, d >>> 0, e >>> 0, f >>> 0) ?? -38;
    }
  }
  try {
    ({ exports: app } = await WebAssembly.instantiate(module, {
      kagiroi: {
        syscall,
        wait: () => {
          if (scheduler) scheduler.wait();
        },

        kernel_syscall: (nr, ...args) => {
          if (slot && [503, 504, 572, 573, 574].includes(nr))
            return slot.trap(slot.client, nr, ...args);
          switch (nr) {
            case 0:
              return syscall(63, ...args);
            case 1:
              return syscall(64, ...args);
            case 39:
              return pid;
            case 573: {
              // The capability is the kernel's to judge, on the supervisor's
              // thread: this call returns its verdict. Nothing is compared
              // or counted here.
              if (!verdict) return -1;
              const ptr = args[0] >>> 0;
              return verdict.call(() => {
                if (!valid(ptr, 16)) return -14;
                const view = new DataView(memory.buffer, ptr, 16);
                return {
                  type: 'notify',
                  id: view.getUint32(0, true),
                  rights: view.getUint32(4, true),
                  mac: view.getBigUint64(8, true)
                };
              });
            }
            case 60:
              return syscall(93, ...args);
            default:
              return -38;
          }
        },
        monotonic_ticks: () => BigInt(Math.floor(performance.now() * 1e6))
      }
    }));
    memory = app.memory;
    if (
      !(memory instanceof WebAssembly.Memory) ||
      typeof app._start !== 'function'
    )
      throw Error('Kagiroi の起動入口を確認できません。');
    if (display) {
      const { exports: service } = await WebAssembly.instantiate(display);
      if (!service.wl_open(pid)) throw Error('Wayland 接続を作成できません。');
      self.postMessage({ type: 'wayland-open' });
      wayland = new WaylandSocket(
        service,
        () => app,
        (frame) =>
          self.postMessage({ type: 'frame', frame }, [frame.rgba.buffer])
      );
    }
    if (mailbox) {
      // The parent chose the request and registered it; this writes it, with
      // the capability the kernel minted, to the app's IPC page.
      app.ipc_request(mailbox.id, mailbox.rights, mailbox.mac, mailbox.trace, mailbox.nonce);
      verdict = kernelVerdict(app, pid, (message) => self.postMessage(message));
      self.onmessage = ({ data }) => {
        if (data.type === 'verdict') verdict.answer(data.pid, data.callIndex, data.call, data.errno);
        else if (data.type === 'ipc-page') {
          // A copy of the whole page, of a range checked against this memory.
          const ptr = app.ipc_page() >>> 0, size = app.ipc_page_size() >>> 0;
          if (!ptr || !size || !valid(ptr, size)) self.postMessage({ type: 'ipc-page' });
          else {
            const bytes = new Uint8Array(memory.buffer, ptr, size).slice();
            self.postMessage({ type: 'ipc-page', bytes }, [bytes.buffer]);
          }
        }
      };
    }
    self.postMessage({ type: 'started' });
    let boot = app.browser_process_bootinfo() >>> 0;
    if (slot) {
      boot = await slot.open(app, network);
      const { exports: plan } = await WebAssembly.instantiate(policy);
      if (plan.wasm_policy_version() !== 1) throw Error('スケジュール規約が一致しません。');
      const slice = plan.process_timeslice_ms(pid);
      if (slice <= 0 || slice > 1000) throw Error('このプロセスの実行計画がありません。');
      scheduler = resumableWait(app, () => slot.handoff(), slice);
      self.onmessage = ({ data }) => {
        if (data.type !== 'datagram' || data.networkToken !== networkToken || inFlight ||
            !Number.isSafeInteger(data.request) || data.request !== lastDatagram + 1)
          return;
        lastDatagram = data.request;
        inFlight = slot.send(data.bytes, data.sourcePort);
        if (!inFlight)
          self.postMessage({ type: 'datagram-denied', request:lastDatagram, networkToken });
      };
    }
    if (!boot || boot & 7 || !valid(boot, 1))
      throw Error('プロセスの起動情報を確認できません。');
    if (scheduler) await scheduler.run(boot);
    else if (verdict) await verdict.run(boot);
    else app._start(boot);
    throw Error('アプリが終了システムコールを使わずに戻りました。');
  } catch (e) {
    slot?.close();
    if (e === exitTrap) self.postMessage({ type: 'exit', code: exitCode });
    else self.postMessage({ type: 'error', message: String(e.message || e) });
  }
};

// An app built to stop at the kernel call (Binaryen asyncify) waits there for
// the verdict that the supervisor's thread decides, and the call returns it.
// The request is sent once: when the saved stack is replayed up to the same
// call, the call returns the answer and sends nothing.
//
// A verdict belongs to one call of one run. The request names both, the run
// by its PID (slot and generation) and the call by a number drawn for it, and
// only a verdict that names both resumes the call. A verdict on anything
// else, such as an earlier run's notification delivered again, is not this
// call's and changes nothing here.
function kernelVerdict(app, pid, send) {
  for (const entry of ['asyncify_get_state', 'asyncify_start_unwind', 'asyncify_stop_unwind',
    'asyncify_start_rewind', 'asyncify_stop_rewind', 'browser_map_shared'])
    if (typeof app[entry] !== 'function') throw Error('このアプリは通知の判定を待てません。');
  const capacity = 16384, area = app.browser_map_shared(capacity) >>> 0;
  if (!area || area + capacity > app.memory.buffer.byteLength)
    throw Error('待機スタックを確保できません。');
  const bounds = new DataView(app.memory.buffer, area, 8);
  bounds.setUint32(0, area + 8, true);
  bounds.setUint32(4, area + capacity, true);
  let asked = 0, callIndex = 0, waiting = null, answered;
  return {
    call(request) {
      if (app.asyncify_get_state() === 2) {
        app.asyncify_stop_rewind();
        // Here the app receives the verdict, once for the call.
        send({ type: 'notify-returned', pid, callIndex, call: asked, errno: answered });
        return answered;
      }
      const message = request();
      if (typeof message === 'number') return message;
      // The ordinal never repeats during the lifetime of this Worker, even
      // when the random call number matches an older notification.
      if (callIndex === Number.MAX_SAFE_INTEGER) throw Error('通知の呼び出し番号を使い切りました。');
      callIndex++;
      let next;
      do next = crypto.getRandomValues(new Uint32Array(1))[0];
      while (!next || next === asked);
      asked = next;
      send({ ...message, pid, callIndex, call: asked });
      app.asyncify_start_unwind(area);
      return 0;
    },
    answer(run, index, call, errno) {
      if (!waiting || run !== pid || index !== callIndex || call !== asked || !Number.isInteger(errno)) return;
      const resume = waiting;
      waiting = null;
      resume(errno);
    },
    async run(ptr) {
      for (;;) {
        app._start(ptr);
        if (app.asyncify_get_state() !== 1)
          throw Error('アプリが終了システムコールを使わずに戻りました。');
        app.asyncify_stop_unwind();
        answered = await new Promise((resolve) => { waiting = resolve; });
        app.asyncify_start_rewind(area);
      }
    }
  };
}
