// Device and Worker bindings for the Wasm kernel's execution domains.
import { loadUpdate } from './city/updater.mjs';

export function verifiedModule(url, record) {
  return loadUpdate(url, record);
}

const pending = new WeakMap();

export async function bootKernel(record, localHandoff = false) {
  const module = await verifiedModule('./kernel.wasm', record);
  let { exports: k } = await WebAssembly.instantiate(module);
  if (!k.kernel_entry(...crypto.getRandomValues(new BigUint64Array(4))))
    throw Error('カーネルを起動できません。');
  const handle = {
    // One boot of the kernel in this page; it names the run in records.
    boot: crypto.randomUUID(),
    // What the first execution unit, OrchestratorOS, calls on the kernel
    // directly: it takes the hand-over and asks for every other unit.
    get supervisorImports() { return kernelImports(k); },
    domainCount: () => k.units_live() >>> 0,
    linearBytes: () => k.memory.buffer.byteLength,
    // The page's handle on a unit the kernel created for OrchestratorOS.
    // The page creates none and chooses no rights.
    adopt(pid) {
      const token = k.domain_grant(pid);
      if (!token) throw Error('実行単位を確認できません。');
      return {
        pid,
        token,
        accepts: (mask, supplied) =>
          Boolean(k.domain_authorized(pid, mask, supplied)),
        permits: (mask) => Boolean(k.domain_authorized(pid, mask, token)),
        // The notification capability the kernel bound for this unit, as
        // its start-up information: the resource is the kernel's, the MAC
        // is the one OrchestratorOS was given for it.
        notifyCapability(mac) {
          const id = k.notify_resource(pid) >>> 0;
          return mac && id ? { id, rights: 2, mac } : null;
        },
        // The kernel's verdict on a notification this domain presents:
        // zero when it was recorded for the receiver, else a negative errno.
        signal: (id, rights, mac) => k.notify_signal(pid, id, rights, mac),
        // What was recorded for this domain as a receiver since it last looked.
        take: () => k.notify_take(pid) >>> 0,
        accepted: () => k.notify_accepted(pid) >>> 0,
        retire(outcome = 256) {
          if (!k.domain_complete(pid, outcome)) return false;
          return k.domain_reap(pid) === outcome;
        },
        // After the outcome was taken once, the kernel has none to give.
        reapAgain: () => k.domain_reap(pid)
      };
    }
  };
  if (localHandoff) pending.set(handle, {module, kernel:k, publish: next => { k = next; }});
  return handle;
}

function kernelImports(k) {
  return Object.freeze({
    first_unit: k.first_unit,
    first_unit_root: k.first_unit_root,
    handover_take: k.handover_take,
    unit_create: k.unit_create,
    domain_grant: k.domain_grant,
    units_live: k.units_live,
    notify_bind: k.notify_bind
  });
}

export async function bindLocalRuntime(handle, supervisor, compiled, variant, research = null) {
  const initial = pending.get(handle);
  if (!initial) throw Error('稼働中の交代試験が指定されていません。');
  pending.delete(handle);
  const { bindRuntime } = await import('./runtime-pair.mjs');
  async function pair(version) {
    const next = await WebAssembly.instantiate(version?.kernel ?? initial.module);
    const linked = await WebAssembly.instantiate(version?.supervisor ?? compiled, {kagiroi_kernel:kernelImports(next.exports)});
    return {kernel:next.exports, supervisor:linked.exports};
  }
  const bound = bindRuntime({kernel:initial.kernel, supervisor}, () => pair(variant),
    initial.publish, variant?.identities, {boot:handle.boot, prepare:() => pair(null),research:!!research});
  if (!research) return bound;
  const {advance,handoff,...runtime} = bound;
  const {createCompiler} = await import('./compiler/controller.mjs');
  const stage = async source => {
    const [kernel,supervisor] = await Promise.all(
      [source.kernel,source.orchestrator].map(bytes=>WebAssembly.compile(bytes)));
    return pair({kernel,supervisor});
  };
  const compiler = createCompiler(research,runtime,{
    async install(generation,candidate,parent,ids,proceed,commit) {
      const [next,spare] = await Promise.all([stage(candidate),stage(parent)]);
      const start = performance.now();
      proceed();
      const result = await advance(generation,next,spare,ids,commit);
      return performance.now()-start;
    }
  });
  return {...runtime,compiler};
}

export function nativeConsole(
  kernel,
  programs,
  print,
  status,
  observe,
  wayland,
  network,
  launcher,
  firstWindow
) {
  // The manifest is immutable for this boot. Keep compiled code, never
  // an instance, PID, grant, Worker or writable memory, across launches.
  const compiled = new Map();
  async function load(name) {
    if (name === firstWindow?.name) return firstWindow.module;
    const record = programs[name];
    const key = name + ':' + record.integrity;
    let promise = compiled.get(key);
    if (promise) compiled.delete(key);
    else {
      promise = verifiedModule('./system/' + name + '.wasm', record);
      promise.catch(() => { if (compiled.get(key) === promise) compiled.delete(key); });
    }
    compiled.set(key, promise);
    if (compiled.size > 8) compiled.delete(compiled.keys().next().value);
    return promise;
  }
  let foreground = null;
  let networkApp = null;
  // The launcher's own execution unit: notifications of the apps it
  // started are recorded for it, and it looks at their pages again.
  const parent = kernel.adopt(launcher.unit());
  const ipcRecord = (run) => {
    if (!run.ipc) return;
    const pid = run.domain.pid;
    launcher.record({
      schema: 'kagiroi.proc_ipc_run.v1',
      role: 'diagnostic_fallback',
      acceptance_eligible: false,
      release_proof: false,
      generation: new URL('./', import.meta.url).pathname.split('/').at(-2),
      boot: kernel.boot,
      app: run.name,
      pid,
      slot: pid & 0xfff,
      pid_generation: (pid >>> 12) & 0xffff,
      receiver_pid: parent.pid,
      request: '0x' + BigInt.asUintN(64, run.ipc.request).toString(16).padStart(16, '0'),
      signals: run.ipc.signals,
      kernel_accepted: run.ipc.accepted,
      kernel_refused: run.ipc.refused,
      receiver_acknowledged: run.ipc.acknowledged,
      receiver_adopted: launcher.adopted(pid),
      // What the app's own kernel call returned, each time one returned.
      app_returns: [...run.ipc.returned],
      reply: run.ipc.reply,
      exit: run.ipc.exit
    });
  };
  // One notification: the kernel decides whether it reaches the parent, the
  // parent takes it up and looks at the sender's page again, and only then
  // does the sender's kernel call return. The verdict is addressed to the run
  // and the call that the notification named: the Worker resumes a call only
  // on its own, so a verdict on another run's notification resumes nothing.
  async function notified(run, data) {
    const ipc = run.ipc;
    ipc.signals++;
    const errno = run.domain.signal(data.id >>> 0, data.rights >>> 0, BigInt.asUintN(64, data.mac));
    if (errno) ipc.refused++;
    else {
      ipc.accepted++;
      const taken = parent.take();
      ipc.acknowledged += taken;
      if (taken) {
        const page = await new Promise((resolve) => {
          ipc.page = resolve;
          run.worker.postMessage({ type: 'ipc-page' });
        });
        ipc.page = null;
        if (!active(run)) return;
        if (page && launcher.recheck(run.domain.pid, page)) {
          ipc.reply = new TextDecoder().decode(launcher.adoptedReply(run.domain.pid));
          if (run === foreground) run.write('IPC 応答 · ' + ipc.reply + '\n');
        }
      }
    }
    if (!active(run)) return;
    ipcRecord(run);
    run.worker.postMessage({ type: 'verdict', pid: data.pid, callIndex: data.callIndex, call: data.call, errno });
  }
  const active = run => foreground === run || networkApp === run;
  function finish(run, message, outcome = 256) {
    if (!active(run)) return;
    const visible = foreground === run;
    if (visible) foreground = null;
    if (networkApp === run) networkApp = null;
    clearTimeout(run.deadline);
    run.signal?.removeEventListener('abort', run.abort);
    clearTimeout(run.pending?.timer);
    run.pending?.reject(Error('通信結果は未確認です。送信済みの要求は再送しません。'));
    if (run.network) network.status(false, run.name, run.port, run.domain.pid);
    run.worker?.terminate();
    run.ipc?.page?.(null);
    const reaped = run.domain.retire(outcome);
    const completionCode = reaped ? outcome : 256;
    launcher.ended(run.domain.pid, completionCode);
    if (run.ipc) {
      // The outcome was taken once; a second take finds none (-ENOENT).
      run.ipc.exit = { code: outcome, reaped, reaped_again: run.domain.reapAgain() };
      ipcRecord(run);
      launcher.forget(run.domain.pid);
    }
    run.resolve?.(completionCode);
    if (run.started) observe(run.domain.pid, false);
    if (visible) status(reaped ? message : 'プロセスの回収を確認できません。', false);
  }
  function refreshIdleDeadline(run) {
    clearTimeout(run.deadline);
    run.deadline = setTimeout(
      () => finish(run, '通信の待機時間が終了しました。'),
      300000
    );
  }
  return {
    idle() { return !foreground && !networkApp; },
    running() { return Boolean(foreground); },
    stop() {
      if (foreground) finish(foreground, '停止しました。');
    },
    backgroundNetwork() {
      if (!networkApp?.port || foreground !== networkApp) return false;
      foreground = null;
      status('実行待ち', false);
      return true;
    },
    stopNetwork() {
      if (networkApp) finish(networkApp, '通信アプリを停止しました。');
    },
    stopAll() {
      if (foreground) finish(foreground, '停止しました。');
      if (networkApp) finish(networkApp, '通信アプリを停止しました。');
    },
    // The desktop has stopped: the launcher's own domain ends with it.
    close() {
      this.stopAll();
      compiled.clear();
      parent.retire();
    },
    send(bytes, sourcePort = 0, expectedPid) {
      const run = networkApp;
      if (
        !run?.port ||
        (expectedPid !== undefined && run.domain.pid !== expectedPid) ||
        run.pending ||
        !network.permits() ||
        !run.domain.permits(8) ||
        !(bytes instanceof Uint8Array) ||
        bytes.length > 960
      )
        return Promise.reject(Error('通信口を利用できません。'));
      return new Promise((resolve, reject) => {
        const request = run.lastDatagram + 1;
        if (!Number.isSafeInteger(request)) throw Error('通信要求の上限です。');
        refreshIdleDeadline(run);
        const timer = setTimeout(
          () => finish(run, '通信相手の応答がタイムアウトしました。'),
          10000
        );
        run.pending = { request, resolve, reject, timer };
        try {
          run.worker.postMessage({
            type: 'datagram', request,
            networkToken: run.domain.token,
            bytes, sourcePort
          });
          run.lastDatagram = request;
        } catch (error) {
          clearTimeout(timer);
          run.pending = null;
          reject(error);
        }
      });
    },
    list() {
      return Object.keys(programs).sort().map(name =>
        name === foreground?.name || name === networkApp?.name ? name + '  [実行中]' : name);
    },
    async start(name, {write = print, signal} = {}) {
      if (signal?.aborted) throw Error('実行を取り消しました。');
      if (
        foreground ||
        !Object.hasOwn(programs, name) ||
        !/^[a-z][a-z0-9_]+$/.test(name)
      )
        return;
      // What the app may do beyond running is its launch contract, which
      // OrchestratorOS resolves; the kernel issues and checks the rights.
      const grants = launcher.grants(name);
      const needsNetwork = Boolean(grants?.network);
      if (needsNetwork && networkApp) {
        status('通信アプリが動作中です。停止すると別の通信アプリを起動できます。', false);
        return;
      }
      if (needsNetwork && !network?.permits())
        throw Error('NetworkOS の起動を確認できません。');
      // OrchestratorOS has the kernel create the app's unit with the rights
      // of its contract, and bind its notification of the launcher.
      const unit = launcher.spawn(name);
      if (!unit) {
        status('アプリの実行単位を用意できません。', false);
        return;
      }
      const run = {
        name,
        write, signal,
        network: needsNetwork,
        domain: kernel.adopt(unit),
        lastDatagram: 0,
        worker: null,
        deadline: 0
      };
      let mailbox = null;
      if (grants?.notifyParent) {
        const capability = run.domain.notifyCapability(launcher.notifyTake(unit));
        const trace = crypto.getRandomValues(new BigUint64Array(1))[0];
        const nonce = crypto.getRandomValues(new Uint32Array(1))[0] | 1;
        // The parent registers the request before the app that answers it runs.
        const request = capability && launcher.expect(run.domain.pid, trace, nonce);
        if (!request) {
          run.domain.retire();
          status('アプリの通知先を用意できません。', false);
          return;
        }
        mailbox = { ...capability, trace, nonce };
        launcher.reset();
        run.ipc = {
          request, signals: 0, accepted: 0, refused: 0, acknowledged: 0,
          returned: [], reply: null, exit: null, page: null, queue: Promise.resolve()
        };
      }
      const completed = new Promise((resolve) => {
        run.resolve = resolve;
      });
      foreground = run;
      run.abort = () => finish(run, '停止しました。');
      signal?.addEventListener('abort',run.abort,{once:true});
      if (needsNetwork) networkApp = run;
      status('起動中', true);
      try {
        // Stop retires this execution even if the browser is still fetching
        // immutable code. A late compilation must never create its Worker.
        const module = await Promise.race([load(name), completed]);
        if (!active(run)) return completed;
        const worker = new Worker(
          new URL('./native-worker.mjs', import.meta.url),
          { type: 'module' }
        );
        run.worker = worker;
        const decoder = new TextDecoder();
        worker.onmessage = async ({ data }) => {
          if (!active(run) || !run.domain.permits(1)) return;
          if (data.type === 'started' && !run.started) {
            run.started = true;
            observe(run.domain.pid, true);
          } else if (data.type === 'wayland-open' && wayland?.permits()) {
            try {
              wayland.opened();
            } catch (error) {
              finish(run, error.message);
            }
          } else if (data.type === 'frame' && wayland?.permits()) {
            try {
              wayland.present(data.frame, run.domain.pid);
            } catch (error) {
              finish(run, error.message);
            }
          } else if (
            run.network &&
            typeof data.type === 'string' &&
            data.type.startsWith('datagram-') &&
            typeof data.networkToken === 'bigint' &&
            network.permits() &&
            run.domain.accepts(8, data.networkToken)
          ) {
            if (
              data.type === 'datagram-bound' &&
              !run.claiming &&
              !run.port &&
              data.pages === 4 &&
              data.delegated === 4 &&
              data.port > 0 &&
              data.port <= 65535
            ) {
              run.claiming = true;
              try {
                await network.reserve(data.port, run.domain.pid);
              } catch (error) {
                finish(run, error.message);
                return;
              }
              if (!active(run)) return;
              run.port = data.port;
              refreshIdleDeadline(run);
              network.status(true, name, data.port, run.domain.pid);
            } else if (run.pending && data.request === run.pending.request &&
                (data.type === 'datagram-denied' || data.type === 'datagram-reply' &&
                  data.bytes instanceof Uint8Array && data.bytes.length <= 960)) {
              const pending = run.pending;
              run.pending = null;
              clearTimeout(pending.timer);
              if (data.type === 'datagram-reply') pending.resolve(data.bytes);
              else pending.reject(Error('通信要求が拒否されました。'));
            }
          } else if (data.type === 'output') {
            const text = decoder.decode(data.bytes, { stream: true });
            if (run === foreground) run.write(text);
          }
          else if (
            data.type === 'notify' &&
            run.ipc &&
            Number.isInteger(data.id) &&
            Number.isInteger(data.rights) &&
            typeof data.mac === 'bigint' &&
            Number.isInteger(data.pid) &&
            Number.isSafeInteger(data.callIndex) && data.callIndex > 0 &&
            Number.isInteger(data.call)
          ) {
            // Notifications of one app are taken up in the order they came.
            run.ipc.queue = run.ipc.queue
              .then(() => active(run) && notified(run, data))
              .catch((error) => finish(run, error.message));
          } else if (
            data.type === 'notify-returned' &&
            run.ipc &&
            data.pid === run.domain.pid &&
            Number.isInteger(data.errno)
          ) {
            run.ipc.returned.push(data.errno);
          } else if (data.type === 'ipc-page') {
            run.ipc?.page?.(data.bytes instanceof Uint8Array ? data.bytes : null);
          } else if (data.type === 'exit') {
            const exit = () => {
              if (!active(run)) return;
              if (run === foreground) run.write(decoder.decode());
              finish(run, '終了コード ' + data.code, data.code);
            };
            // What the app notified is taken up before its exit is.
            if (run.ipc) run.ipc.queue = run.ipc.queue.then(exit);
            else exit();
          } else if (data.type === 'error') finish(run, data.message);
        };
        worker.onerror = (e) =>
          finish(run, e.message || 'アプリが停止しました。');
        run.deadline = setTimeout(
          () => finish(run, '実行時間の上限で停止しました。'),
          30000
        );
        worker.postMessage({
          module,
          pid: run.domain.pid,
          mailbox,
          network: needsNetwork ? network.module : undefined,
          policy: needsNetwork ? network.policy : undefined,
          networkToken: needsNetwork ? run.domain.token : undefined,
          display: wayland?.permits() ? wayland.module : undefined
        });
        status(name + ' を直接 Wasm で実行中', true);
      } catch (e) {
        finish(run, e.message);
      }
      return completed;
    }
  };
}
