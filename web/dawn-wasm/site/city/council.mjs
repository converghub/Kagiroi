import { councilReview, openCouncil, planPreview } from './council-model.mjs';
import { outside, people } from './residents-journal.mjs';

const places = ['受信', '退避'];
const byline = actor => actor === 'local' ? '研究者' : actor === 'human' ? '人間' : people[actor].name;
const size = n => !n ? '標準' : n < 5 ? (32 * 2 ** n) + ' B'
  : n < 15 ? 2 ** (n - 5) + ' KiB' : 2 ** (n - 15) + ' MiB';
const sites = choice => choice.usable.map(i => places[i]).join('・');
const percent = n => n === 65535 ? '条件外' : (n / 10).toFixed(1) + '%';

function node(tag, text, cls) {
  const el = document.createElement(tag);
  if (text !== undefined) el.textContent = text;
  if (cls) el.className = 'kc-' + cls;
  return el;
}
function details(label) {
  const box = node('details');
  box.append(node('summary', label));
  return box;
}
function button(label, fn, cls) {
  const b = node('button', label, cls);
  b.type = 'button';
  b.onclick = fn;
  return b;
}
function menu(name, choices) {
  const input = node('select');
  input.setAttribute('aria-label', name);
  for (const [value, text] of choices) input.add(new Option(text, value));
  return input;
}
function status() {
  const el = node('p', '', 'notice');
  el.setAttribute('role', 'status');
  return el;
}

function sourcePreview(review, choice) {
  const lines = [];
  if (review.order.some(Boolean)) lines.push('現行　' + planPreview(review.order, 0, review.order[0]));
  else lines.push('現行　一括転送');
  for (const i of choice.usable) lines.push(places[i] + '　' + planPreview(review.order, i, choice.exponent));
  return node('pre', lines.join('\n'));
}

// The 17 columns share one logarithmic scale. Text equivalents follow in
// the archive for the tried settings, and in the picker for each open one.
function chart(review) {
  const atlas = node('div', '', 'atlas');
  atlas.setAttribute('aria-hidden', 'true');
  for (const [i, place] of places.entries()) {
    const strip = node('div', place, 'strip');
    for (let n = 1; n <= 17; n++) {
      const pin = node('i');
      if (review.order[i] === n) pin.className = 'kc-current';
      else if (review.tried[i].includes(n)) pin.className = 'kc-tried';
      else if (review.recommended?.exponent === n && review.recommended.usable.includes(i)) pin.className = 'kc-next';
      strip.append(pin);
    }
    atlas.append(strip);
  }
  atlas.append(node('small', '64 B'), node('small', '水色は提案、金色は現行'), node('small', '4 MiB'));
  return atlas;
}

function findings(review) {
  const { trials, tried, order, recommended, repair, restored } = review;
  const last = trials.at(-1);
  const notes = details('根拠と見送った案を見る');
  const note = (role, text) => {
    const p = node('p');
    p.append(node('strong', role + '　'), text);
    notes.append(p);
  };
  if (last) {
    const { ticks, hz } = last.observation;
    const [a, b] = ticks.map(t => (t * 1000 / hz).toFixed(2));
    note('研究者', '第' + last.generation + '世代の観測は受信 ' + a + ' ms、退避 ' + b +
      ' ms。' + places[last.site] + 'の処理単位を変えた3案を調べました。');
  } else note('研究者', 'この朝報にはまだ比較試験がありません。');
  note('建築家', '今は受信 ' + size(order[0]) + '、退避 ' + size(order[1]) + '。' + (recommended
    ? '両方で試せる指数を優先し、既知の指数や範囲の外側（0、18）から最も離れた点を選びます。'
    : '次の三案をそろえられません。'));
  if (recommended) {
    note('職人・' + people.shio.name, '4 MiB を ' + 2 ** (17 - recommended.exponent) +
      ' 回に分ける場合の転送命令です。ゲストが変更するのは一方だけです。');
    notes.append(sourcePreview(review, recommended));
  }
  const failures = trials.flatMap(t => t.votes).filter(v => v.worst > 950);
  const failure = failures.sort((a, b) => b.worst - a.worst)[0];
  note('医師', (failure ? size(failure.exponent) + ' の案で' + failure.reason +
    'の条件を外れました。' : '記録に試験条件の超過はありません。') +
    '復帰は' + restored + '回。' + (repair ? '直近では計数のずれ（期待 ' + repair.expected +
      '、実際 ' + repair.observed + '）を修正しました。' : ''));
  note('審査員', trials.length ? '両順で転送と切替全体がともに現行の95%以下かを再計算し、メモリと表示間隔も照合しました。'
    : '判定には正順と逆順の比較が必要です。');
  if (last) {
    for (const v of last.votes) {
      const label = v.i === last.winner ? '採用' : v.worst > 950 ? '条件外' : '次点';
      const row = node('div', '', 'score');
      row.append(node('span', 'ABC'[v.i] + '　' + size(v.exponent)),
        node('span', v.ratios.map(percent).join(' ／ ')), node('b', label));
      notes.append(row);
    }
    notes.append(node('small', '直近の正順と逆順の現行比。転送と切替全体のうち大きい方を千分率で切り上げ、合計・最大値・案の順で選びます。'));
  }
  note('司書', 'この朝報で見送った案は' + trials.reduce((n, t) => n + (t.winner === null ? 3 : 2), 0) +
    '件。継承した試行も含め、同じ箇所では繰り返しません。');
  for (const [i, list] of tried.entries()) {
    notes.append(node('small', places[i] + 'で試行済み　' + (list.map(size).join('、') || 'なし')));
  }
  notes.append(node('small', '親ソースの SHA-256'), node('code', review.parent));
  return notes;
}

function save(text) {
  const link = node('a');
  link.download = 'kagiroi-transfer-advice.json';
  link.href = URL.createObjectURL(new Blob([text], { type: 'application/json' }));
  document.body.append(link);
  try { link.click(); } finally {
    link.remove();
    setTimeout(() => URL.revokeObjectURL(link.href), 1000);
  }
}

function meeting(root, review, current) {
  const { choices, recommended } = review;
  const headline = node('div', '', 'proposal');
  headline.append(node('small', '第' + review.generation + '世代からの実験'));
  if (recommended) {
    headline.append(node('strong', size(recommended.exponent) + ' で試す'),
      node('p', '研究者の案です。' + sites(recommended) + 'で未試行。速度は実験で確かめます。'));
  } else headline.append(node('p', 'この朝報から予約できる試験はありません。'));
  headline.append(chart(review));
  root.append(headline, findings(review));
  if (!recommended) return;

  const session = openCouncil(review);
  const notice = status(), answerNotice = status();
  const safe = (fn, note = notice) => () => {
    if (!current()) return;
    try { fn(); } catch (error) { note.textContent = error.message; }
  };
  const human = node('div', '', 'row');
  const pick = menu('人間が提案する処理単位', choices.map(c =>
    [c.exponent, size(c.exponent) + ' ・ ' + sites(c)]));
  human.append(pick, button('自分の案を加える', safe(() => {
    session.propose(Number(pick.value));
    redraw('人間の案を加えました。');
  })));

  const travel = details('旅人・' + people.kohaku.name + 'と相談票をつくる');
  travel.append(node('p', '宛先ごとに相談票を作り、自分で手渡してください。送る内容は宛先、返信番号、指数と試験の集計値です。自動送信はありません。'));
  const recipient = menu('相談する相手', outside.map(actor => [actor, byline(actor)]));
  const paper = node('textarea'), answer = node('textarea');
  paper.readOnly = true;
  paper.rows = 6;
  answer.rows = 3;
  paper.setAttribute('aria-label', '手渡す相談票');
  answer.setAttribute('aria-label', '受け取った返信');
  answer.placeholder = '返信の JSON を貼り付ける';
  answer.autocomplete = 'off';
  answer.spellcheck = false;
  const row = node('div', '', 'row');
  row.append(recipient, button('相談票を作る', safe(() => {
    paper.value = session.invite(recipient.value);
    paper.hidden = false;
    paper.focus();
    paper.select();
    answerNotice.textContent = '同じ宛先では最新の相談票が一度だけ使えます。';
  }, answerNotice)));
  recipient.onchange = () => { paper.hidden = true; paper.value = ''; };
  paper.hidden = true;
  travel.append(row, paper, answer, button('返信を照合して加える', safe(() => {
    const actor = session.accept(answer.value);
    answer.value = '';
    answerNotice.textContent = byline(actor) + ' の返信を照合しました。本人確認はしていません。';
    redraw('');
  }, answerNotice)), answerNotice);

  const ballot = node('fieldset'), preview = node('div', '', 'preview');
  const group = 'kc-' + crypto.randomUUID();
  let selected = null;
  const download = button('試行予約を書き出す', safe(() => {
    save(session.exportChoice(selected));
    notice.textContent = '予約ファイルを作成しました。採否は実ゲストでの比較で決まります。';
  }), 'export');
  function redraw(message) {
    notice.textContent = message;
    ballot.replaceChildren(node('legend', '次の試験に渡す一案'));
    const entries = session.entries();
    human.hidden = entries.some(e => e.actor === 'human');
    for (const option of recipient.options) option.disabled = entries.some(e => e.actor === option.value);
    if (recipient.selectedOptions[0]?.disabled) {
      recipient.selectedIndex = Array.from(recipient.options).findIndex(o => !o.disabled);
      recipient.onchange();
    }
    row.hidden = recipient.selectedIndex === -1;
    for (const { actor, exponent } of entries) {
      const c = choices.find(item => item.exponent === exponent);
      const line = node('div', '', 'row');
      const label = node('label'), radio = node('input');
      radio.type = 'radio';
      radio.name = group;
      radio.value = actor;
      radio.checked = selected === actor;
      radio.onchange = safe(() => {
        selected = actor;
        preview.replaceChildren(node('small', '職人の試算　4 MiB を ' + 2 ** (17 - exponent) +
          ' 回に分割。指数 ' + exponent + ' の変更候補'), sourcePreview(review, c));
        download.disabled = false;
        notice.textContent = '';
      });
      const text = node('span', byline(actor) + '　' + size(exponent));
      text.append(node('small', sites(c) + 'で未試行'));
      label.append(radio, text);
      line.append(label);
      if (actor !== 'local') {
        const undo = button('取り下げ', safe(() => {
          session.withdraw(actor);
          if (selected === actor) selected = null;
          redraw(byline(actor) + ' の案を取り下げました。');
        }));
        undo.setAttribute('aria-label', byline(actor) + 'の案を取り下げ');
        line.append(undo);
      }
      ballot.append(line);
    }
    download.disabled = !selected;
    if (!selected) preview.replaceChildren();
  }
  root.append(human, travel, ballot, preview, download, notice,
    node('small', '端末内で七つの役割を計算します。参加者名は自己申告です。予約は全員の案と選択、親ソースのハッシュだけを含みます。朝報の変更や再読込で会議は終了します。'));
  redraw('');
}

export function mountCouncil(container, { getRecord, signal }) {
  let active;
  function refresh() {
    if (signal?.aborted) return;
    const record = getRecord();
    const id = record?.id ?? null;
    if (active?.id === id) return;
    const root = node('section', '', 'council');
    root.append(node('h3', '七人の開発会議'));
    container.replaceChildren(root);
    active = { id, root };
    if (!record) {
      root.append(node('p', '朝報を読み込むと、実測をもとに次の交換実験を設計できます。'));
      return;
    }
    try {
      meeting(root, councilReview(record), () => {
        refresh();
        return active?.root === root;
      });
    } catch {
      root.append(node('p', '実測とソースの対応を確認できないため、試行予約を止めました。'));
    }
  }
  signal?.addEventListener('abort', () => { active = null; container.replaceChildren(); }, { once: true });
  refresh();
  return { refresh };
}
