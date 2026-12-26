import { check, engines, findings, methods, number, observe, outside, time, uuid } from './residents-model.mjs';

export const shelf = 'kagiroi.dawn.residents.v1';
// Shio and Kohaku come from 記憶を編む街. Outside names label invitations,
// never identities, connected accounts or grants to run a tool.
export const locals = ['shio', 'kohaku'];
export { outside };
export const people = {
  shio:   { name: 'シオ',   district: 5, role: '兎の地図職人', skill: '慎重に同じ描画を探す' },
  kohaku: { name: 'コハク', district: 2, role: '狐の配達員',   skill: '好奇心を生かして転送を減らす' },
  muse:   { name: 'Muse',   district: 2, role: '観察役', skill: '見た目と手触りを重視' },
  codex:  { name: 'Codex',  district: 2, role: '設計役', skill: '少ない手数で改良' },
  claude: { name: 'Claude', district: 5, role: '点検役', skill: '境界条件を慎重に確認' },
  human:  { name: '友人',   district: 2, role: '協力者', skill: '使い手の視点で選ぶ' }
};
export const actions = {
  join: '招待', leave: '退出', take: '担当を引き受けた', pass: '担当を渡した',
  report: '提案を受け取った（本人未確認）', observe: '描画を調査', propose: '設計を提案',
  verify: '独立試験', adopt: '所有者が採用'
};
export const emptyBook = () => ({ revision: null, seats: {}, pending: null, current: null });
const exact = (v, shape) => v && typeof v === 'object' && !Array.isArray(v)
  && Object.keys(v).length === shape.split(' ').length
  && shape.split(' ').every(k => Object.hasOwn(v,k));
const sources = [...Object.keys(engines), 'manual', 'display', 'owner'];

export function readBook(raw) {
  if (raw === null) return emptyBook();
  check(typeof raw === 'string' && raw.length <= 100000);
  const b = JSON.parse(raw);
  check(exact(b, 'current pending revision seats') && uuid(b.revision)
    && b.seats && typeof b.seats === 'object' && !Array.isArray(b.seats));
  for (const [key, seat] of Object.entries(b.seats)) {
    check(Object.hasOwn(people, key) && exact(seat, 'active history') && typeof seat.active === 'boolean'
      && Array.isArray(seat.history) && seat.history.length <= 24);
    for (const e of seat.history) {
      check(exact(e, 'after at before finding kind pixels plan run source') && Object.hasOwn(actions, e.kind)
        && typeof e.kind === 'string' && sources.includes(e.source) && number(e.at, 1, 8640000000000000) && (e.run === null || uuid(e.run))
        && number(e.plan, 0, 3) && (e.finding === null || findings.includes(e.finding)));
      if (e.kind === 'verify' || e.kind === 'adopt') {
        check(uuid(e.run) && e.plan > 0 && time(e.before) && time(e.after) && typeof e.pixels === 'boolean');
      } else check(e.before === null && e.after === null && e.pixels === null);
    }
  }
  if (b.pending !== null) {
    const p = b.pending;
    check(exact(p, 'id plan to') && uuid(p.id) && number(p.plan, 0, 3) && outside.includes(p.to)
      && b.seats[p.to]?.active);
  }
  if (b.current !== null) {
    const q = b.current;
    check(exact(q, 'author finding members mode plan sample') && number(q.plan, 1, 3)
      && ['resident', 'guest', 'local-model'].includes(q.author) && sources.includes(q.mode)
      && (q.finding === null || findings.includes(q.finding))
      && Array.isArray(q.members) && q.members.length > 0 && q.members.length <= 2
      && q.members.every(k => Object.hasOwn(people,k) && b.seats[k])
      && exact(q.sample, 'before bytes region run samples unchanged'));
    observe(q.sample);
  }
  return b;
}

function note(b, id, kind, source, { run = null, plan = 0, finding = null, before = null,
  after = null, pixels = null } = {}) {
  const history = b.seats[id].history;
  history.unshift({ at: Date.now(), kind, source, run, plan, finding, before, after, pixels });
  if (history.length > 24) history.length = 24;
}

export function join(b, keys) {
  for (const key of keys) {
    check(Object.hasOwn(people, key));
    if (b.seats[key]?.active) continue;
    b.seats[key] ??= { active: false, history: [] };
    b.seats[key].active = true;
    note(b, key, 'join', 'owner');
  }
}

export function handoff(b, key = null) {
  if (b.pending) note(b, b.pending.to, 'pass', 'owner', { run: b.current?.sample.run });
  b.pending = null;
  if (key) {
    check(outside.includes(key) && b.seats[key]?.active, '先に招待してください。');
    b.pending = { id: crypto.randomUUID(), to: key, plan: 0 };
    note(b, key, 'take', 'owner', { run: b.current?.sample.run });
  }
}

export function leave(b, key) {
  check(Object.hasOwn(people, key) && b.seats[key]?.active);
  if (b.pending?.to === key) handoff(b);
  b.seats[key].active = false;
  note(b, key, 'leave', 'owner');
}

export function invitation(b) {
  const { id, to } = b.pending;
  const { name, role, skill } = people[to];
  const q = b.current;
  return [
    'Kagiroi「街の渋滞を直す」担当 ' + name + '（' + role + '・' + skill + '）',
    '担当者へ渡す作業メモです。招待コードや操作許可は含みません。',
    q ? '直近の観測は' + q.sample.samples + '回。絵が同じだったのは' + q.sample.unchanged
        + '回、絵が変わったのは' + q.sample.region + '回、1画面' + q.sample.bytes
        + 'バイト。前の提案は案' + q.plan + 'です。' : '対象はDawnのメモ編集に伴うDisplayOSの画面更新です。',
    methods.slice(1).map((name, i) => '案' + (i + 1) + ' ' + name).join(' ／ '),
    '候補を1つ選び、次のJSONのplanを1、2、3のいずれかにして返信してください。ツールの実行やファイル変更は不要です。',
    JSON.stringify({ id, plan: 3 })
  ].join('\n');
}

// Only a role and the bounded challenge leave this tab. In particular, keep
// the manual reply ID, observation run and names of previous contributors local.
export function assignmentText(ticket) {
  const { name, role, skill } = people[ticket.recipient];
  return [
    'Kagiroi「街の渋滞を直す」 ' + name + ' へ',
    role + 'として「' + skill + '」を意識し、メモの描画を改善する案を1つ提案してください。',
    '入力は次の集計値だけです。ツールの使用、ファイル変更や設定の操作は不要です。',
    ticket.paper,
    'samplesは操作数、unchangedは同じ絵、regionは絵が変わった回数。bytesは1画面のバイト数、beforeは描画時間の中央値（ms）。',
    'priorは前の案、learnedは手元の試験からの推奨です。0は記録なし。',
    '診断は repeated（同じ絵の転送）、localized（一部の変化）、background（背景の描き直し）のどれかです。',
    methods.slice(1).map((name,i) => '案'+(i+1)+' '+name).join(' ／ '),
    '次の行の〈診断〉を英単語、〈案〉を半角数字1〜3に置き換え、その1行だけを返信してください。',
    ticket.prefix+'〈診断〉-〈案〉'
  ].join('\n');
}

export function receive(b, text) {
  // An exact spelling prevents duplicate JSON keys and executable/prose fields.
  const m = typeof text === 'string' && text.length <= 160
    && /^\s*\{\s*"id"\s*:\s*"([0-9a-f-]{36})"\s*,\s*"plan"\s*:\s*([123])\s*\}\s*$/.exec(text);
  check(m && b.pending?.id === m[1] && b.pending.plan === 0, '今回の依頼に対する未使用の返信だけを貼ってください。');
  b.pending.plan = Number(m[2]);
  note(b, b.pending.to, 'report', 'manual', { run: b.current?.sample.run, plan: b.pending.plan });
}

export function remember(b, sample, reply, mode) {
  const members = b.pending ? [b.pending.to] : locals.filter(id => b.seats[id]?.active);
  if (!members.length) return false;
  const { author, plan, finding = null } = reply;
  b.current = { author, plan, finding, sample, mode, members };
  for (const id of members) {
    if (b.pending && mode === 'ticket') note(b, id, 'report', mode, { run: sample.run, plan, finding });
    note(b, id, id === 'shio' ? 'observe' : 'propose', mode, { run: sample.run, plan, finding });
  }
  if (b.pending) handoff(b);
  return true;
}

export function resultFor(b, result) {
  const { observationRun, run, before, after, plan, pixels, adopted } = result;
  const q = b.current;
  if (!q || q.sample.run !== (observationRun ?? run) || q.plan !== plan) return false;
  check(uuid(run) && time(before) && time(after) && typeof pixels === 'boolean' && typeof adopted === 'boolean'
    && (!adopted || pixels), '今回の比較結果を照合できません。');
  let changed = false;
  for (const id of q.members) {
    const seat = b.seats[id];
    if (!seat.active) continue;
    const previous = seat.history.filter(e => e.run === run);
    const entry = { run, before, after, plan, pixels, finding: q.finding };
    const tested = previous.find(e => e.kind === 'verify');
    if (tested) check(Object.entries(entry).every(([k,v]) => tested[k] === v), 'この試験の記録は変更できません。');
    else { note(b, id, 'verify', 'display', entry); changed = true; }
    if (adopted && !previous.some(e => e.kind === 'adopt')) {
      note(b, id, 'adopt', 'owner', entry);
      changed = true;
    }
  }
  return changed;
}
