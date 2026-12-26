import { stages } from './timing.mjs';

export const firstRequest = 'いまの更新で何を待ったか、次からここに出して';
const keys = Object.keys(stages);
const names = new Map(keys.map(key => [stages[key], key]));
for (const [name, field] of [['ダウンロード', 'fetch'], ['検査', 'verify'], ['復元', 'restore'],
  ['復帰', 'restore'], ['表示処理', 'display'], ['適用', 'apply']]) names.set(name, field);

export function parseRequest(request, prior) {
  if (typeof request !== 'string' || request.length > 128) throw Error('依頼は128文字以内で入力してください。');
  // Only consume a complete, supported request. No free text is saved or run.
  let subject = request.normalize('NFKC').trim().replace(/[ 、,]/g, '').replace(/[。.!?]$/, '')
    .replace(/^(?:訂正|やっぱり)?(?:次からは?|今後は?)?(?:(?:いま|今|今回|次回)の)?(?:更新(?:で|の|は))?/, '')
    .replace(/(?:を|に)?(?:次からは?|今後は?)?(?:ここに|画面に)?(?:出して|表示(?:して)?|見せて|教えて|して|変えて|直して)$/, '')
    .replace(/(?:だけ|のみ)$/, '');
  const stat = subject.match(/(?:の)?(平均|合計|最大|最長)(?:の?(?:待ち時間|時間))?$/);
  if (stat) subject = subject.slice(0, -stat[0].length);
  subject = subject.replace(/(?:の)?(?:待ち時間|時間)$/, '').replace(/(?:だけ|のみ)$/, '');
  let fields;
  if (['何を待ったか', '何に時間がかかったか', '全工程', 'すべての工程', '全部', 'すべて'].includes(subject)) {
    fields = keys;
  } else if (!subject && stat && prior) {
    fields = prior.fields;
  } else if (!subject && !stat && /待ち時間/.test(request)) {
    fields = keys;
  } else {
    fields = subject.split(/と|・/).map(name => names.get(name));
  }
  if (!fields.length || fields.some(field => !keys.includes(field)) || new Set(fields).size !== fields.length)
    throw Error('「取得と検証だけにして」「描画の平均時間を出して」のように依頼してください。');
  if (fields.length === keys.length) fields = keys;
  const mode = stat ? (stat[1] === '最大' ? '最長' : stat[1]) : '合計';
  const title = fields.length === keys.length ? 'すべての工程' : fields.map(field => stages[field]).join('と');
  return { fields: [...fields], mode, request: title + 'の' + mode + '待ち時間を表示して' };
}

// read(stage, total, count, peak) -> milliseconds or -1 for an unavailable value.
// Bytecode is built only from this finite set of instructions. No imports,
// memory, table, loops, indirect calls, strings or code supplied by the caller.
function generate({ fields, mode }) {
  const section = (id, payload) => [id, payload.length, ...payload]; // all sections < 128 bytes
  const get = index => [0x20, index];
  const equals = key => [...get(0), 0x41, keys.indexOf(key), 0x46]; // i32.eq
  const allowed = fields.flatMap((key, i) => i ? [...equals(key), 0x72] : equals(key)); // i32.or
  const metric = mode === '平均' ? [...get(1), ...get(2), 0xa3] : get(mode === '最長' ? 3 : 1);
  const body = [
    0, ...allowed,
    ...get(2), 0x41, 0, 0xb7, 0x64, 0x71, // AND count > 0
    0x04, 0x7c, ...metric, 0x05, 0x41, 0x7f, 0xb7, 0x0b, 0x0b
  ];
  return Uint8Array.from([
    0, 97, 115, 109, 1, 0, 0, 0,
    ...section(1, [1, 0x60, 4, 0x7f, 0x7c, 0x7c, 0x7c, 1, 0x7c]),
    ...section(3, [1, 0]),
    ...section(7, [1, 4, 114, 101, 97, 100, 0, 0]),
    ...section(10, [1, body.length, ...body])
  ]);
}

export function compilePanel(request, prior) {
  const plan = parseRequest(request, prior);
  const bytes = generate(plan);
  const module = new WebAssembly.Module(bytes);
  const { read } = new WebAssembly.Instance(module).exports;
  const expected = { 合計: 45, 平均: 15, 最長: 24 }[plan.mode];
  if (WebAssembly.Module.imports(module).length || WebAssembly.Module.exports(module).length !== 1 ||
      read(-1, 45, 3, 24) !== -1 || keys.some((key, id) =>
        read(id, 45, 3, 24) !== (plan.fields.includes(key) ? expected : -1) ||
        read(id, 0, 1, 0) !== (plan.fields.includes(key) ? 0 : -1) ||
        read(id, 0, 0, 0) !== -1)) throw Error('試験で集計値か読み取り範囲が一致しません。');
  return {
    ...plan, wasm: Array.from(bytes, n => n.toString(16).padStart(2, '0')).join(''),
    run(rows) {
      return rows.map(({ stage, total, count, peak }) => ({
        stage, count, ms: read(keys.indexOf(stage), total, count, peak)
      })).filter(row => Number.isFinite(row.ms) && row.ms >= 0).sort((a, b) => b.ms - a.ms);
    }
  };
}

// Explicit opt-in is encoded by the presence of counters. Keep no dates,
// individual events, prompt text or AI model identity. A plan change always
// clears the counts, and extending the scope requires fresh consent.
export function countDetail({ current, counts }, stage) {
  if (!counts || current.fields.length < 2 || !current.fields.includes(stage)) return null;
  const next = { ...counts };
  // Discount old choices so a change of habit can win.
  if (Object.values(next).reduce((a, b) => a + b, 0) >= 32) {
    for (const key of Object.keys(next)) {
      next[key] = Math.floor(next[key] / 2);
      if (!next[key]) delete next[key];
    }
  }
  next[stage] = (next[stage] ?? 0) + 1;
  return next;
}

export function proposeFocus({ current, counts }) {
  if (!counts || current.fields.length < 2) return null;
  const total = Object.values(counts).reduce((a, b) => a + b, 0);
  const key = current.fields.find(k => counts[k] >= 3 && counts[k] * 3 >= total * 2);
  if (!key) return null;
  return { key, request: stages[key] + 'の' + current.mode + '待ち時間を表示して' };
}

function validCounts(current, counts) {
  if (counts === null) return true;
  if (!counts || typeof counts !== 'object' || Array.isArray(counts) || current.fields.length < 2) return false;
  return Object.entries(counts).every(([key, n]) => current.fields.includes(key) && Number.isInteger(n) && n > 0) &&
    Object.values(counts).reduce((a, b) => a + b, 0) <= 32;
}

// Save the canonical recipe and the verified artifact together, not the
// original utterance or the measurements. Rebuild and retest on every open.
export function encodePanel({ revision, current, previous, counts = null }) {
  const save = plan => plan ? { request: plan.request, wasm: plan.wasm } : null;
  return JSON.stringify({ schema: 1, revision, current: save(current), previous: save(previous), counts });
}

export function openPanel(raw) {
  if (raw === null) return { revision: 0, current: null, previous: null, counts: null };
  try {
    if (typeof raw === 'string' && raw.length <= 4096) {
      const { revision, current, previous, counts } = JSON.parse(raw);
      if (Number.isSafeInteger(revision) && revision > 0 && (revision === 1) === (previous === null)) {
        const state = { revision, current: compilePanel(current.request),
          previous: previous ? compilePanel(previous.request) : null, counts };
        if (validCounts(state.current, counts) && encodePanel(state) === raw) return state;
      }
    }
  } catch { /* Malformed or untestable programs never obtain a grant. */ }
  throw Error('保存版を検証できないため、読み取りを停止しました。削除して作り直してください。');
}
