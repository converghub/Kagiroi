// Input belongs to checkMorning. Only the two transfer settings and their
// experimental history cross into the council. No source text is executed.
const exponents = Array.from({ length: 17 }, (_, i) => i + 1);
const sites = [0, 1];
const digest = value => typeof value === 'string' && /^[0-9a-f]{64}$/.test(value);
const seat = actor => ['human', 'muse', 'codex', 'claude'].includes(actor);
const samePair = (a, b) => Array.isArray(a) && a.length === 2 && sites.every(i => a[i] === b[i]);
function requireValue(ok, message = '朝報のソースと試験記録が対応していません。') {
  if (!ok) throw Error(message);
}

const compiled=program=>program.startsWith('// KGLS3 ') ||
  (program.startsWith('// KGLS4 ') && program.includes('\n// layout '));

function readPlan(program) {
  const line = program.match(/\nkagiroi_transfer_plan:\nmovz x0, #([1-9]\d{0,4})\nret\n/);
  if (program.startsWith('// KGLS1 ')) {
    requireValue(!line);
    return [0, 0];
  }
  requireValue(line && (program.startsWith('// KGLS2 ') || compiled(program)));
  const code = Number(line[1]);
  const order = [code & 255, code >> 8];
  requireValue(order.every(n => n <= 17));
  return order;
}

// Recompute the vote from both runs without using the recorded scores.
// A failed memory or presentation check vetoes even a fast transfer.
function judge(offer, control, site) {
  const ratio = (value, reference) => Math.floor((value * 1000 + reference - 1) / reference);
  if (offer.rss - control.rss > 65536) return { score: 65535, reason: 'メモリ' };
  if (offer.gap > Math.max(67, control.gap * 1.5)) return { score: 65535, reason: '表示間隔' };
  const cost = ratio(offer.ticks[site], control.ticks[site]);
  const total = ratio(offer.total, control.total);
  return { score: Math.min(65534, Math.max(cost, total)), reason: cost > total ? '転送' : '全体' };
}

function recount(event, order, masks) {
  const { site, excluded, offers, scores, runs, winner } = event;
  requireValue(sites.includes(site) && samePair(excluded, masks) && offers.length === 3
    && samePair(runs[0].order, order));
  const votes = offers.map((text, i) => {
    const plan = readPlan(text);
    const exponent = plan[site];
    const pair = [runs[i + 2], runs[7 - i]];
    requireValue(exponents.includes(exponent) && exponent !== order[site] && !(masks[site] & (1 << exponent))
      && plan[1 - site] === order[1 - site] && pair.every(run => samePair(run.order, plan)));
    masks[site] |= 1 << exponent;
    const checks = pair.map((run, j) => judge(run, runs[j ? 8 : 1], site));
    const ratios = checks.map(check => check.score);
    requireValue(samePair(scores[i], ratios));
    const worst = Math.max(...ratios);
    return { i, exponent, ratios, worst, sum: ratios[0] + ratios[1],
      reason: checks[ratios.indexOf(worst)].reason };
  });
  const eligible = votes.filter(v => v.worst <= 950);
  eligible.sort((a, b) => a.sum - b.sum || a.worst - b.worst || a.i - b.i);
  requireValue((eligible[0]?.i ?? null) === winner);
  return { site, winner, votes, observation: runs[0], generation: event.parent };
}

// Probe a gap instead of presuming shorter transfers are always faster.
// Prefer room in both sites. Equal gaps favor smaller working sets.
function gaps(order, masks) {
  const remaining = sites.map(i => exponents.filter(n => n !== order[i] && !(masks[i] & (1 << n))));
  const choices = [];
  for (const exponent of exponents) {
    const usable = sites.filter(i => remaining[i].length >= 3 && remaining[i].includes(exponent));
    if (!usable.length) continue;
    const markers = [0, ...exponents.filter(n => usable.some(i => !remaining[i].includes(n))), 18];
    const distance = Math.min(...markers.map(n => Math.abs(exponent - n)));
    choices.push({ exponent, usable, distance });
  }
  return choices;
}

export function councilReview(record) {
  const { id, data } = record;
  const { initialExcluded, initialHigh, report } = data;
  requireValue(digest(id) && data.schema === 'kagiroi.dawn.morning.v2' && data.acceptance_eligible === false
    && data.release_proof === false && data.direct_merge === false && data.role === 'diagnostic_fallback'
    && Array.isArray(initialExcluded) && initialExcluded.length === 2 && report[0]?.action === 'boot'
    && initialExcluded.every(n => Number.isInteger(n) && n >= 0 && n <= 262142 && !(n & 1))
    && Number.isInteger(initialHigh) && initialHigh >= data.generation && initialHigh <= 65535);
  const masks = [...initialExcluded];
  let order = readPlan(data.initial), parent = data.initialDigest, generation = data.generation;
  let high = initialHigh, repair = null, restored = 0;
  const trials = [];
  for (const event of report) {
    requireValue(digest(event.source) && event.parent === generation);
    if (event.action === 'round' && !event.exhausted) trials.push(recount(event, order, masks));
    if (event.action === 'repair') repair = { expected: event.expected, observed: event.observed };
    restored += event.runs.reduce((sum, run) => sum + (run.rollbacks || 0), 0);
    if (event.action !== 'boot' && !event.exhausted) high += event.action === 'repair' ? 2 : 1;
    if (event.program) {
      requireValue(event.generation === high && event.source !== parent
        && (event.action === 'repair' || event.action === 'learn' && compiled(event.program)
          && event.program.startsWith('// KGLS4 ') === Boolean(event.synthesis?.allocation)
          && samePair(readPlan(event.program), order) || event.action === 'round' && event.program === event.offers[event.winner]));
      order = readPlan(event.program);
      parent = event.source;
      generation = event.generation;
    } else requireValue(event.source === parent && event.generation === generation
      && !(event.action === 'round' && !event.exhausted && event.winner !== null));
  }
  const choices = high >= 65533 ? [] : gaps(order, masks);
  const recommended = choices.slice().sort((a, b) => b.usable.length - a.usable.length
    || b.distance - a.distance || a.exponent - b.exponent)[0];
  return { id, parent, generation, order, trials, repair, restored, choices, recommended,
    tried: masks.map(mask => exponents.filter(n => mask & (1 << n))) };
}

export function planPreview(order, site, exponent) {
  const next = [...order];
  next[site] = exponent;
  return 'movz x0, #' + (next[0] + 256 * next[1]);
}

// A ticket is correlation, not authentication. Keep one per seat in this
// tab, scoped to one checked report. Only coarse numeric facts leave the UI.
function invitation(review, actor, ticket) {
  const last = review.trials.at(-1);
  const survey = {
    order: review.order, allowed: review.choices.map(c => c.exponent),
    last: last ? { site: last.site, samples: last.votes.map(v => [v.exponent, ...v.ratios]) } : null
  };
  return [
    'Kagiroi の転送実験で次に試す指数を allowed から一つ選んでください。転送単位は 32 × 2^指数 バイトです。',
    'order は受信・退避の現行指数（0 は標準）。試験箇所はゲストが決めます。',
    'last は直近の試験。site は 0 が受信、1 が退避。samples は指数と正順・逆順の所要時間比です。',
    '現行を 1000 として両方 950 以下が条件です。65535 はメモリまたは表示間隔の超過です。',
    JSON.stringify(survey),
    '〈整数〉を置き換えた JSON だけを返信してください。',
    JSON.stringify({ schema: 'kagiroi.transfer.reply.v1', ticket, actor, exponent: 'n' }).replace('"n"', '〈整数〉')
  ].join('\n');
}

function parseReply(text) {
  const bad = '返信は相談票の末尾と同じ形式の JSON にしてください。';
  // No escaped keys, duplicate fields, nested data or rounded fractions.
  requireValue(typeof text === 'string' && text.length <= 512 && !/[^ -~\t\r\n]|\\/.test(text)
    && text.split(':').length === 5 && /"exponent"\s*:\s*(?:[1-9]|1[0-7])\s*[,}]/.test(text), bad);
  let reply;
  try { reply = JSON.parse(text); } catch { throw Error(bad); }
  requireValue(reply?.schema === 'kagiroi.transfer.reply.v1' && seat(reply.actor)
    && typeof reply.ticket === 'string' && exponents.includes(reply.exponent), bad);
  return reply;
}

export function openCouncil(review) {
  const seats = new Map(), tickets = new Map();
  function add(actor, exponent) {
    requireValue(!seats.has(actor), '同じ参加者の提案は一つまでです。');
    requireValue(review.choices.some(c => c.exponent === exponent), 'この指数は試せません。未試行の候補を選んでください。');
    tickets.delete(actor);
    seats.set(actor, exponent);
  }
  if (review.recommended) add('local', review.recommended.exponent);
  return {
    entries: () => Array.from(seats, ([actor, exponent]) => ({ actor, exponent })),
    propose(exponent) { add('human', exponent); },
    withdraw(actor) {
      requireValue(seat(actor));
      seats.delete(actor);
      tickets.delete(actor);
    },
    invite(actor) {
      requireValue(seat(actor) && !seats.has(actor) && review.choices.length, 'この参加者には依頼できません。');
      const ticket = crypto.randomUUID();
      tickets.set(actor, ticket);
      return invitation(review, actor, ticket);
    },
    accept(text) {
      const { actor, ticket, exponent } = parseReply(text);
      requireValue(tickets.get(actor) === ticket, 'この朝報で発行した未使用の相談票と、返信の宛先や番号が一致しません。');
      add(actor, exponent);
      return actor;
    },
    exportChoice(actor) {
      const participants = this.entries();
      const choice = participants.findIndex(p => p.actor === actor);
      requireValue(choice >= 0, '次の実験に渡す案を一つ選んでください。');
      return JSON.stringify({ schema: 'kagiroi.transfer.advice.v1', parent: review.parent, participants, choice });
    }
  };
}
