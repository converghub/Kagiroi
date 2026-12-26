// The only source language is a transfer decision and a bounded search
// width. No parser, imports, tables, memory, loops or arbitrary Wasm input.
import { original, validPlan } from './updater-transfer.mjs';

const hex = bytes => Array.from(bytes, b => b.toString(16).padStart(2, '0')).join('');
function leb(n) {
  return n < 128 ? [n] : [128 | (n & 127), ...leb(n >>> 7)];
}
function constant(n) {
  const bytes = leb(n);
  if (bytes.at(-1) & 64) {
    bytes[bytes.length - 1] |= 128;
    bytes.push(0); // signed i32.const requires a clear sign bit
  }
  return [0x41, ...bytes];
}
const block = body => [...leb(body.length), ...body];
const section = (tag, body) => [tag, ...block(body)];

const widths = [1, 2, 4];
function generate(plan, width) {
  if (!validPlan(plan) || !widths.includes(width)) throw Error('生成する更新器の範囲が不正です。');
  const x = [0x20, 0], y = [0x20, 1]; // local.get
  const select = 0x1b, or = 0x72, gt = 0x4b, lt = 0x48;
  // All functions have type (i32, i32) -> i32. The running updater
  // decides which routes to take, what its successor should learn from
  // failures, and how many independent problems to work on concurrently.
  const threshold = [...x, ...constant(plan.rawBelow), gt];
  const route = plan.reuse ? [...threshold, ...y, ...y, ...constant(0), lt, select] : threshold;
  const functions = {
    // x = module size, y = last verified alternative (-1 if unknown)
    route: [...route, ...constant((plan.retry ? 2 : 0) | (plan.reuse ? 4 : 0)), or],
    // x = failed first delivery, y = repeated repairs. A route can only
    // be learned after this generation has actually witnessed its repair.
    repair: plan.retry
      ? [...constant(6), ...constant(2), ...(plan.reuse ? constant(1) : y), select]
      : [...constant(2), ...constant(0), ...x, select],
    // A verified repair identifies a working delivery path. Once a parent
    // has learned to remember routes, repeated successes also suffice.
    // x = successful repairs, y = observed deliveries for this same module.
    measured: !plan.retry ? constant(0) : plan.reuse
      ? [...x, ...y, ...constant(1), gt, or] : x,
    // x = incumbent cost, y = candidate cost, both in microseconds.
    faster: [...x, ...y, gt],
    width: constant(width),
    // x = observed async wait, y = number of independent problems
    widen: [...constant(Math.min(4, width * 2)), ...constant(width),
      ...x, ...y, ...constant(width), gt, 0x71, select]
  };
  const names = Object.keys(functions);
  return Uint8Array.from([
    0, 97, 115, 109, 1, 0, 0, 0,
    ...section(1, [1, 0x60, 2, 0x7f, 0x7f, 1, 0x7f]),
    ...section(3, [names.length, ...names.map(() => 0)]),
    ...section(7, [names.length, ...names.flatMap((name, index) =>
      [...block([...new TextEncoder().encode(name)]), 0, index])]),
    ...section(10, [names.length, ...names.flatMap(name => block([0, ...functions[name], 0x0b]))])
  ]);
}

const fingerprint = async bytes => hex(new Uint8Array(await crypto.subtle.digest('SHA-256', bytes)));

// Letters transfer policy, not parallelism. Recreate the possible programs
// without compiling, instantiating or caching any of them.
export async function matchingWidth(plan, hash) {
  for (const width of widths) {
    if (await fingerprint(generate(plan, width)) === hash) return width;
  }
  return null;
}

function verify(api, plan, width) {
  for (const size of [0, plan.rawBelow, plan.rawBelow + 1, 262145]) {
    for (const prior of [-1, 0, 1]) {
      const expected = plan.reuse && prior !== -1 ? prior : Number(size > plan.rawBelow);
      const flags = expected | (plan.retry ? 2 : 0) | (plan.reuse ? 4 : 0);
      if (api.route(size, prior) !== flags) throw Error('生成した更新器の転送検査に失敗しました。');
    }
  }
  if (api.measured(1, 1) !== Number(plan.retry) || api.measured(0, 2) !== Number(plan.reuse) ||
      api.width() !== width || api.widen(0, 8) !== width || api.widen(1, 8) !== Math.min(4, width * 2) ||
      !api.faster(2, 1) || api.faster(1, 1) || api.repair(1, 0) !== (plan.reuse ? 6 : 2) ||
      api.repair(0, 1) !== (plan.retry ? 6 : 0)) throw Error('後継版の生成検査に失敗しました。');
}

// Only the exact live parent can supply its immutable compiled code.
// Bytes, modules and identity are private to this builder. Neither a
// stored specification nor a previously completed trial is a cache.
const built = new WeakMap();
export async function build(plan = original, width = 1, saved = null, parent = null) {
  // A saved byte string is evidence, never code. Regenerate it locally
  // from the checked data and compare *before* compilation, even on restart.
  const bytes = generate(plan, width);
  const code = hex(bytes);
  const prior = built.get(parent);
  const reuse = prior?.code === code;
  const hash = reuse ? prior.hash : await fingerprint(bytes);
  if (saved && (saved.code !== code || saved.hash !== hash))
    throw Error('保存した更新器が生成結果と一致しません。');
  const module = reuse ? prior.module : await WebAssembly.compile(bytes);
  const api = new WebAssembly.Instance(module).exports;
  verify(api, plan, width);
  const program = { spec: { plan, width, code, hash }, api, reusedCompile: reuse };
  built.set(program, { code, hash, module });
  return program;
}

export function openVersion(version) {
  return version.generation ? build(version.plan, version.width, version) : build();
}

export function derive(parent, samples, diagnosis) {
  const thresholds = [0, ...samples.map(s => s.size).filter(size => size <= 262144)];
  const cost = limit => Math.round(1000 * samples.reduce(
    (sum, s) => sum + (s.size <= limit ? s.raw : s.packed), 0));
  let rawBelow = thresholds.reduce((a, b) => parent.api.faster(cost(a), cost(b)) ? b : a);
  if (diagnosis.verified) {
    // A single success constrains only this module. Keep previous decisions
    // for other sizes whenever possible, including an already correct limit.
    const { size, packed } = diagnosis.verified;
    if (!Number.isInteger(size) || size < 1 || size > 262144 || typeof packed !== 'boolean')
      throw Error('計測した更新の大きさか形式が不正です。');
    const limit = parent.spec.plan.rawBelow;
    rawBelow = packed ? Math.min(limit, size - 1) : Math.max(limit, size);
  }
  const repair = parent.api.repair(Number(diagnosis.failed), Number(diagnosis.repeated));
  const plan = { v: 1, rawBelow, retry: Boolean(repair & 2), reuse: Boolean(repair & 4) };
  const width = parent.api.widen(Number(diagnosis.waited), samples.length);
  return { plan, width };
}
