import { advise, check, consultation, engines, macOrigin, methods, observe } from './residents-model.mjs';
import {
  actions, emptyBook, handoff, invitation, join, leave, locals, outside, people,
  readBook, receive, remember, resultFor, shelf
} from './residents-journal.mjs';

function element(tag, text, cls) {
  const node = document.createElement(tag);
  if (text) node.textContent = text;
  if (cls) node.className = 'kr-' + cls;
  return node;
}
const para = text => element('p', text);
const sourceNames = { ...engines, manual: '手動・本人未確認', display: 'DisplayOS', owner: '所有者' };
function repliedSinceJoin(seat) {
  for (const e of seat.history) {
    if (e.kind === 'report') return true;
    if (e.kind === 'join') break;
  }
  return false;
}

const topics = { repeated: '同じ絵が続く', localized: '絵の変化', background: '背景' };
function history(entry) {
  const p = element('li');
  const title = actions[entry.kind] + (entry.plan ? '・案' + entry.plan : '')
    + (entry.finding ? ' ・ ' + topics[entry.finding] : '');
  p.append(element('strong', title));
  if (entry.before) p.append(document.createTextNode('　' + entry.before.toFixed(2) + ' → '
    + entry.after.toFixed(2) + ' ms' + (entry.pixels ? '（画素一致）' : '（画素不一致）')));
  const stamp = new Date(entry.at).toLocaleString('ja-JP', { month: 'numeric', day: 'numeric',
    hour: '2-digit', minute: '2-digit' });
  p.append(element('small', stamp + ' ・ ' + sourceNames[entry.source]
    + (entry.run ? ' ・ ' + entry.run.slice(0, 8) : '')));
  return p;
}

export function mountResidents(container, { writable = () => false, onChange = () => {} } = {}) {
  const root = element('div', '', 'home');
  const notice = element('p', '', 'notice');
  notice.setAttribute('role', 'status');
  container.replaceChildren(root);
  let book = emptyBook(), raw = null, damaged = false, stopped = false, job = null;
  let mode = 'search', guest = 'muse';
  const owner = () => !stopped && writable() === true;
  function read() {
    book = emptyBook();
    try {
      raw = localStorage.getItem(shelf);
      book = readBook(raw);
      damaged = false;
    } catch {
      damaged = true;
      notice.textContent = '記録を読み取れないため保存を止めました。その場の相談だけできます。';
    }
  }
  function write(next, message = '') {
    check(owner() && !damaged, 'このタブでは記録を変更できません。');
    check(raw === localStorage.getItem(shelf), '別のタブで記録が変わりました。開き直してください。');
    const packed = next ? JSON.stringify({ ...next, revision: crypto.randomUUID() }) : null;
    const approved = readBook(packed);
    if (packed) localStorage.setItem(shelf, packed);
    else localStorage.removeItem(shelf);
    book = approved;
    raw = packed;
    notice.textContent = message;
    render();
    onChange();
  }
  function edit(action, message) {
    const next = structuredClone(book);
    if (action(next) === false) return false;
    write(next, message);
    return true;
  }
  function button(text, fn, className) {
    const b = element('button', text, className);
    b.type = 'button';
    b.disabled = !owner() || damaged || Boolean(job);
    b.onclick = () => {
      try { check(owner() && !job && !damaged); fn(); }
      catch (err) { notice.textContent = err.message; }
    };
    return b;
  }
  function choice(title, values, selected, change) {
    const select = element('select');
    select.setAttribute('aria-label', title);
    for (const [id, text] of values) select.add(new Option(text, id));
    select.value = selected;
    select.disabled = !owner() || Boolean(job);
    select.onchange = () => { if (owner() && !job) change(select.value); };
    return select;
  }

  function person(id, seat) {
    const p = people[id], local = locals.includes(id);
    const details = element('details', '', 'person');
    details.dataset.seat = id;
    const title = element('summary');
    const replied = repliedSinceJoin(seat);
    const state = !seat.active ? '退出' : local ? '在席' : replied ? '提案あり・本人未確認' : '招待中・未接続';
    title.append(element('b', p.name), element('span', (book.pending?.to === id ? '担当 ・ ' : '') + state));
    details.append(title, para(p.role + ' ・ ' + p.skill));
    if (seat.active) {
      const row = element('div', '', 'row');
      if (!local && id !== book.pending?.to) row.append(button('担当を渡す', () => edit(b => handoff(b, id),
        'この担当用の依頼を作りました。前の依頼への返信は受け付けません。')));
      row.append(button('退出', () => edit(b => leave(b, id), p.name + 'が退出しました。依頼は終了し、記録は残ります。')));
      details.append(row);
    } else details.append(button('もう一度招く', () => edit(b => join(b, [id]), '記録を引き継ぎました。')));
    const list = element('ol');
    list.append(...seat.history.map(history));
    details.append(list);
    return details;
  }

  function request() {
    const area = element('div', '', 'request');
    const who = people[book.pending.to].name;
    if (book.pending.plan) {
      area.append(para(who + '名義の案' + book.pending.plan + 'を受け取りました。本人は未確認です。次の相談で1回だけ使います。'));
    } else {
      const paper = element('textarea'), reply = element('textarea');
      paper.readOnly = true;
      paper.rows = 5;
      paper.value = invitation(book);
      paper.setAttribute('aria-label', '手渡し用の作業メモ');
      reply.maxLength = 160;
      reply.rows = 2;
      reply.placeholder = '返信のJSONをここに貼る';
      reply.setAttribute('aria-label', '提案の返信');
      area.append(para(who + 'に今の測定値で相談するには、「課題」でメモの描画を測り「自分のAIに聞く」を選んでください。15分間有効な相談票を作ります。'),
        para('代わりに下の作業メモだけでも依頼できます。返信はどちらか1回だけ受け取ります。'),
        paper, button('作業メモを選択', () => { paper.focus(); paper.select(); }),
        para('返信で受け取れるのは、この依頼の番号と案1〜3だけです。コードや会話は受け取りません。'),
        reply, button('提案を取り込む', () => edit(b => receive(b, reply.value), '手動で取り込みました。'), 'accent'));
    }
    area.append(button('担当を戻す', () => edit(b => handoff(b), '前の依頼を閉じました。')));
    return area;
  }

  function render() {
    if (stopped) return;
    const expanded = new Set(Array.from(root.querySelectorAll('details[open]'), d => d.dataset.seat));
    root.replaceChildren(element('h3', '街の相談役'), para('シオが描画を調べ、コハクが運び方を考えます。候補を試すのはDisplayOS、採用を決めるのはあなたです。'));
    const modes = [['search', engines.search]];
    if (macOrigin(location)) modes.push(['apple', engines.apple], ['pair', engines.pair]);
    if (typeof globalThis.LanguageModel?.availability === 'function') modes.push(['browser', engines.browser]);
    root.append(choice('相談の方法', modes, mode, next => { mode = next; render(); }));
    root.append(para(mode === 'apple' ? '専用のMac版で相談を選ぶと、集計値を使って2つのセッションがこのMacで応答します。'
      : mode === 'pair' ? '別のモデルを設定したMac版専用です。シオの診断の種類、集計値、過去の候補番号だけをコハクのローカルモデルへ渡します。'
      : mode === 'browser' ? '端末にある言語モデルで、調査と設計を別々に行います。追加のダウンロードはしません。'
        : '端末内で3案を比べ、以前の試験から学びます。言語モデルは使いません。'));
    const q = book.current;
    if (q) root.append(element('p', '前回　' + q.members.map(id => people[id].name).join(' → ')
      + ' ・ 案' + q.plan + '「' + methods[q.plan] + '」', 'last'));
    root.append(para('読めるのは描画の集計値だけです。住人ごとに、招待後の提案と測定履歴をこのブラウザに最大24件残します。'));
    if (locals.some(k => !book.seats[k]?.active)) root.append(button('シオとコハクを招く',
      () => edit(b => join(b, locals), 'この街に二人を迎えました。'), 'accent'));
    for (const [id, seat] of Object.entries(book.seats)) {
      const details = person(id, seat);
      details.open = expanded.has(id);
      root.append(details);
    }
    root.append(para('自分の端末にあるQwenなども使えます。「課題」で描画を測り、「自分のAIに聞く」から相談票を渡してください。'));
    const more = element('details', '', 'person');
    more.dataset.seat = 'other';
    more.open = expanded.has('other');
    const row = element('div', '', 'row');
    row.append(choice('招待先', outside.map(id => [id, people[id].name]), guest, next => { guest = next; }),
      button('招待文を作る', () => edit(b => {
        join(b, [guest]);
        handoff(b, guest);
      }, '担当を更新しました。自動送信はありません。')));
    more.append(element('summary', 'ほかのAIや人に相談する'),
      para('手渡しで提案を受け付けます。新しい依頼を作ると前の依頼は取り消されます。'), row);
    root.append(more);
    if (book.pending) root.append(request());
    if (raw && !damaged) root.append(button('住人と記録を消す', () => {
      if (confirm('このブラウザの住人、依頼、測定の記憶をすべて消しますか？')) write(null, '住人と記録を消しました。');
    }));
    if (!owner()) root.append(para('読み取り専用です。相談や変更は編集できるタブで行ってください。'));
    root.append(notice);
  }

  async function consult(input) {
    const sample = observe(input);
    check(owner() && !job, '相談できるタブを確認してください。');
    const controller = new AbortController();
    const timeout = setTimeout(() => controller.abort(), mode==='pair' ? 115000 : 48000);
    job = controller;
    notice.textContent = '調査結果を引き継いでいます…';
    render();
    try {
      const next = structuredClone(book);
      const { pending } = next;
      const method = pending ? 'manual' : mode;
      let reply;
      if (pending) {
        check(pending.plan, '返信を取り込むか、「担当を戻す」でこの街の相談役に渡してください。');
        reply = { plan: pending.plan, author: 'guest', messages: [
          { name: people[pending.to].name + '（本人未確認）', text: '手渡しの提案は案' + pending.plan
            + '「' + methods[pending.plan] + '」です。この街で確かめましょう。' }
        ] };
      } else {
        check(method === 'search' || !locals.some(id => book.seats[id]?.active === false),
          '言語モデルの相談を再開するには、退出した住人を招き直してください。');
        const log = book.seats.kohaku;
        const trials = log?.active ? log.history.filter(r => r.kind === 'verify') : [];
        reply = await advise(method, sample, trials, controller.signal);
        const map = book.seats.shio;
        const last = map?.active && map.history.find(e => e.kind === 'verify' && e.finding === reply.finding);
        if (last) {
          const note = last.pixels ? '前回の同じ傾向の測定では' + last.before.toFixed(2)
            + ' → ' + last.after.toFixed(2) + ' msでした。' : '前回は画素が一致しませんでした。';
          reply.messages[0].text += note;
        }
        for (const [i, id] of locals.entries()) {
          if (book.seats[id]?.active === false) reply.messages[i].name = ['調査役', '設計役'][i];
        }
      }
      controller.signal.throwIfAborted();
      check(owner() && !stopped, '担当を変更したため相談を中止しました。');
      if (remember(next, sample, reply, method)) write(next);
      notice.textContent = (pending ? '手渡しの提案' : engines[mode]) + ' ・ 案' + reply.plan;
      return { plan: reply.plan, author: reply.author, messages: reply.messages };
    } catch (error) {
      notice.textContent = controller.signal.aborted ? '相談を中止しました。' : error.message;
      throw Error(notice.textContent);
    } finally {
      clearTimeout(timeout);
      job = null;
      render();
    }
  }
  const changed = e => {
    if (e.key !== shelf && e.key !== null) return;
    job?.abort();
    read();
    render();
    onChange();
  };
  function available() {
    check(owner() && !damaged && !job && localStorage.getItem(shelf) === raw,
      '編集できるタブで住人の記録を確認してください。');
    check(!book.pending?.plan,'作業メモの返信を受け取り済みです。「住人と相談」で案を確認してください。');
    check(book.pending || !locals.some(id => book.seats[id]?.active === false),
      'シオとコハクを招き直してから相談してください。');
  }
  addEventListener('storage', changed);
  read();
  render();
  return {
    roster: () => Object.entries(book.seats)
      .filter(([id,seat]) => seat.active && (locals.includes(id) || repliedSinceJoin(seat)))
      .map(([id]) => ({ name: people[id].name + (outside.includes(id) ? '（未確認）' : ''), district: people[id].district })),
    consult,
    ticket(sample) {
      available();
      const to = book.pending?.to ?? null;
      const trials = book.seats[to ?? 'kohaku']?.history.filter(r => r.kind === 'verify') ?? [];
      return consultation(sample, trials, book.revision, to, to ? book.current?.plan ?? 0 : 0);
    },
    receiveTicket(ticket, text, sample) {
      available();
      check(ticket.recipient === (book.pending?.to ?? null), '担当が変わりました。新しい相談票を作ってください。');
      const reply = ticket.accept(text, sample, book.revision);
      if (ticket.recipient) reply.messages[0].name = people[ticket.recipient].name + '宛の回答（本人未確認）';
      edit(b => remember(b, observe(sample), reply, 'ticket'), engines.ticket+' ・ 案'+reply.plan);
      return reply;
    },
    canReview:()=>owner() && macOrigin(location) && !book.pending &&
      locals.every(id=>book.seats[id]?.active),
    // This is a read-only second opinion. Never replace the exact proposal
    // which the owner armed, or let a review delay its measurement receipt.
    async review(sample, signal) {
      check(this.canReview(), 'このMacの相談役が在席していません。');
      const results=book.seats.kohaku.history.filter(r=>r.kind==='verify');
      const reply=await advise('apple',observe(sample),results,signal);
      check(this.canReview(),'相談役が退出しました。');
      return methods[reply.plan];
    },
    record(result) {
      if (!owner() || damaged || job) return false;
      try { return edit(b => resultFor(b, result), 'この住人の記録を更新しました。'); }
      catch (error) { notice.textContent = error.message; return false; }
    },
    refresh: render,
    destroy() {
      stopped = true;
      job?.abort();
      removeEventListener('storage', changed);
      root.remove();
    }
  };
}
