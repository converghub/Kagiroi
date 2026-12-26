// The page owns the clock. Keep sums, peaks and counts for one update only.
// Never retain a URL, a command, a document or a conversation.
export const stages = Object.freeze({
  fetch: '取得', verify: '検証', compile: 'コンパイル', restore: '復旧',
  display: '描画', compare: '比較', apply: '反映'
});
export const updates = Object.freeze({
  boot: '起動', training: '更新器の試験', evaluation: '再起動後の評価',
  activation: '更新器の切り替え', liveEvaluation: '切替後の評価',
  display: '描画の更新', rollback: '前版への復帰'
});

const readers = new Set();
let current, queued = false;

// A stale recorder must never charge an earlier operation to a later update.
export function beginUpdate(kind) {
  if (typeof kind !== 'string' || !Object.hasOwn(updates, kind)) throw Error('未知の更新です。');
  const run = { kind, started: Date.now(), sequence: (current?.sequence ?? 0) + 1, samples: new Map() };
  current = run;
  notify();
  return captureWait();
}

export function captureWait() {
  const run = current;
  return (stage, ms) => current === run && recordWait(stage, ms);
}

export function recordWait(stage, ms) {
  if (typeof stage !== 'string' || !Object.hasOwn(stages, stage) || !Number.isFinite(ms) || ms < 0) return false;
  const { total, peak, count } = current.samples.get(stage) ?? { total: 0, peak: 0, count: 0 };
  if (!Number.isFinite(total + ms) || count >= Number.MAX_SAFE_INTEGER) return false;
  current.samples.set(stage, { total: total + ms, peak: Math.max(peak, ms), count: count + 1 });
  notify();
  return true;
}

// Host only. Project the granted counters before calling any generated code.
// Revocation also removes callbacks waiting for a batched notification.
export function watchWait(fields, report) {
  const scope = [...fields];
  if (!scope.length || new Set(scope).size !== scope.length ||
      !scope.every(key => typeof key === 'string' && Object.hasOwn(stages, key)))
    throw Error('待ち時間の読み取り範囲が不正です。');
  let seen, counters;
  const publish = () => {
    const { kind, started, sequence, samples } = current;
    // Even the timing of notifications should not disclose activity outside the grant.
    const next = scope.map(key => samples.get(key));
    if (seen === sequence && next.every((row, i) => counters[i] === row)) return;
    seen = sequence;
    counters = next;
    const rows = scope.flatMap((stage, i) => next[i] ? [{ stage, ...next[i] }] : []);
    report({ kind, started, sequence, rows });
  };
  readers.add(publish);
  notify();
  return () => readers.delete(publish);
}

function notify() {
  if (queued || !readers.size) return;
  queued = true;
  queueMicrotask(() => {
    queued = false;
    for (const publish of [...readers]) if (readers.has(publish)) publish();
  });
}

beginUpdate('boot');
