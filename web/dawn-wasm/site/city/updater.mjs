import { availableModules } from './updater-pool.mjs';
import { signedPlan, offeredVersion, sourceVersion, updateKey as key, verifySource } from './update-links.mjs';
// The only replaceable component is a transfer/repair program. The verifier,
// budgets, loader authority and module inventory stay outside its control.
import { beginUpdate, captureWait } from './timing.mjs';
import { original, transferSession, validPlan } from './updater-transfer.mjs';

const scope = new URL('../', import.meta.url).pathname;
const started = performance.timeOrigin;
// A saved approval is shared across tabs. Evidence of loading this tab's
// kernel with an exact version belongs only to this document.
const checked = new Map();
let booted, current, reconcile, suspended;

function validVersion(version) {
  return Number.isSafeInteger(version?.generation) && version.generation >= 0 &&
    validPlan(version.plan) && [1, 2, 4].includes(version.width);
}

function snapshot() {
  // Recovery, workers and browsers with no usable private/locked storage
  // retain the original boot path. A broken local record grants nothing.
  try {
    if (typeof window === 'undefined' || !navigator.locks?.request ||
        new URLSearchParams(location.search).has('boot')) return null;
    const saved = localStorage.getItem(key);
    if (saved === null) return { revision: 0, serial: 0, active: { generation: 0, plan: original, width: 1 },
      previous: null, ancestors: [], proposal: null, comparison: null, pending: false, used: [], approvedAt: 0, history: [] };
    if (saved.length > 128 * 1024) return null;
    const s = JSON.parse(saved);
    if (!Number.isSafeInteger(s.revision) || s.revision <= 0 || !validVersion(s.active) ||
        !Number.isSafeInteger(s.serial) || s.serial < s.active.generation ||
        (s.previous !== null && !validVersion(s.previous)) ||
        (s.proposal !== null && !validPlan(s.proposal.plan)) ||
        typeof s.pending !== 'boolean' || (s.pending && !s.previous) ||
        (s.evaluating != null && (!s.pending || s.evaluating !== s.active.hash)) ||
        !Array.isArray(s.ancestors) || !s.ancestors.every(validVersion) ||
        !Number.isFinite(s.approvedAt) || !Array.isArray(s.used) || !Array.isArray(s.history)) return null;
    if (Number.isSafeInteger(s.comparison)) {
      // The latest report lives in history. Never restore a broken reference.
      const matches=s.history.filter(row=>row?.generation===s.comparison);
      if (matches.length!==1) return null;
      s.comparison=matches[0];
    }
    return s;
  } catch {
    return null;
  }
}

function required() {
  const value = snapshot();
  if (!value) throw Error('この起動では更新器の設定を保存できません。');
  return value;
}

// Short compare-and-swap, never hold the write lock across fetch or compilation.
async function save(state, guard=null) {
  await navigator.locks.request(key, async () => {
    if (guard) await verifySource(guard);
    if (required().revision !== state.revision)
      throw Error('別の操作で更新器が変わりました。比較結果は反映していません。');
    // Keep the complete timing vectors once, including the failed trials.
    const text = JSON.stringify({ ...state, comparison: state.comparison?.generation ?? null,
      revision: state.revision + 1 });
    if (text.length > 128 * 1024) throw Error('更新の記録が上限に達しました。');
    localStorage.setItem(key, text);
    state.revision++;
  });
  return updateState();
}

function summary({ plan, width }) {
  const method = plan.rawBelow ? plan.rawBelow + ' B 以下は非圧縮' : '圧縮優先';
  return [method, plan.retry && '別形式で再試行', plan.reuse && '復旧経路を記憶', '同時 ' + width + ' 件']
    .filter(Boolean).join(' ・ ');
}

function identity(version) {
  return version?.generation ? JSON.stringify(version) : 'original';
}

function installed(version) {
  return version && checked.get(identity(version));
}

function selected(state) {
  if (!state) return null;
  if (identity(state.active) !== suspended && (installed(state.active) || started > state.approvedAt))
    return state.active;
  return installed(state.previous) ? state.previous : null;
}

// Evaluated in full, but not measurably quicker: only the owner can decide.
function undecided(state) {
  return Boolean(state?.pending && state.comparison);
}

function canActivate(state) {
  return Boolean(state?.pending && !state.evaluating && identity(state.active) !== suspended && !installed(state.active)
    && installed(state.previous) && started <= state.approvedAt);
}

export function updateState(manifest) {
  const state = snapshot();
  const parent=sourceVersion(state);
  const passed=state && !state.pending && state.comparison && !state.comparison.rolledBack
    && state.comparison.generation===state.active.generation && state.comparison.hash===state.active.hash;
  const running = installed(state?.active);
  const restoreFailed = Boolean(state && identity(state.active) === suspended);
  return {
    remaining: manifest && state ? availableModules(manifest,state.used).length : null,
    available: Boolean(state), generation: state?.active.generation ?? 0,
    active: summary(state?.active ?? { plan: original, width: 1 }),
    training: state?.training ?? null, proposal: state?.proposal ?? null, comparison: state?.comparison ?? null,
    needsRestart: Boolean(state && (state.pending || booted) && !running && !restoreFailed),
    restoreFailed,
    canActivate: canActivate(state), canCompare: Boolean(state?.pending && running && !undecided(state)),
    undecided: undecided(state),
    runningGeneration: selected(state)?.generation ?? 0, activation: running?.activation ?? null,
    canRollback: Boolean(state?.previous), history: state?.history ?? [],
    lastRollback: state?.lastRollback ?? null,
    from: parent?.from ?? null, inheritedAt: parent?.generation ?? null,
    hint: passed && !restoreFailed ? state.active.plan : null
  };
}

function routes(version) {
  const id = identity(version);
  const prefix = key + ':route:' + (version.approvalId ?? version.generation) + ':';
  return {
    get(digest) {
      try {
        const value = localStorage.getItem(prefix + digest);
        if (value === 'pack' || value === 'raw') return value === 'pack';
      } catch { /* A missing route is safe: the program still verifies both forms. */ }
    },
    set(digest, packed) {
      if (identity(snapshot()?.active) !== id || suspended === id) return;
      try {
        localStorage.setItem(prefix + digest, packed ? 'pack' : 'raw');
      } catch { /* A routing hint is optional. */ }
    }
  };
}

async function install(version, report) {
  let program = null;
  if (version?.generation) {
    const { openVersion } = await import('./updater-builder.mjs');
    const start = performance.now();
    program = await openVersion(version);
    report('compile', performance.now() - start);
  }
  const bind = transferSession();
  const hints = program ? routes(version) : new Map();
  return (url, record, observe, signal) => bind(program, {
    report: observe, routes: hints, send: (path, options) => fetch(path, { ...options, signal })
  })(url, record);
}

function prepare(version, report) {
  return { id: identity(version), loading: install(version, report), inFlight: 0 };
}

// A killed tab cannot run a finally block. The challenge reservation and
// browser's trial lock distinguish an abandoned comparison from one another
// tab still owns. Keep used digests consumed even when restoring the parent.
async function interruptedTrial() {
  if (!snapshot()?.evaluating) return;
  await navigator.locks.request(key + ':trial', { ifAvailable:true }, async lease=>{
    const state=snapshot();
    if (lease && state?.pending && state.evaluating===state.active.hash)
      await restore(state,'比較の途中で起動が終了したため');
  });
}

export async function loadUpdate(url, record) {
  const kernel = url === './kernel.wasm' && !booted ? structuredClone(record) : null;
  const report = captureWait();
  if (snapshot()?.evaluating) {
    reconcile ??= interruptedTrial().finally(() => { reconcile = null; });
    await reconcile;
  }
  let state = snapshot();
  if (state?.pending && selected(state) === state.active && offeredVersion(state.active)) {
    // A withdrawal may already be on disk when an interrupted tab restarts.
    // Never execute an untested imported choice against an obsolete receipt.
    try {
      await verifySource(state.active);
      if (snapshot()?.revision!==state.revision) state=null;
    }
    catch {
      try {
        await restore(state,'起動時に提案元の便りを照合できませんでした');
        state=snapshot();
        if (state?.pending) state=null;
      }
      catch { state=null; }
    }
  }
  const version = selected(state);
  if (identity(version) !== current?.id) current = prepare(version, report);
  // Pin the exact loader for this request. A switch neither cancels nor
  // repeats it, and a late error cannot revoke a successor's approval.
  const owner = current;
  owner.inFlight++;
  try {
    const load = await owner.loading;
    const module = await load(url, kernel ?? record, report);
    if (kernel && !booted) {
      booted = kernel;
      checked.set(owner.id, { activation: null });
    }
    return module;
  } catch (error) {
    // Revoke a failed policy, but never turn an integrity failure into a pass.
    const latest = snapshot();
    if (version?.generation && owner === current && latest?.previous && identity(latest.active) === owner.id) {
      try { await restore(latest, '実行ファイルの読み込み失敗'); } catch { /* retain original error */ }
    }
    throw error;
  } finally {
    owner.inFlight--;
  }
}

function checkBoot(state, manifest) {
  if (!installed(state.active) || booted.integrity !== manifest.kernel.integrity)
    throw Error('この更新器で起動したKagiroiに切り替えてください。');
}

// Serialize the experiments themselves across tabs so they cannot issue
// overlapping challenges. Owner revocation keeps its separate write lock.
function experiment(work) {
  required();
  return navigator.locks.request(key + ':trial', { ifAvailable: true }, lease => {
    if (!lease) throw Error('更新器の試験はすでに実行中です。');
    return work();
  });
}

async function runTrial(operation, input, state, progress, report, hint) {
  const versions = { active: state.active, previous: state.previous, ancestors: state.ancestors, used: state.used };
  // Keep the same pure evaluator callable in Node's isolated unit tests.
  if (typeof Worker !== 'function') {
    const { train, evaluate } = await import('./updater-trials.mjs');
    return operation === 'train' ? train(input, versions, progress, report, hint) :
      evaluate(input, versions, progress, report);
  }
  const worker = new Worker(new URL('./updater-worker.mjs', import.meta.url), { type: 'module' });
  let timer;
  try {
    return await new Promise((resolve, reject) => {
      timer = setTimeout(() => reject(Error('更新器の試験が制限時間を超えました。')), 120000);
      worker.onerror = () => reject(Error('更新器の試験を開始できません。'));
      worker.onmessageerror = () => reject(Error('更新器の試験記録を読めません。'));
      worker.onmessage = ({ data }) => {
        try {
          if (data.text) return progress(data.text);
          for (const [stage, ms] of data.waits) report(stage, ms);
          if (data.error) reject(Error(data.error));
          else resolve(data.result);
        } catch (error) { reject(error); }
      };
      worker.postMessage({ operation, input, state: versions, hint });
    });
  } finally {
    clearTimeout(timer);
    worker.terminate();
  }
}

export async function trainUpdate(manifest, progress = () => {}, link = null) {
  const copied=link===null?null:structuredClone(link);
  return experiment(() => propose(manifest, progress, copied));
}

async function propose(manifest, progress, link) {
  const state = required();
  if (state.pending) throw Error('承認した更新器の評価がまだ終わっていません。');
  checkBoot(state, manifest);
  const hint=link===null?null:await signedPlan(link);
  const start = performance.now();
  const { proposal, training } = await runTrial('train', manifest, state, progress, beginUpdate('training'), hint);
  state.training = { ...training, from:link, executor: typeof Worker === 'function' ? 'worker' : 'inline', totalMs: performance.now() - start };
  if (proposal) proposal.summary = summary(proposal);
  if (proposal?.source==='peer') proposal.from=link;
  state.proposal = proposal;
  return save(state,link && {source:'peer',from:link,plan:hint});
}

// The trial recommends one version. The owner may take the other one, if that
// also solved every problem. It is approved and evaluated in the same way.
export async function chooseUpdate() {
  const state = required(), { training, proposal } = state;
  const other = training?.candidates?.find(c => c.complete && c.hash !== proposal?.hash);
  if (!proposal || state.pending || !other) throw Error('替えられる候補がありません。');
  const { build } = await import('./updater-builder.mjs');
  const { spec } = await build(other.plan, other.width);
  if (spec.hash !== other.hash) throw Error('試験した候補の世代が一致しません。');
  const { parent, reason, diagnosis, samples, from } = training;
  state.proposal = { ...other, ...spec, parent, reason, diagnosis, samples, summary: summary(other),
    ...(other.source === 'peer' ? { from } : {}) };
  training.selected = other.hash;
  return save(state, state.proposal);
}

export async function approveUpdate() {
  const state = required();
  if (!state.proposal || state.pending) throw Error('試験に合格した候補がありません。');
  const { build, openVersion } = await import('./updater-builder.mjs');
  const { complete } = await import('./updater-trials.mjs');
  const candidate = state.proposal;
  const active = await openVersion(state.active);
  const tried=state.training?.candidates?.find(c=>c.hash===candidate.hash);
  if (candidate.parent !== active.spec.hash || candidate.hash !== state.training?.selected || !complete(candidate)
      || !tried?.complete || tried.source!==candidate.source || !['peer','local'].includes(candidate.source)
      || (candidate.source==='peer' && JSON.stringify(candidate.from)!==JSON.stringify(state.training.from)))
    throw Error('試験した候補の世代が一致しません。');
  const next = await build(candidate.plan, candidate.width, candidate);
  if (state.previous) state.ancestors.push(state.previous);
  state.previous = state.active;
  state.active = { ...next.spec, generation: ++state.serial, approvalId: crypto.randomUUID(), parent: candidate.parent,
    reason: candidate.reason, source: candidate.source, from: candidate.from ?? null,
    effect_class: 'web_module_delivery', authorization_mode: 'explicit_owner_approval',
    scope, evidence_root: key, rollback_posture: 'restore_previous_on_failure' };
  state.approvedAt = performance.timeOrigin + performance.now();
  state.proposal = null;
  state.pending = true;
  state.comparison = null;
  return save(state,state.active);
}

// Exercise the new loader with the exact kernel record captured at boot.
// Compilation checks the delivery path without instantiating another kernel,
// running application code or exposing any of the held-out modules.
export function activateUpdate(manifest) {
  return experiment(async () => {
    const state = required();
    if (!canActivate(state) || booted.integrity !== manifest.kernel.integrity)
      throw Error('この起動で切り替えられる承認済みの更新器がありません。');
    const active = state.active;
    const report = beginUpdate('activation');
    const start = performance.now();
    const controller = new AbortController();
    let timer;
    try {
      const { openVersion } = await import('./updater-builder.mjs');
      const parent = await openVersion(state.previous);
      const tried = state.training?.candidates?.find(c => c.hash === active.hash);
      if (active.authorization_mode !== 'explicit_owner_approval' || active.scope !== scope ||
          active.effect_class !== 'web_module_delivery' || active.rollback_posture !== 'restore_previous_on_failure' ||
          !['peer','local'].includes(active.source) || tried?.source !== active.source || !tried.complete ||
          active.parent !== parent.spec.hash || active.hash !== state.training?.selected ||
          active.generation !== state.serial || active.generation <= state.previous.generation)
        throw Error('更新器の承認記録と実行中の版が一致しません。');
      await verifySource(active);
      const next = prepare(active, report);
      const module = await Promise.race([
        next.loading.then(load => load('./kernel.wasm', booted, report, controller.signal)),
        new Promise((_, reject) => {
          timer = setTimeout(() => {
            controller.abort();
            reject(Error('更新器の切り替えが制限時間を超えました。'));
          }, 6000);
        })
      ]);
      clearTimeout(timer);
      if (!WebAssembly.Module.exports(module).some(e => e.kind === 'function' && e.name === 'kernel_entry'))
        throw Error('読み込んだカーネルの入口を確認できません。');
      await navigator.locks.request(key, async lease => {
        await verifySource(active);
        const durable = required();
        if (!lease || durable.revision !== state.revision || !canActivate(durable) ||
            identity(durable.active) !== next.id || identity(durable.previous) !== identity(state.previous))
          throw Error('別の操作で承認が変わったため、更新器を切り替えませんでした。');
        const activation = Object.freeze({
          method: 'live', generation: active.generation, previous: state.previous.generation,
          hash: active.hash, parent: active.parent, kernel: booted.integrity,
          inFlight: current?.inFlight ?? 0, elapsedMs: performance.now() - start,
          role: 'diagnostic_fallback', acceptance_eligible: false, release_proof: false
        });
        checked.set(next.id, { activation });
        current = next;
      });
      return updateState();
    } catch (error) {
      const durable = snapshot();
      if (durable?.pending && durable.revision === state.revision && identity(durable.active) === identity(active))
        await restore(durable, '切り替え前の転送と照合を完了できませんでした。');
      throw error;
    } finally {
      clearTimeout(timer);
    }
  });
}

// Invalidate pending work, not an owner-approved and independently evaluated
// local version. A visitor can never force such a version to roll back.
export async function receiveUpdateNotice(event) {
  const state=snapshot();
  const supersedes=ref=>ref && event.id===ref.id && event.seq>ref.seq && event.digest!==ref.digest;
  if (!state) return '';
  const reason='提案元の便りが更新または撤回されました。';
  if (state.pending && supersedes(state.active.from)) {
    await restore(state,reason);
    return reason+' 未評価の更新器を取り消しました。';
  }
  if (supersedes(state.proposal?.from)) {
    state.proposal=null;
    state.training.selected=null;
    state.training.retired=true;
    await save(state);
    return reason+' 承認前の候補を取り消しました。';
  }
  if (supersedes(sourceVersion(state)?.from)) return reason+' この街で検証済みの版は保持しています。';
  return '';
}

function helpKey(state) { return key + ':help:' + state.active.generation; }

// Retain declarations across reload. There is no code-injection or arbitrary
// patch channel: record only the side and whether the help included a patch.
export function noteUpdateIntervention(side, patch = false) {
  if ((side !== 'before' && side !== 'after') || typeof patch !== 'boolean' || !updateState().canCompare)
    throw Error('未見課題の評価中に旧版か新版を指定してください。');
  const id = helpKey(required());
  const items = JSON.parse(localStorage.getItem(id) ?? '[]');
  items.push({ side, patch });
  localStorage.setItem(id, JSON.stringify(items));
}

async function restore(state, reason) {
  if (!state.previous) throw Error('復帰先の更新器がありません。');
  const report = beginUpdate('rollback');
  const start = performance.now();
  const revoked = state.active.generation;
  const retired = identity(state.active);
  state.lastRollback = { generation: revoked, previous: state.previous.generation, reason, at: Date.now() };
  state.active = state.previous;
  state.previous = state.ancestors.pop() ?? null;
  state.proposal = null;
  state.pending = false;
  state.evaluating = null;
  state.approvedAt = 0;
  const row = state.history.find(entry => entry.generation === revoked);
  if (row) state.comparison = Object.assign(row, { rolledBack: true, reason });
  let result;
  try {
    result = await save(state);
  } catch (error) {
    // If the storage write failed, keep this exact approval off the load
    // path locally. A different owner's approval is never invalidated.
    const durable = snapshot();
    if (!durable || identity(durable.active) === retired) {
      suspended = retired;
      checked.delete(retired);
      if (current?.id === retired) current = null;
    }
    throw error;
  }
  if (suspended === retired) suspended = null;
  checked.delete(retired);
  if (current?.id === retired) current = null;
  report('restore', performance.now() - start);
  return result;
}

export async function rollbackUpdate() {
  return restore(required(), '所有者による撤回');
}

export async function keepUpdate() {
  const state = required();
  if (!undecided(state)) throw Error('使い続けるか選べる更新器がありません。');
  state.pending = false;
  return save(state, state.active);
}

export async function compareUpdate(manifest, progress = () => {}) {
  return experiment(() => compare(manifest, progress));
}

async function compare(manifest, progress) {
  const state = required();
  if (!state.pending || undecided(state)) throw Error('評価を待っている更新器がありません。');
  checkBoot(state, manifest);
  const activation = installed(state.active).activation;
  const report = beginUpdate(activation ? 'liveEvaluation' : 'evaluation');
  try {
    await verifySource(state.active);
    const { draw, complete, improved } = await import('./updater-trials.mjs');
    const tasks = draw(manifest, state);
    state.used.push(...tasks.map(task => task.record.integrity));
    state.evaluating = state.active.hash;
    await save(state); // reserve these problems before revealing them
    const start = performance.now();
    const row = await runTrial('evaluate', tasks, state, progress, report);
    row.sessionMs = performance.now() - start;
    row.executor = typeof Worker === 'function' ? 'worker' : 'inline';
    const assistance = JSON.parse(localStorage.getItem(helpKey(state)) ?? '[]');
    for (const { side, patch } of assistance) {
      if (side !== 'before' && side !== 'after') throw Error('介入記録の対象が不正です。');
      row[side].interventions++;
      if (patch) row[side].patches++;
    }
    state.comparison = { ...row, rolledBack: false, generation: state.active.generation,
      previous: state.previous.generation, hash: state.active.hash, parent: state.active.parent,
      ...(activation ? { activation } : {}),
      source:state.active.source, from:sourceVersion(state)?.from ?? null,
      width: state.active.width, role: 'diagnostic_fallback', acceptance_eligible: false, release_proof: false };
    state.history.push(state.comparison);
    if (assistance.length) {
      state.comparison.faster = false;
      if (state.comparison.evolution) state.comparison.evolution.faster = false;
      return restore(state, '人の介入があり独立比較を中止');
    }
    if (!complete(row)) return restore(state, '未見課題をすべては解けず');
    state.pending = !improved(row);
    state.evaluating = null;
    return await save(state,state.active);
  } catch (error) {
    // Use only the durable, pre-verdict state: a quota failure writing the
    // full report must not leave an unverified policy active.
    const durable = snapshot();
    if (durable?.revision === state.revision) await restore(durable, '評価が完了しませんでした');
    throw error;
  }
}
