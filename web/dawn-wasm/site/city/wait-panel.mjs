import { stages, updates, watchWait } from './timing.mjs';
import { compilePanel, countDetail, encodePanel, firstRequest, openPanel, parseRequest, proposeFocus } from './wait-panel-program.mjs';

const key = 'kagiroi.dawn.wait-panel.v1';
const element = (tag, text = '', className = '') => {
  const node = document.createElement(tag);
  node.className = className;
  node.textContent = text;
  return node;
};
const scope = plan => plan.fields.map(field => stages[field]).join('・');
const elapsed = ms => ms > 0 && ms < .01 ? '<0.01 ms' :
  ms < 1000 ? Number(ms.toFixed(2)) + ' ms' : Number((ms / 1000).toFixed(2)) + ' 秒';
const clock = new Intl.DateTimeFormat('ja-JP', { month: 'numeric', day: 'numeric', hour: '2-digit',
  minute: '2-digit', second: '2-digit', hourCycle: 'h23' });

function readings({ kind, started, sequence, rows }, metrics, mode) {
  const box = element('div', '', 'kwp-values');
  box.append(element('small', updates[kind] + ' #' + sequence + ' · ' + clock.format(started) + ' · ' + mode));
  if (!metrics.length) box.append(element('p', 'この更新では、指定した工程はまだ未計測です。'));
  for (const { stage, count, ms } of metrics) {
    const bar = element('meter');
    bar.max = metrics[0].ms || 1;
    bar.value = ms;
    bar.setAttribute('aria-hidden', 'true');
    const line = element('button', '', 'kwp-line');
    line.type = 'button';
    line.dataset.stage = stage;
    line.setAttribute('aria-expanded', 'false');
    line.append(element('span', stages[stage]), bar, element('small', count + '回'), element('b', elapsed(ms)));
    const { peak, total } = rows.find(row => row.stage === stage);
    const detail = element('small', '合計 ' + elapsed(total) + ' · 平均 ' + elapsed(total / count) +
      ' · 最長 ' + elapsed(peak), 'kwp-detail');
    detail.hidden = true;
    box.append(line, detail);
  }
  if (metrics.length) box.append(element('small', '工程を選ぶと詳細が開きます。並行処理の時間も含みます。'));
  return box;
}

// The shell's existing single-writer lease decides who can change a panel.
// Only the host reads the recipe. Wasm sees numeric inputs in its granted scope.
export function mountPanel(container, dock, { writable }) {
  const form = element('form', '', 'kwp-form');
  const label = element('label', '待ち時間パネルへの依頼');
  const request = element('textarea');
  request.maxLength = 128;
  request.rows = 2;
  request.required = true;
  request.value = firstRequest;
  request.setAttribute('aria-label', label.textContent);
  label.append(request);
  const help = element('small', '例「取得と検証だけにして」「描画の平均時間を出して」');
  const grant = element('p');
  const actions = element('div', '', 'kwp-actions');
  const save = element('button', '試験して登録', 'kwp-save');
  const restore = element('button', '前版に戻す');
  const remove = element('button', '削除して失効');
  save.type = 'submit';
  restore.type = remove.type = 'button';
  actions.append(save, restore, remove);
  const message = element('p');
  message.setAttribute('role', 'status');
  const version = element('p');
  const live = element('div');
  const notice = element('small', 'この端末にパネルを保存します。測定値は更新ごとに切り替わります。');
  const learning = element('div', '', 'kwp-learning');
  const opt = element('input');
  opt.type = 'checkbox';
  const learn = element('label', '操作から改善を提案する');
  learn.prepend(opt);
  const proposal = element('div', '', 'kwp-actions');
  const hint = element('p');
  const accept = element('button', '試験して採用');
  const decline = element('button', '見送る');
  accept.type = decline.type = 'button';
  proposal.append(hint, accept, decline);
  learning.append(learn, element('small', '詳細を開いた工程の回数だけを端末に保存。オフで消去します。'), proposal);
  form.append(label, help, grant, actions, message, version, live, learning, notice);
  container.replaceChildren(form);
  const drawer = element('details', '', 'kwp-drawer');
  const summary = element('summary');
  const table = element('div');
  drawer.append(summary, table);
  dock.replaceChildren(drawer);
  dock.hidden = true;

  let raw, saved, revoke, destroyed = false;
  const error = err => { message.textContent = err.message; };
  function showAdvice() {
    learning.hidden = !(saved?.current?.fields.length > 1);
    opt.disabled = !writable();
    opt.checked = !!saved?.counts;
    const suggested = saved && proposeFocus(saved);
    proposal.hidden = !suggested || request.value !== saved.current.request;
    hint.textContent = suggested ? stages[suggested.key] + 'の詳細をよく見ています。次からこの工程の' +
      saved.current.mode + 'だけを表示できます。' : '';
    accept.disabled = decline.disabled = opt.disabled || proposal.hidden;
  }
  function inspect() {
    showAdvice();
    save.disabled = true;
    try {
      const plan = parseRequest(request.value, saved?.current);
      grant.textContent = '読み取りのみ · ' + scope(plan) + 'の待ち時間（' + plan.mode + '）';
      save.disabled = !saved || !writable();
    } catch (e) { grant.textContent = e.message; }
  }
  function unbind() {
    revoke?.();
    revoke = null;
    dock.hidden = true;
    summary.textContent = '';
    table.replaceChildren();
    live.replaceChildren();
  }
  function refresh() {
    if (destroyed) return;
    unbind();
    const before = saved?.current?.request ?? firstRequest;
    saved = raw = undefined;
    message.textContent = '';
    try {
      raw = localStorage.getItem(key);
      saved = openPanel(raw);
      if (!writable()) message.textContent = '読み取り専用です。編集中のタブから変更できます。';
    } catch (e) { error(e); }
    const active = saved?.current;
    if (request.value === before) request.value = active?.request ?? firstRequest;
    version.textContent = active ? '第' + saved.revision + '版 · 試験済みの Wasm · ' +
      active.wasm.length / 2 + ' バイト' : '登録中のパネルはありません。';
    save.textContent = active ? '試験して更新' : '試験して登録';
    request.readOnly = !saved || !writable();
    restore.hidden = !saved?.previous;
    restore.disabled = remove.disabled = !writable();
    restore.title = saved?.previous?.request ?? '';
    remove.hidden = raw == null;
    inspect();
    if (!active) return;
    const render = snapshot => {
      // Another tab may have revoked us before its storage event arrives.
      try {
        if (localStorage.getItem(key) !== raw) return refresh();
        const metrics = active.run(snapshot.rows);
        summary.textContent = '更新待ち · ' + (metrics.length ?
          stages[metrics[0].stage] + ' ' + elapsed(metrics[0].ms) : '未計測');
        const view = readings(snapshot, metrics, active.mode);
        for (const root of [live, table]) {
          const open = [...root.querySelectorAll('[aria-expanded=true]')].map(row => row.dataset.stage);
          root.replaceChildren(root === live ? view.cloneNode(true) : view);
          for (const row of root.querySelectorAll('.kwp-line')) {
            if (open.includes(row.dataset.stage)) expand(row, true);
          }
        }
        dock.hidden = false;
      } catch (e) { unbind(); error(e); }
    };
    revoke = watchWait(active.fields, render);
  }
  function checkWriter() {
    if (destroyed || !writable()) throw Error('この画面は読み取り専用です。');
    if (localStorage.getItem(key) !== raw) {
      refresh();
      throw Error('ほかの画面で版が変わりました。内容を確認してください。');
    }
  }
  function remember(counts) {
    try {
      checkWriter();
      if (!(saved?.current?.fields.length > 1)) throw Error('複数工程を登録してください。');
      const next = encodePanel({ ...saved, counts });
      localStorage.setItem(key, next);
      raw = next;
      saved.counts = counts;
    } catch (e) { error(e); }
    showAdvice();
  }
  function expand(row, open) {
    row.setAttribute('aria-expanded', String(open));
    row.nextElementSibling.hidden = !open;
  }
  function detail(event) {
    const row = event.target.closest('.kwp-line');
    if (!row) return;
    const opening = row.getAttribute('aria-expanded') === 'false';
    expand(row, opening);
    if (!opening || !writable()) return;
    const counts = countDetail(saved, row.dataset.stage);
    if (counts) remember(counts);
  }
  live.onclick = table.onclick = detail;
  opt.onchange = () => remember(opt.checked ? {} : null);
  decline.onclick = () => { if (saved?.counts) remember({}); };
  accept.onclick = () => change('accept');
  function change(action) {
    try {
      checkWriter();
      if (action === 'delete') {
        localStorage.removeItem(key);
        request.value = firstRequest;
        drawer.open = false;
      } else {
        if (!saved || saved.revision === Number.MAX_SAFE_INTEGER) throw Error('保存先を確認してください。');
        if (action === 'accept' && (request.value !== saved.current?.request || !proposeFocus(saved)))
          throw Error('提案が変わりました。依頼を再確認してください。');
        const ask = action === 'restore' ? saved.previous.request :
          action === 'accept' ? proposeFocus(saved).request : request.value;
        const current = compilePanel(ask, saved.current);
        if (current.wasm === saved.current?.wasm) throw Error('このパネルはすでに登録されています。');
        const keepOptIn = saved.counts && current.fields.length > 1 &&
          current.fields.every(k => saved.current.fields.includes(k));
        const next = encodePanel({ revision: saved.revision + 1, current, previous: saved.current,
          counts: keepOptIn ? {} : null });
        // Verify the exact reload path before making the new version current.
        openPanel(next);
        localStorage.setItem(key, next);
        request.value = current.request;
      }
      refresh();
      if (saved) message.textContent = action === 'delete' ? '保存版を削除し、読み取り権限を失効しました。' :
        action === 'restore' ? '前版の設定に戻しました。' : '試験に合格し、Dawn に登録しました。';
    } catch (e) { error(e); }
  }
  request.oninput = () => { message.textContent = ''; inspect(); };
  form.onsubmit = event => { event.preventDefault(); change('save'); };
  restore.onclick = () => change('restore');
  remove.onclick = () => change('delete');
  const onStorage = event => { if (event.key === key || event.key === null) refresh(); };
  addEventListener('storage', onStorage);
  addEventListener('pageshow', refresh);
  refresh();
  return { refresh, destroy() {
    destroyed = true;
    removeEventListener('storage', onStorage);
    removeEventListener('pageshow', refresh);
    unbind();
    container.replaceChildren();
    dock.replaceChildren();
  } };
}
