// Boot peers and locally recompiled descendants must preserve static data,
// allocation and table layout. No checkpoint leaves the page.
// The Rust exports are synchronous. The copies and publication run in one JS
// turn after preparation, with no active Wasm frames or suspended imports.
function copyMemory(from, to) {
  const source = from.memory.buffer;
  const target = to.memory;
  if (target.buffer === source || source.byteLength < target.buffer.byteLength ||
      !(source instanceof ArrayBuffer) || !(target.buffer instanceof ArrayBuffer))
    throw Error('実行領域の配置が一致しません。');
  if (source.byteLength > target.buffer.byteLength)
    target.grow((source.byteLength - target.buffer.byteLength) / 65536);
  new Uint8Array(target.buffer).set(new Uint8Array(source));
  return source.byteLength;
}

function clear(pair) {
  for (const part of [pair.kernel, pair.supervisor])
    new Uint8Array(part.memory.buffer).fill(0);
}

function inspect({kernel, supervisor}) {
  const units = kernel.units_live() >>> 0;
  const launcher = supervisor.launcher_unit() >>> 0;
  if (!launcher || !units || !supervisor.boot_operable() || supervisor.boot_failed())
    throw Error('デスクトップが稼働していません。');
  return { units, launcher };
}

function forward(current, dispatch) {
  const handle = Object.create(null);
  for (const name of Object.keys(current())) {
    if (typeof current()[name] === 'function')
      handle[name] = dispatch ? (...args) => dispatch(name,args) : (...args) => current()[name](...args);
    else Object.defineProperty(handle, name, { get: () => current()[name] });
  }
  return Object.freeze(handle);
}

function allowed(action, expected, generation, standby) {
  if (expected !== generation || (action !== 'replace' && action !== 'restore') ||
      (action === 'restore') !== Boolean(standby))
    throw Error('交代先または現在の世代が一致しません。');
}

// The worker serializes this operation with the same queue as its frame
// or storage transactions. The page never receives the service's memory.
export async function bindService(exports, module) {
  const candidate = (await WebAssembly.instantiate(module)).exports;
  let current = exports, generation = 0;
  const exchange = (action, expected) => {
    allowed(action, expected, generation, current === candidate);
    const next = current === candidate ? exports : candidate;
    const start = performance.now();
    const bytes = copyMemory(current,next);
    new Uint8Array(current.memory.buffer).fill(0);
    current = next;
    generation++;
    return { action, generation, bytes, pauseMs:performance.now()-start,
      role:'diagnostic_fallback', acceptance_eligible:false, release_proof:false };
  };
  return { api:forward(() => current), exchange };
}

// Check the bytes read by appLauncher and bootReport, not just the length.
// A negative length denotes a missing IPC reply. It has no payload.
function output(api, name, length) {
  if (name === 'boot_record' && length > 0)
    return new Uint8Array(api.memory.buffer,api.boot_record_input(),length);
  if (name === 'ipc_adopted_reply' && length > 0)
    return new Uint8Array(api.memory.buffer,api.ipc_page_input(),length);
  return null;
}

function matches(a,b) {
  return a.units === b.units && a.launcher === b.launcher;
}

export function bindRuntime(initial, prepare, publishKernel, identities = null, standby = null) {
  if (identities && !standby) throw Error('交代版には起動版の待機側が必要です。');
  let current = initial;
  let previous = null;
  let generation = 0;
  let busy = false;
  let replica = null, blocked = false, sequence = 0, matched = 0, recovered = 0, lastRecovery = null;
  const flags = {role:'diagnostic_fallback', acceptance_eligible:false, release_proof:false, direct_merge:false};
  const events = new EventTarget();
  const observe = (fn,options) => events.addEventListener('transition',fn,options);
  const announce = receipt => {
    const detail = structuredClone(receipt);
    queueMicrotask(() => events.dispatchEvent(new CustomEvent('transition',{detail})));
  };
  const continuity = () => structuredClone({
    ...flags, schema:'kagiroi.web.runtime_continuity.v1', boot:standby?.boot,
    generation, mirrored:Boolean(replica), blocked, sequence, matched, recovered, lastRecovery
  });
  const ensureReady = () => {
    if (blocked) throw Error('待機側の処理を検証できません。実行を中止しました。');
  };

  // There are no external imports here. Each supervisor talks only to its
  // own kernel. The page still owns one dispatch queue and one set of Workers.
  // Run both private copies through the SAME operation before the page sees
  // its result. Do not replay it on promotion, even if the candidate trapped
  // after consuming a reply. Never copy memory from a failed candidate.
  function invoke(part, name, perform) {
    ensureReady();
    if (!replica) return perform(current[part]);
    const started = performance.now();
    const step = ++sequence;
    let expected, bytes, state;
    try {
      if (step !== matched + recovered + 1 || !Number.isSafeInteger(step))
        throw Error('同期番号が一致しません。');
      expected = perform(replica[part]);
      bytes = output(replica[part],name,expected);
      state = inspect(replica);
    } catch {
      blocked = true;
      clear(replica);
      replica = null;
      announce({...flags,action:'block',generation,sequence:step,part,operation:name,reason:'standby_invalid'});
      ensureReady();
    }
    let reason = null;
    try {
      const actual = perform(current[part]);
      if (!Object.is(actual,expected)) reason = 'result_mismatch';
      else if (bytes) {
        const visible = output(current[part],name,actual);
        if (!bytes.every((value,i) => visible[i] === value)) reason = 'output_mismatch';
      }
      if (!reason && !matches(state,inspect(current))) reason = 'state_mismatch';
    } catch { reason = 'execution_failed'; }
    if (reason) {
      const detected = performance.now();
      const failed = current;
      current = replica;
      replica = previous = null;
      generation++;
      recovered++;
      publishKernel(current.kernel);
      clear(failed);
      lastRecovery = { generation, sequence:step, part, operation:name, reason,
        ...state, compareMs:detected-started, pauseMs:performance.now()-detected };
      announce({...flags,action:'recover',...lastRecovery});
    } else matched++;
    return expected;
  }

  function paired(part) {
    const owner = generation;
    return forward(() => current[part], (name,args) => {
      // The supervisor facade follows the page. A retired set of direct
      // kernel imports must not forward into a different execution.
      if (part === 'kernel' && generation !== owner) throw Error('交代前のカーネルです。');
      return invoke(part,name,api => api[name](...args));
    });
  }

  // Feed launch names and IPC pages from the caller, never by reading
  // candidate memory back into the trusted replica.
  function writeInput(name, bytes) {
    if (!(bytes instanceof Uint8Array) ||
        !(name === 'app_name_input' && bytes.length > 0 && bytes.length <= 64 ||
          name === 'ipc_page_input' && bytes.length === supervisor.ipc_page_size()))
      throw Error('アプリの入力領域が不正です。');
    invoke('supervisor',name,api => {
      const ptr = api[name]();
      new Uint8Array(api.memory.buffer,ptr,bytes.length).set(bytes);
      return ptr;
    });
  }

  // Rebind even a function retained by an app before the exchange. The
  // supervisor itself always imports the matching kernel's Wasm exports.
  const supervisor = paired('supervisor');
  async function exchange(action, expected, staged) {
    ensureReady();
    if (busy) throw Error('交代中です。');
    if (staged) {
      if (expected !== generation || !staged.next || !staged.spare || !staged.variants)
        throw Error('交代先または現在の世代が一致しません。');
    } else allowed(action, expected, generation, previous);
    const variants = structuredClone(staged?.variants ?? identities);
    busy = true;
    try {
      const [next, spare] = staged ? [staged.next,staged.spare] : previous ? [previous,null] : await Promise.all([
        prepare(), standby ? standby.prepare() : null
      ]);
      ensureReady();
      if (generation !== expected) throw Error('準備中に実行世代が変わりました。');
      if (standby && action === 'replace' && !spare) throw Error('待機側を準備できません。');
      const memories = [current, next, replica, spare, staged && previous].filter(Boolean)
        .flatMap(pair => [pair.kernel.memory.buffer, pair.supervisor.memory.buffer]);
      if (new Set(memories).size !== memories.length) throw Error('実行領域が重複しています。');
      const start = performance.now();
      let kernelBytes, supervisorBytes, state;
      let probes = 0;
      try {
        const source = replica ?? current;
        state = inspect(source);
        for (const target of spare ? [spare,next] : [next]) {
          kernelBytes = copyMemory(source.kernel, target.kernel);
          supervisorBytes = copyMemory(source.supervisor, target.supervisor);
          if (!matches(state,inspect(target))) throw Error('実行中のアプリを引き継げません。');
        }
        if (staged) {
          // Both probes are read-only. Run them *before* either owner
          // retires, so a fault cannot promote the wrong backup on a
          // manual return, or during restoration of several generations.
          for (const op of ['boot_operable','boot_failed']) {
            const expected = spare.supervisor[op]();
            if (Boolean(expected) !== (op === 'boot_operable') ||
                !Object.is(expected,next.supervisor[op]()))
              throw Error('交代先の応答が一致しません。');
            probes++;
          }
        }
      } catch (error) {
        clear(next);
        if (spare) clear(spare);
        throw error;
      }
      const retired = current, backup = replica;
      current = next;
      replica = spare;
      generation++;
      sequence += probes;
      matched += probes;
      let receipt;
      try {
        publishKernel(replica ? paired('kernel') : current.kernel);
        receipt = { action, generation, ...state, kernelBytes, supervisorBytes,
          pauseMs:performance.now()-start, sameBinary:staged ? variants.from === variants.to : identities === null,
          variants, continuity:continuity(), ...flags };
        // No task or microtask may see the staged pair before this
        // synchronous selector write. Failure keeps *both* original
        // owners, even if the staged standby was a different ancestor.
        if (staged?.commit) staged.commit(receipt);
      } catch (error) {
        current = retired;
        replica = backup;
        generation--;
        sequence -= probes;
        matched -= probes;
        publishKernel(replica ? paired('kernel') : current.kernel);
        clear(next);
        if (spare) clear(spare);
        throw error;
      }
      previous = action === 'restore' ? null : retired;
      if (backup) clear(backup);
      clear(retired);
      if (staged) receipt.totalMs = performance.now()-start;
      announce(receipt);
      return receipt;
    } finally { busy = false; }
  }
  const handoff = (action, expected)=>exchange(action,expected,null);
  const bound = { supervisor, handoff, writeInput, continuity, observe };
  // The boot adapter retains this method privately. A UI event or a
  // persisted recipe cannot supply a module to the ordinary handoff.
  if (standby?.research) bound.advance = (expected,next,spare,variants,commit)=>
    exchange('advance',expected,{next,spare,variants,commit});
  return bound;
}
