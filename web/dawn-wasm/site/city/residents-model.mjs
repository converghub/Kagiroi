// Display observations are copied field by field. A run identifier never goes
// to a model. A resident can suggest exactly one of three built-in policies.
export const methods = ['未選択', '背景を再利用', '変化した領域を再描画', '変化した領域だけ再描画・転送'];
export const findings = ['repeated', 'localized', 'background'];
export const outside = ['muse', 'codex', 'claude', 'human'];
export const engines = {
  search: '端末内の学習と探索',
  ticket: '相談票の回答・本人未確認',
  apple: 'このMacの言語モデル',
  pair: 'Macで調査・端末内の別モデルで設計',
  browser: 'ブラウザ内の言語モデル'
};
export const uuid = value => typeof value === 'string'
  && /^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/.test(value);
export const number = (v, lo = 0, hi = 4096) => Number.isInteger(v) && v >= lo && v <= hi;
export const time = v => Number.isFinite(v) && v >= 0 && v <= 60000;
export function check(ok, error = '計測の形式を確認してください。') {
  if (!ok) throw Error(error);
}
export function observe({ run, before, bytes, samples, unchanged, region }) {
  check(uuid(run) && time(before) && number(bytes, 1, 16777216) && number(samples, 1)
    && number(unchanged, 0, samples) && number(region, 0, samples));
  return { run, before, bytes, samples, unchanged, region };
}

// One observer identifies the type of work that dominates this replay.
// The designer independently refines a three-arm policy from its outcomes.
function investigate({ samples, unchanged, region }) {
  if (unchanged >= region && unchanged >= samples / 4) return 'repeated';
  return region >= samples / 4 ? 'localized' : 'background';
}
export function choose(finding, outcomes, bytes) {
  const prior = {
    repeated: [0.12, 0.48, 0.72],
    localized: [0.14, 0.55, 0.67],
    background: [0.3, 0.1, 0.08]
  }[finding];
  const score = prior.map((v, i) => {
    let total = i === 2 && bytes < 65536 ? v * 0.6 : v;
    let count = 1;
    for (const r of outcomes) {
      if (r.finding !== finding || r.plan !== i + 1) continue;
      // A pixel mismatch is never a positive reward. Rejection by the
      // owner does not itself change measured render performance.
      // Nothing was learned about speed if the clock did not move at all.
      total += !r.pixels ? -1 : r.before ? Math.max(-1, 1 - r.after / r.before) : 0;
      count++;
    }
    return total / count;
  });
  return score.indexOf(Math.max(...score)) + 1;
}

export function macOrigin({ protocol, hostname, port }) {
  return protocol === 'http:' && hostname === '127.0.0.1' && Boolean(port);
}
async function macAdvice(input, signal, paired) {
  check(macOrigin(location), 'Mac版の専用サーバーから開いてください。');
  const response = await fetch('/__kagiroi_local__/residents'+(paired?'/pair':''), {
    method: 'POST', mode: 'same-origin', redirect: 'error', credentials: 'omit',
    referrerPolicy: 'origin', cache: 'no-store', signal,
    headers: { 'Content-Type': 'application/json', 'X-Kagiroi-Consult': 'residents-v1' },
    body: JSON.stringify(input)
  });
  check(response.ok && response.headers.get('content-type') === 'application/json'
    && number(Number(response.headers.get('content-length')), 1, 4096),
  'このMacの相談窓口を確認できません。専用サーバーを起動するか、端末内の探索を選んでください。');
  const reply=await response.json();
  if (paired) check(reply?.designer==='llama.cpp' && reply.learned===input.learned,
    '端末内の別モデルへの引き継ぎを確認できません。');
  return reply;
}

async function browserAdvice(input, signal) {
  const model = globalThis.LanguageModel;
  const options = { expectedInputs: [{ type: 'text', languages: ['en'] }],
    expectedOutputs: [{ type: 'text', languages: ['en'] }] };
  check(model && await model.availability(options) === 'available',
    'このブラウザに利用可能な言語モデルがありません。端末内の探索を選んでください。');
  // Two sessions. Transfer a bounded diagnosis, never the investigator's prose.
  async function ask(prompt) {
    signal.throwIfAborted();
    const session = await model.create({ ...options, signal });
    try { return (await session.prompt(prompt, { signal })).trim(); }
    finally { session.destroy(); }
  }
  const evidence = JSON.stringify(input);
  const finding = await ask('You are Shio, a cautious mapmaker. Determine the dominant redundant display work. '
    + 'Answer only repeated for unchanged frames, localized to test regional rendering when frames differ, or background for other work. ' + evidence);
  check(findings.includes(finding), 'ブラウザの調査結果を読み取れませんでした。');
  const plan = await ask('You are Kohaku, a courier. Shio observed ' + finding + '. '
    + 'Choose a rendering trial. 1 reuse background, 2 redraw changed regions with full transfer, '
    + '3 redraw and transfer only changed regions. learned is a prior recommendation, or 0 if none. '
    + 'Answer only 1, 2 or 3. ' + evidence);
  check(/^[123]$/.test(plan), 'ブラウザの設計案を読み取れませんでした。');
  return { finding, received: finding, plan: Number(plan) };
}

function brief(current, outcomes) {
  const { samples, unchanged, bytes, region, before } = current;
  const category = investigate(current);
  const previous = outcomes.filter(o => o.finding === category);
  const learned = choose(category, previous, bytes);
  const input = { samples, unchanged, region, bytes, before, learned: previous.length ? learned : 0 };
  return { input, previous, category, learned };
}

export async function advise(mode, current, outcomes, signal) {
  const { input, previous, category, learned } = brief(current, outcomes);
  const { samples, unchanged, bytes, region } = input;
  let answer;
  if (mode === 'search') answer = { finding: category, received: category, plan: learned };
  else if (mode === 'apple' || mode === 'pair') answer = await macAdvice(input, signal, mode==='pair');
  else if (mode === 'browser') answer = await browserAdvice(input, signal);
  signal.throwIfAborted();
  check(findings.includes(answer?.finding) && answer.received === answer.finding && number(answer.plan, 1, 3),
    '引き継いだ調査内容と提案を照合できません。');
  const { finding, plan } = answer;
  const facts = {
    repeated: samples + '回のうち、絵が同じだったのは' + unchanged + '回でした。',
    localized: samples + '回のうち、絵が変わったのは' + region + '回でした。',
    background: '毎回' + Math.round(bytes / 1024) + ' KiBの画面を転送しています。'
  };
  const line = text => typeof text === 'string' && [...text].length <= 161
    && !/[\p{Cc}\p{Cf}<>]/u.test(text) ? text : '';
  return {
    plan, finding, author: mode === 'search' ? 'resident' : 'local-model',
    messages: [
      { name: 'シオ', text: facts[finding] + (line(answer.investigation) || 'コハク、運び方を見直せるかな。') },
      { name: 'コハク', text: (line(answer.design) || (mode==='pair'?'別の端末内モデルでシオの調査を引き継いだよ。':'シオの調査を引き継いだよ。'))
        + (previous.length ? '過去の試験' + previous.length + '件を参考に、' : '')
        + '案' + plan + '「' + methods[plan] + '」を比べよう。' }
    ]
  };
}

// The request is intentionally ephemeral. Its checksum identifies an exact
// challenge, not a model or an author. No answer can carry code or a grant.
export async function consultation(current, outcomes, revision, recipient = null, prior = 0) {
  const sample = observe(current);
  const { input } = brief(sample, outcomes);
  const issued = Math.floor(Date.now()/1000), expires = issued + 900;
  check((recipient === null && prior === 0) || (outside.includes(recipient) && number(prior,0,3)));
  // The local GGUF tool accepts only display.v1. A named invitation binds the
  // recipient and previous proposal to a different digest, without a roster ID.
  const id = crypto.randomUUID();
  const paper = JSON.stringify(recipient
    ? { schema:'kagiroi.display.invite.v1', id, expires, recipient, prior, input }
    : { schema:'kagiroi.display.v1', id, expires, input });
  const hash = await crypto.subtle.digest('SHA-256', new TextEncoder().encode(paper));
  const digest = Array.from(new Uint8Array(hash), b=>b.toString(16).padStart(2,'0')).join('');
  let used = false;
  return Object.freeze({
    paper, expires, recipient, prefix:'KGA1-'+digest+'-',
    close() { used = true; },
    accept(answer, active, key) {
      const now = Math.floor(Date.now()/1000);
      check(!used && key === revision && now >= issued && now < expires
        && JSON.stringify(observe(active)) === JSON.stringify(sample),
      '相談票が無効になりました。新しい相談票を作ってください。');
      const match = typeof answer === 'string' && answer.length <= 100
        && /^KGA1-([0-9a-f]{64})-(repeated|localized|background)-([123])$/.exec(answer.trim());
      check(match && match[1] === digest,'今回の相談票に対応する KGA1 の回答だけを貼ってください。');
      used = true;
      const finding = match[2], plan = Number(match[3]);
      const topic = { repeated:'同じ絵の転送', localized:'一部分の変化', background:'背景の描き直し' };
      return { author:'guest', plan, finding, messages:[
        { name:'相談票の回答', text: topic[finding]+'に注目して、案'+plan+'「'+methods[plan]+'」を試します。'
          +'回答者は特定できません。速さと画素はこの街で確かめます。' }
      ] };
    }
  });
}
