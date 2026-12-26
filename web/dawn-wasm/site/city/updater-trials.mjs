import { unseen } from './updater-pool.mjs';
// The fault shim can withhold a representation, never provide its own bytes.
// Every success is a checked, compiled module from the real deployment.
import { transferSession, original, validPlan } from './updater-transfer.mjs';
import { build, derive, openVersion } from './updater-builder.mjs';

const budget = Object.freeze({
  scope: 'per_attempt', requests: 32, bytes: 4 * 1024 * 1024, ms: 6000, rounds: 2, samples: 6, maxConcurrent: 4
});
const milliseconds = ms => Math.round(ms * 1000) / 1000;
const labels = {
  normal: '正常な配布', interrupted: '最初の応答が途絶',
  repeatPack: '圧縮版の配布前に3回要求', repeatRaw: '非圧縮版の停止中に3回要求',
  repeat: '同じ版を3回要求', repeatGonePack: '圧縮版の廃止', repeatGoneRaw: '非圧縮版の廃止',
  repeatMoved: '配布中に経路が交代', gateway: 'ゲートウェイの応答期限切れ'
};

function fresh() {
  return { solved: 0, total: 0, totalMs: 0, recoveryMs: 0, bytes: 0, requests: 0,
    interventions: 0, patches: 0, builds: 0, compileHits: 0, changed: 0, reused: 0, corrections: 0, recoveries: 0 };
}

function add(result, row) {
  for (const key of Object.keys(fresh())) result[key] += row[key];
}

function job(name, record, fault) {
  if (!record?.gzip || record.size > 262144) throw Error('比較できる2形式の実行ファイルがありません。');
  // Resolve relative to the package, not the dedicated evaluator worker.
  const url = new URL('../' + name + '.wasm', import.meta.url);
  return { name, url: url.href, record, fault };
}

// Per problem, not per request: both versions pay for diagnosis, experiments,
// building their own successor, and testing it. Bytes are representation bytes
// consumed by the updater, not estimated network traffic.
async function attempt(program, task, report, experiment) {
  const result = fresh();
  const start = performance.now();
  const controller = new AbortController();
  // Start empty for every attempt on every arm. Only a parent and its own
  // generated child can opt in to reuse during this one problem. Faults,
  // route choice, integrity checks, loads and entry checks are replayed.
  const transfer = transferSession();
  let timer;
  const run = async (engine, fault = task.fault) => {
    const { record, url } = task;
    const since = performance.now();
    let first = true, withheld, repairs = 0, delivered = 0, lastPacked;
    const send = async (path, options) => {
      if (++result.requests > budget.requests || controller.signal.aborted)
        throw Error('更新の要求回数が上限に達しました。');
      if (options.method === 'HEAD') {
        return path === withheld?.path ? new Response(null, { status: withheld.status })
          : fetch(path, { ...options, signal: controller.signal });
      }
      const packed = path.endsWith('.pack');
      const status = {
        interrupted: first && 503, repeatPack: packed && 404, repeatRaw: !packed && 503,
        repeatGonePack: packed && 410, repeatGoneRaw: !packed && 410,
        repeatMoved: delivered > 0 && packed === lastPacked && 502, gateway: first && 504
      }[fault];
      first = false;
      if (status) {
        withheld = { path, status };
        throw Object.assign(new TypeError('試験用の配布停止'), { unavailable: true });
      }
      result.bytes += packed ? record.gzip.size : record.size;
      if (result.bytes > budget.bytes) throw Error('更新の転送量が上限に達しました。');
      return fetch(path, { ...options, signal: controller.signal });
    };
    const load = transfer(engine, { send, report,
      observed: packed => { lastPacked = packed; delivered++; },
      recovered: ms => { result.recoveryMs += ms; result.recoveries++; repairs++; } });
    try {
      for (let i = 0; i < (fault.startsWith('repeat') ? 3 : 1); i++) {
        const module = await load(url, record);
        const expected = { kernel: 'kernel_entry', storage: 'open_session', network: 'udp_bind', orchestrator: 'boot' }[task.name] ?? '_start';
        if (!WebAssembly.Module.exports(module).some(entry => entry.kind === 'function' && entry.name === expected))
          throw Error('更新結果に必要な入口がありません。');
      }
      return { solved: true, repairs, delivered, lastPacked, ms: performance.now() - since };
    } catch (error) {
      if (!error.unavailable) throw error; // unrelated failures invalidate the experiment
      return { solved: false, repairs, ms: performance.now() - since };
    }
  };
  try {
    const output = await Promise.race([experiment(program, run, task, report), new Promise((_, reject) => {
      timer = setTimeout(() => { controller.abort(); reject(Error('更新時間の上限です。')); }, budget.ms);
    })]);
    result.solved = Number(output.solved);
    result.child = output.child;
    if (output.child && output.solved) {
      if (output.child === program.spec.hash) result.reused++;
      else result.changed++;
    }
    result.builds = output.builds ?? 0;
    result.compileHits = output.compileHits ?? 0;
    result.corrections = output.corrections ?? 0;
    result.repairs = output.repairs;
  } finally {
    clearTimeout(timer);
    result.totalMs = performance.now() - start;
  }
  if (result.totalMs > budget.ms) throw Error('更新時間の上限です。');
  result.total = 1;
  return result;
}

async function concurrent(program, jobs, action) {
  const width = program.api.width();
  if (width < 1 || width > budget.maxConcurrent) throw Error('更新器の同時処理数が不正です。');
  const results = [];
  let next = 0, error;
  const worker = async () => {
    while (!error && next < jobs.length) {
      const i = next++;
      try { results[i] = await action(jobs[i]); }
      catch (cause) { error = cause; }
    }
  };
  await Promise.all(Array.from({ length: Math.min(width, jobs.length) }, worker));
  if (error) throw error;
  return results;
}

const deliver = (program, run) => run(program);

async function paired(before, after, tasks, report, experiment, base = null) {
  const versions = base ? { base, before, after } : { before, after };
  const sides = Object.keys(versions);
  const fields = init => Object.fromEntries(sides.map(side => [side, init()]));
  const totals = { ...fields(fresh), rounds: [], budget };
  totals.cases = tasks.map(t => ({ name: t.name, fault: labels[t.fault], digest: t.record.integrity,
    budget, ...fields(fresh), attempts: fields(() => []), children: fields(() => []) }));
  // A/B then B/A to expose order effects. On a second evolution, include
  // the ancestor in both orders for a true same-workload three-way result.
  // Do not sum concurrent jobs for end-to-end time. Each attempt starts
  // with an empty, private route table.
  for (const order of [sides, [...sides].reverse()]) {
    const round = { order };
    for (const side of order) {
      const program = versions[side];
      const times = [];
      for (let i = 0; i < budget.samples; i++) {
        const start = performance.now();
        const results = await concurrent(program, tasks, job => attempt(program, job, report, experiment));
        times.push(performance.now() - start);
        results.forEach((result, index) => {
          const row = totals.cases[index];
          add(row[side], result);
          row.attempts[side].push({ solved: result.solved, ms: milliseconds(result.totalMs),
            requests: result.requests, bytes: result.bytes, recoveryMs: milliseconds(result.recoveryMs) });
          if (result.child) row.children[side].push(result.child);
        });
      }
      round[side] = milliseconds(times.reduce((a, b) => a + b, 0));
      round[side + 'Samples'] = times;
    }
    totals.rounds.push(round);
  }
  for (const side of sides) {
    for (const row of totals.cases) {
      const metrics = row[side];
      metrics.solved = Number(metrics.solved === budget.rounds * budget.samples);
      metrics.total = 1;
      add(totals[side], metrics);
    }
    totals[side].totalMs = milliseconds(totals.rounds.reduce((sum, round) => sum + round[side], 0));
  }
  totals.faster = totals.after.solved === totals.after.total &&
    totals.before.solved === totals.before.total && totals.rounds.every(round => round.after < round.before);
  return totals;
}

async function probes() {
  const compressed = await build();
  const raw = await build({ ...original, rawBelow: 262144 });
  return { compressed, raw };
}

// A hidden job supplies no label to the builder. It can observe only the
// current updater's result and the measured costs of both normal transfers.
function reproduce({ compressed, raw }) {
  return async (parent, run, task, report) => {
    const status = await run(parent);
    const samples = [];
    const diagnosis = { failed: !status.solved, repeated: status.repairs > 1, waited: status.ms > 0 };
    if (status.solved && parent.api.measured(status.repairs, status.delivered)) {
      // The last representation actually worked in this fault environment.
      // A fresh, fault-free probe would not give a more applicable answer.
      diagnosis.verified = {size: task.record.size, packed: status.lastPacked};
    } else {
      const packedMs = (await run(compressed, 'normal')).ms;
      const rawMs = (await run(raw, 'normal')).ms;
      samples.push({ size: task.record.size, packed: packedMs, raw: rawMs });
    }
    const next = derive(parent, samples, diagnosis);
    let compileHits = 0;
    const compile = async spec => {
      const start = performance.now();
      const program = await build(spec.plan, spec.width, null, parent);
      if (program.reusedCompile) compileHits++;
      report('compile', performance.now() - start);
      return program;
    };
    let child = await compile(next);
    let result = await run(child);
    let corrections = 0;
    // A newly preferred transfer may itself turn out to be unavailable.
    // Allow both parents a single self-correction within the original budget;
    // count the failed build and require a complete replay of the same job.
    if (!result.solved && !next.plan.retry) {
      child = await compile(derive(child, samples, { ...diagnosis, failed: true }));
      result = await run(child);
      corrections++;
    }
    return { ...result, child: child.spec.hash, builds: 1 + corrections - compileHits, compileHits, corrections };
  };
}

async function measure(active, tasks, modes, progress, report) {
  const stages = { fetch: 0, verify: 0, compile: 0 };
  const record = (stage, ms) => { stages[stage] += ms; report(stage, ms); };
  const samples = await concurrent(active, tasks, async task => {
    progress(task.name + ' ・ 転送と検証を計測');
    const elapsed = { compressed: [], raw: [] };
    const healthy = { ...task, fault: 'normal' };
    for (let round = 0; round < 3; round++) {
      for (const name of round % 2 ? ['raw', 'compressed'] : ['compressed', 'raw']) {
        elapsed[name].push((await attempt(modes[name], healthy, record, deliver)).totalMs);
      }
    }
    const median = series => series.sort((a, b) => a - b)[1];
    return { size: task.record.size, packed: median(elapsed.compressed), raw: median(elapsed.raw) };
  });
  const [step, ms] = Object.entries(stages).sort((a, b) => b[1] - a[1])[0];
  const label = { fetch: '取得', verify: '展開と検証', compile: 'コンパイル' }[step];
  const observations = await concurrent(active, tasks, task => attempt(active, task, report, deliver));
  const diagnosis = {
    failed: observations.some(row => !row.solved),
    repeated: observations.some(row => row.repairs > 1),
    waited: stages.fetch + stages.compile > 0
  };
  let reason = '試験で最も待った工程は' + label + '（計 ' + ms.toFixed(1) + ' ms）';
  if (diagnosis.failed) reason += '。配布停止で更新を完了できません';
  if (diagnosis.repeated) reason += '。同じ取得失敗から繰り返し復旧しています';
  return { ...derive(active, samples, diagnosis), diagnosis, reason, samples };
}

// Time belongs to the machine and to its load. A successor must solve every
// problem; whether it was also quicker is reported, never assumed.
export function complete(row) {
  return row.after.solved === row.after.total && row.delivery.after.solved === row.delivery.after.total;
}

export function improved(row) {
  return complete(row) &&
    (row.faster || row.after.solved > row.before.solved || row.delivery.after.solved > row.delivery.before.solved);
}

export async function train(manifest, state, progress, report, hint) {
  unseen(manifest, state.used);
  if (typeof DecompressionStream !== 'function') throw Error('このブラウザでは圧縮版を比較できません。');
  if (hint !== null && !validPlan(hint)) throw Error('他の街の更新方針が不正です。');
  const active = await openVersion(state.active);
  const repeat = active.api.route(manifest.storage.size, -1) & 1 ? 'repeatPack' : 'repeatRaw';
  const tasks = [job('storage', manifest.storage, repeat), job('network', manifest.network, 'interrupted'),
    job('kernel', manifest.kernel, 'repeat'), job('orchestrator', manifest.orchestrator, 'normal')];
  const modes = await probes();
  const { plan, width, ...observed } = await measure(active, tasks, modes, progress, report);
  const candidates = [], passed = [];
  const tried = new Set([active.spec.hash]);
  // The owner asked for the visitor's plan by name, so it keeps that name even
  // if this city happens to arrive at the same one.
  for (const [source, data] of [['peer', hint], ['local', plan]]) {
    if (!data) continue;
    const next = await build(data, width);
    if (tried.has(next.spec.hash)) continue;
    tried.add(next.spec.hash);
    progress(source === 'peer' ? '隣の街の提案を再検証' : '後継版をビルドして比較');
    const row = await paired(active, next, tasks, report, reproduce(modes));
    row.delivery = await paired(active, next, tasks, report, deliver);
    row.improved = improved(row);
    candidates.push({ source, plan: next.spec.plan, width: next.spec.width, hash: next.spec.hash,
      before: row.before, after: row.after, rounds: row.rounds, faster: row.faster,
      complete: complete(row), improved: row.improved,
      delivery: { before: row.delivery.before, after: row.delivery.after } });
    if (complete(row)) passed.push({ ...next.spec, parent: active.spec.hash, source, ...observed, ...row });
  }
  // Prefer a confirmed improvement, then the shorter time.
  const [proposal = null] = passed.sort((a, b) => b.improved - a.improved || a.after.totalMs - b.after.totalMs);
  return { proposal, training: { ...observed, candidates, budget, parent: active.spec.hash,
    selected: proposal?.hash ?? null, acceptance_eligible: false, release_proof: false } };
}

export function draw(manifest, state) {
  // Selection waits for an approved live switch or restart. Mark digests consumed
  // before running, so even an interrupted holdout is never trained on.
  const pool = unseen(manifest, state.used);
  return ['repeatGonePack', 'repeatGoneRaw', 'repeatMoved', 'gateway'].map(fault => {
    const index = crypto.getRandomValues(new Uint32Array(1))[0] % pool.length;
    return job(...pool.splice(index, 1)[0], fault);
  });
}

export async function evaluate(tasks, state, progress, report) {
  const before = await openVersion(state.previous);
  const after = await openVersion(state.active);
  if (state.active.parent !== before.spec.hash) throw Error('更新器の親世代が一致しません。');
  progress('初めての4課題で後継版を生成 ・ 旧→新、新→旧');
  const ancestor = state.ancestors.at(-1);
  const base = ancestor ? await openVersion(ancestor) : null;
  if (base && state.previous.parent !== base.spec.hash) throw Error('更新器の祖先が一致しません。');
  const row = await paired(before, after, tasks, report, reproduce(await probes()), base);
  if (base) {
    row.evolution = {
      generations: [ancestor.generation, state.previous.generation, state.active.generation],
      hash: [base.spec.hash, before.spec.hash, after.spec.hash],
      totalMs: [row.base.totalMs, row.before.totalMs, row.after.totalMs],
      faster: row.faster && row.base.solved === row.base.total &&
        row.rounds.every(round => round.before < round.base)
    };
  }
  progress('実行ファイルの配布と故障復旧を比較');
  row.delivery = await paired(before, after, tasks, report, deliver);
  return row;
}
