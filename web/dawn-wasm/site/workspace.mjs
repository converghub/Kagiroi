export const initial = () => ({
  schema: 1, note: '', side: 'right', light: 'dawn', task: null,
});
const utf8 = new TextEncoder();
export const MAX_NOTE_BYTES = 6144;
const recipes = new Map([
  ['このメモを整理するパネルを作って', 'summary'],
  ['未完了の項目を数えるパネルを作って', 'checklist'],
]);

const metricLabels = ['行数', '文字数', '未完了数', '完了数', '完了率'];
const shellLabels = ['Lines', 'Characters', 'To do', 'Done', 'Progress %'];

export function metricText(task, values) {
  if (!task || !values) return '';
  if (task.kind === 'summary') return `${values[0]} 行・${values[1]} 文字・未完了 ${values[2]} 件`;
  if (task.kind === 'checklist') return `未完了 ${values[2]} 件`;
  return task.fields.map((field, slot) =>
    metricLabels[field] + ' ' + values[slot] + (field === 4 ? '%' : '')
  ).join('・');
}

export function createTask(request) {
  const match = /^(.+?)(?:[、,] ?(画面の)?(右|左)(側)?に置いて)?[。.]?$/.exec(request.trim());
  const kind = match && recipes.get(match[1]);
  if (!match) throw Error('パネルの依頼を入力してください。');
  let task = { request: request.trim(), kind };
  if (!kind) {
    const custom = /^(.+?)を(?:表示|集計)するパネルを作って$/.exec(match[1]);
    const fields = custom?.[1].split(/(?:と|・|、)/).map(s => metricLabels.indexOf(s.trim()));
    if (!fields?.length || fields.length > 3 || fields.includes(-1) || new Set(fields).size !== fields.length)
      throw Error('行数・文字数・未完了数・完了数・完了率から、表示する項目を3つまで選んでください。');
    task = { request: request.trim(), kind: 'metrics', fields };
  }
  return { task, side: match[3] === '左' ? 'left' : 'right' };
}

export function validate(state) {
  if (state?.schema !== 1 || typeof state.note !== 'string' ||
      utf8.encode(state.note).length > MAX_NOTE_BYTES ||
      !['left', 'right'].includes(state.side) || !['dawn', 'ember', 'aurora'].includes(state.light)) {
    throw new Error('文書または配置の形式を読み取れません。メモは UTF-8 で 6 KiB までです。');
  }
  let task = null;
  if (state.task !== null) {
    if (typeof state.task?.request !== 'string' || state.task.request.length > 128) throw new Error('依頼の形式が不正です。');
    task = createTask(state.task.request).task;
    if (task.kind !== state.task.kind || (task.kind === 'metrics' &&
        (!Array.isArray(state.task.fields) || state.task.fields.length !== task.fields.length ||
         !task.fields.every((field,i) => field === state.task.fields[i])))) throw new Error('依頼とパネルの種類が一致しません。');
  }
  return { schema: 1, note: state.note, light: state.light, side: state.side, task };
}

export function composition(state) {
  const panel = state.task?.kind === 'summary'
    ? 'Note summary | Lines: out0 | Characters: out1 | To do: out2'
    : state.task?.kind === 'metrics'
      ? 'Note metrics | ' + state.task.fields.map((id, index) => shellLabels[id] + ': out' + index).join(' | ')
      : 'Checklist | To do: out2';
  const lines = [`side = ${state.side}`, `light = ${state.light}`, 'motion = off'];
  if (state.task) lines.push(`custom.notes = ${panel} | program: notes.wasm`);
  lines.push(`panels = ${state.task ? 'notes' : ''}`);
  return lines.join('\n') + '\n';
}

export function exportProject(state, compile) {
  return { format: 'kagiroi.dawn.note.v1', workspace: validate(state), files: {
    'shell.conf': composition(state), 'note.txt': state.note,
    ...(state.task ? { 'notes.wasm.hex': Array.from(compile(state.task), b => b.toString(16).padStart(2, '0')).join('') } : {}),
  }};
}

export function importProject(obj, compile) {
  if (obj?.format !== 'kagiroi.dawn.note.v1') throw new Error('Kagiroi のメモ書き出しを選んでください。');
  const state = validate(obj.workspace);
  const expected = exportProject(state, compile).files;
  if (!obj.files || Object.keys(obj.files).length !== Object.keys(expected).length ||
      Object.entries(expected).some(([k,v]) => obj.files[k] !== v)) throw new Error('構成と成果物が一致しません。');
  return state;
}
