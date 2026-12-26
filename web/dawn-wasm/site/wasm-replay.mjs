// Only the boot configuration supplies code. It must select deterministic,
// terminating, local functions. Absence of imports alone does not prove this.
// A private instance never escapes, including when a call traps.
const maxCalls = 1024, maxArgs = 16;
const batchFactories = new WeakMap();

// Only the exact, frozen participant can opt in. A JS wrapper may change
// execute or validate, even when it advertises the same code and version.
export function beginWasmBatch(member, state) {
  return batchFactories.get(member)?.(state);
}

function check(ok) {
  if (!ok) throw Error('Wasm の復元記録または呼び出しが不正です。');
}
function array(value, limit) {
  check(Array.isArray(value) && Object.getPrototypeOf(value) === Array.prototype &&
    value.length <= limit && Reflect.ownKeys(value).length === value.length + 1);
  for (let i = 0; i < value.length; i++) {
    const field = Object.getOwnPropertyDescriptor(value, i);
    check(field?.enumerable && Object.hasOwn(field, 'value'));
  }
}
async function hash(bytes) {
  const digest = await crypto.subtle.digest('SHA-256', bytes);
  return Array.from(new Uint8Array(digest), n => n.toString(16).padStart(2, '0')).join('');
}
function encode(n) {
  if (typeof n === 'bigint') {
    check(BigInt.asIntN(64, n) === n);
    return n.toString();
  }
  check(Number.isInteger(n) && !Object.is(n, -0) && n >= -2147483648 && n <= 2147483647);
  return n;
}
function decode(value) {
  if (typeof value === 'string') {
    check(value.length <= 20 && /^-?[0-9]+$/.test(value));
    const n = BigInt(value);
    check(encode(n) === value);
    return n;
  }
  check(typeof value === 'number');
  return encode(value);
}

// The JS call interface silently coerces values and ignores extra arguments.
// Ask the Wasm linker to check the exact type instead. This tiny module only
// imports f, with no code or start section. All lengths fit a single LEB byte.
function checkSignature(fn, params) {
  for (const result of [[0x7f], [0x7e], []]) {
    const type = [1, 0x60, params.length, ...params, result.length, ...result];
    const probe = new WebAssembly.Module(Uint8Array.of(
      0, 97, 115, 109, 1, 0, 0, 0, 1, type.length, ...type, 2, 6, 1, 0, 1, 102, 0, 0));
    try {
      new WebAssembly.Instance(probe, {'':{f:fn}});
      return;
    } catch (error) {
      if (!(error instanceof WebAssembly.LinkError)) throw error;
    }
  }
  throw Error('Wasm の引数または戻り値の型が一致しません。');
}

export async function wasmParticipant(id, bytes, allowed) {
  check(typeof id === 'string' && id !== '__proto__' && /^[a-zA-Z0-9_.-]{1,96}$/.test(id));
  check((bytes instanceof Uint8Array || bytes instanceof ArrayBuffer) && bytes.byteLength <= 16 * 1024 * 1024);
  array(allowed, 128);
  const names = new Set([...allowed].sort());
  check(names.size > 0 && names.size === allowed.length);
  for (const name of names) check(typeof name === 'string' && name.length > 0 && name.length <= 96);
  const source = new Uint8Array(bytes instanceof ArrayBuffer ? bytes.slice(0) : bytes);
  const identity = new TextEncoder().encode(JSON.stringify([id, [...names]]));
  const [module, code, policy] = await Promise.all([WebAssembly.compile(source), hash(source), hash(identity)]);
  check(WebAssembly.Module.imports(module).length === 0);
  const exports = WebAssembly.Module.exports(module);
  for (const name of names) check(exports.some(e => e.name === name && e.kind === 'function'));
  const version = 'wasm-v1-' + code + '-' + policy;
  const signatures = new Map();

  function invoke(api, name, args) {
    check(names.has(name));
    array(args, maxArgs);
    const inputs = args.map(encode);
    const params = args.map(n => typeof n === 'bigint' ? 0x7e : 0x7f);
    const signature = params.join(',');
    if (!signatures.has(name)) {
      checkSignature(api[name], params);
      signatures.set(name, signature);
    }
    check(signatures.get(name) === signature);
    const output = api[name](...args);
    return {output, row:[name, inputs, output === undefined ? null : encode(output)]};
  }

  // The enclosing atomic record binds the entire ordered log to its head.
  // Checking results alone cannot detect a deleted suffix or swapped inputs
  // that happen to produce the same output.
  function replay(state, appending = false) {
    array(state, appending ? maxCalls : maxCalls + 1);
    check(!state.length || (state.length >= 2 && state[0] === version));
    const api = new WebAssembly.Instance(module).exports;
    const next = [version];
    for (let i = 1; i < state.length; i++) {
      const step = state[i];
      array(step, 3);
      check(step.length === 3);
      const [name, inputs, expected] = step;
      array(inputs, maxArgs);
      const {row} = invoke(api, name, inputs.map(decode));
      check(Object.is(row[2], expected));
      next.push(row);
    }
    return {api, next};
  }
  function begin(state) {
    // After each successful append the instance is exactly where replay of
    // the extended log would leave it. A trap may already have changed it,
    // so consume the handle before invoking and restore it only on success.
    let live = replay(state, true);
    const start = live.next.length;
    return {
      append(name, args = []) {
        const run = live;
        live = null;
        check(run && run.next.length <= maxCalls); // includes the version
        const {output, row} = invoke(run.api, name, args);
        run.next.push(row);
        live = run;
        return output;
      },
      finish() {
        check(live && live.next.length > start);
        const {next} = live;
        live = null;
        return next;
      },
    };
  }
  function execute(state, name, args = []) {
    const batch = begin(state);
    const output = batch.append(name, args);
    return {state:batch.finish(), output};
  }
  const member = Object.freeze({id, version, initial:Object.freeze([]), validate(state) { replay(state); return true; }, execute});
  batchFactories.set(member, begin);
  return member;
}
