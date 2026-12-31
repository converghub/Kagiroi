// Checks of web/task_view.js, run by tests/host_api.rs under Node with
// nothing but the module itself: how recorded steps are judged and listed
// (current and older records), that the step list, summaries, evaluation
// list and approval card read one verification outcome, and that a request
// keeps the verification profile its composer showed (changeable when that
// profile is no longer offered). Given web/task_api.js as a second module, it
// also checks the owner passkey client (#445) against a fake server and browser.
'use strict';
const assert = require('node:assert/strict');
const fs = require('node:fs');
const vm = require('node:vm');

const window = {};
vm.runInNewContext(fs.readFileSync(process.argv[2], 'utf8'), { window }, { filename: 'task_view.js' });
const V = window.KagiroiTaskView;
let checks = 0;
function check(name, fn) {
  try { fn(); } catch (error) { console.error('FAIL ' + name); throw error; }
  checks++;
}

const exited = code => ({ outcome: 'exited', exit_code: code, child_reaped: true });
// A record of the steps in order, each started and completed with its receipt.
function record(state, profile, steps) {
  const events = [];
  let sequence = 1;
  for (const [step, receipt] of steps) {
    events.push({ sequence: sequence++, payload: { type: 'step_started', step } });
    if (receipt) events.push({ sequence: sequence++, payload: { type: 'tool_completed', step, receipt } });
  }
  return { state, request: { viewOf: 'agent', agent: { adapter: 'codex_cli', profile } }, events };
}
const RECEIPTS = {
  materialize: { outcome: 'applied' }, 'materialize-verify': { outcome: 'applied' },
  toolchain: { outcome: 'resolved' }, dependencies: { outcome: 'prepared' },
  'agent-dependencies': { outcome: 'matched' }, 'verify-dependencies': { outcome: 'matched' },
};

check('recorded steps and commands are judged by what they recorded', () => {
  const task = record('completed', 'rust_cargo_test', []);
  const step = id => ({ id });
  assert.equal(V.judge(step('materialize'), { outcome: 'applied' }, task), true);
  assert.equal(V.judge(step('materialize'), exited(0), task), true);
  assert.equal(V.judge(step('materialize'), exited(1), task), false);
  assert.equal(V.judge(step('materialize'), { outcome: 'blocked' }, task), false);
  assert.equal(V.judge(step('cycle-record'), { outcome: 'passed' }, task), true);
  assert.equal(V.judge(step('cycle-record'), { outcome: 'blocked', reason: 'development_cycle_broker_refused:78' }, task), false);
  assert.equal(V.judge(step('toolchain'), { outcome: 'resolved' }, task), true);
  assert.equal(V.judge(step('cycle'), { outcome: 'exited', exit_code: 0, child_reaped: false }, task), false);
});

const offering = available => ({
  capabilities: {
    verification_profiles: [
      { profile: 'rust_cargo_test', available: true },
      available
        ? { profile: 'kagiroi_development_cycle', available: true }
        : { profile: 'kagiroi_development_cycle', available: false, reason: 'canonical_lanes_root_not_configured' },
    ],
  },
});

check('a shown profile is kept and refused, never switched', () => {
  // Shown while offered, then the server stopped offering it.
  const pinned = V.shownProfile(offering(true), undefined);
  assert.equal(V.shownProfile(offering(false), pinned), 'kagiroi_development_cycle');
  assert.equal(V.profileRefusal(offering(false), pinned), 'canonical_profile_unavailable:canonical_lanes_root_not_configured');
  assert.equal(V.profileRefusal(offering(true), pinned), null);
  // A user's choice of cargo test stays when the cycle is offered.
  assert.equal(V.shownProfile(offering(true), 'rust_cargo_test'), 'rust_cargo_test');
  assert.equal(V.profileRefusal(offering(true), 'rust_cargo_test'), null);
  assert.equal(V.profileRefusal(offering(true), 'other'), 'verification_profile_unknown');
});

// A development-cycle Task that ran every step: the cycle's flight, then its
// checked record, either passed or blocked with a reason.
function canonicalRecord(state, cycleExit, checked) {
  const receipts = { ...RECEIPTS, materialize: exited(0), 'materialize-verify': exited(0), 'cycle-record': checked };
  const ids = [...V.canonicalSteps().map(s => s.id)];
  return record(state, 'kagiroi_development_cycle', ids.map(id => [id, id === 'cycle' ? exited(cycleExit) : receipts[id] || exited(0)]));
}
// What each view says about verification, from one record.
function views(task) {
  const steps = V.analyze(task);
  const detail = Object.fromEntries([...steps].filter(s => ['cycle', 'cycle-record', 'verify', 'reproduce'].includes(s.id)).map(s => [s.id, s.status]));
  return { detail, summary: V.verificationOf(task, steps), evaluation: V.evaluationOf(task, steps), approval: V.approvalVerificationText(task, steps) };
}

check('a passed development cycle reads as verified everywhere', () => {
  const v = views(canonicalRecord('awaiting_approval', 0, { outcome: 'passed', cycle_id: 'c1' }));
  assert.deepEqual({ ...v.detail }, { cycle: 'done', 'cycle-record': 'done' });
  assert.equal(v.summary.status, 'done');
  assert.equal(v.summary.label, '正規cycleで検証');
  assert.equal(v.evaluation.verdict, 'pass');
  assert.equal(v.evaluation.ok + '/' + v.evaluation.of, '1/1');
  assert.equal(v.evaluation.rp, null);
  assert.equal(v.approval, '正規cycleで検証 · 正規cycle 成立');
});

check('a blocked development cycle reads as not verified everywhere, with its reason', () => {
  const reason = 'development_cycle_blocked:INVALIDATED_GATE_FAILED';
  // The broker exits 0 but the record is refused ...
  const refused = views(canonicalRecord('failed', 0, { outcome: 'blocked', reason }));
  assert.deepEqual({ ...refused.detail }, { cycle: 'done', 'cycle-record': 'fail' });
  // ... or the cycle's own flight fails and the record says why.
  const failed = views(canonicalRecord('failed', 78, { outcome: 'blocked', reason: 'development_cycle_broker_refused:78' }));
  assert.deepEqual({ ...failed.detail }, { cycle: 'fail', 'cycle-record': 'fail' });
  for (const [v, why] of [[refused, reason], [failed, 'development_cycle_broker_refused:78']]) {
    assert.equal(v.summary.status, 'fail');
    assert.equal(v.summary.reason, why);
    assert.equal(v.evaluation.verdict, 'fail');
    assert.equal(v.approval, '正規cycleで検証 · 正規cycle 不成立（' + why + '）');
  }
});

// The CLI's model list as /context passes it on: gpt-a is the default.
const models = (answer) => ({ capabilities: { agent_models: answer } });
const offer = models({
  available: true, default: { id: 'gpt-a', reasoning_effort: 'medium' },
  models: [
    { id: 'gpt-a', name: 'GPT-A', default_effort: 'medium', efforts: [{ effort: 'low' }, { effort: 'medium' }, { effort: 'high' }] },
    { id: 'gpt-b', name: 'GPT-B', default_effort: 'low', efforts: [{ effort: 'low' }, { effort: 'medium' }] },
  ],
  excluded_efforts: [{ effort: 'ultra', reason: 'multi_agent_disabled_for_tasks' }],
});

check('a model or effort the server does not offer is refused with its reason', () => {
  assert.equal(V.modelRefusal(offer, null), 'agent_model_required');
  assert.equal(V.modelRefusal(offer, { id: 'gpt-z', reasoning_effort: 'low', origin: 'picked' }), 'agent_model_not_offered');
  assert.equal(V.modelRefusal(offer, { id: 'gpt-b', reasoning_effort: 'high', origin: 'picked' }), 'agent_effort_not_offered');
  assert.equal(V.modelRefusal(offer, { id: 'gpt-a', reasoning_effort: 'ultra', origin: 'picked' }), 'agent_effort_not_available_for_tasks');
  const down = models({ available: false, reason: 'codex_model_catalog_unavailable' });
  assert.equal(V.modelRefusal(down, { id: 'gpt-a', reasoning_effort: 'low', origin: 'picked' }), 'agent_models_unavailable:codex_model_catalog_unavailable');
  assert.equal(V.shownModel(down, null), null, 'no offer, no default to show');
});

check('a record shows its pinned model and never reads an unreported one as matching', () => {
  const task = { request: { work: { kind: 'agent', model: { id: 'gpt-a', reasoning_effort: 'high', origin: 'picked' } } }, evidence: [] };
  assert.equal(V.modelOf(task).text, 'gpt-a · high');
  assert.equal(V.modelOf(task).observed, null, 'nothing ran yet');
  task.evidence.push({ schema: 'kagiroi.task.review.v1', agent: { cli_version: '0.167.0', model: { comparison: 'not_reported_by_cli', reported: { model: null, reasoning_effort: null } } } });
  const seen = V.modelOf(task);
  assert.equal(seen.cli_version, '0.167.0');
  assert.equal(seen.observed, '未観測（CLIが報告しない）');
  assert.doesNotMatch(seen.observed, /一致/);
  // A record made before requests pinned the model says so by having none.
  assert.equal(V.modelOf({ request: { work: { kind: 'agent' } } }).text, null);
});

// What GET /context looks like on a server with the agent adapter and the
// default profiles (the fields the capability rows read).
const CONTEXT = {
  repository: '/repo',
  limits: { max_request_body_bytes: 2097152, max_proposal_diff_bytes: 1048576 },
  capabilities: {
    task_runtime_available: true, task_store_available: true, approval_available: true, branch_reflection: 'create_only_local_ref',
    backend_transport_available: false, guest_actual: false, external_write_available: false, mcp_events_delivery: false,
    execution_domains: [{ id: 'host-sandbox', availability: 'per_task_admission_required' }],
    agent_adapter: { available: true, cli_version: '0.167.0' },
    agent_models: { available: true, default: { id: 'gpt-6.1-sol', reasoning_effort: 'low' }, models: [] },
    verification_profiles: [{ profile: 'rust_cargo_test', available: true }, { profile: 'kagiroi_development_cycle', available: false, reason: 'task_rejected: canonical_lanes_root_not_configured' }],
    storage_budget: { kind: 'admission_by_filesystem_free_space_not_a_quota', min_free_bytes: 4294967296, required_free_bytes_per_filesystem: 12884901888, slot_scratch_bytes: 8589934592 },
    failed_run_retention: { max_age_secs: 86400, max_bytes: 4294967296, max_tasks: 1 },
  },
};

check('a capability the server did not report is unavailable, never assumed', () => {
  for (const ctx of [null, {}, { capabilities: {} }]) {
    const rows = V.capabilityModel(ctx);
    assert.ok(rows.length >= 11);
    assert.ok(rows.every(r => r.state === 'unavailable'), JSON.stringify(rows.filter(r => r.state !== 'unavailable')));
    assert.ok(rows.every(r => typeof r.name === 'string' && typeof r.label === 'string' && typeof r.text === 'string'));
  }
  // The guest display has no capability in the server answer yet: no answer makes it available.
  const all = JSON.parse(JSON.stringify(CONTEXT));
  Object.assign(all.capabilities, { guest_actual: true, backend_transport_available: true, external_write_available: true, mcp_events_delivery: true });
  assert.equal(V.capabilityOf(all, 'screen').state, 'unavailable');
  assert.equal(V.capabilityOf(all, 'guest').state, 'available');
  assert.equal(V.capabilityOf(all, 'unknown-id'), null);
});

check('where a Task stands and what to do next are read from its record', () => {
  const task = (state, extra) => Object.assign({ task_id: 'task-1', state, cancel_requested: false, terminal_reason: null, request: { viewOf: 'agent', agent: { profile: 'rust_cargo_test' } }, evidence: [] }, extra || {});
  const now = (t, steps, extra) => V.nowOf(t, steps || [], extra);
  const approved = { events: [{ sequence: 9, payload: { type: 'approval_granted' } }] };
  // Waiting for the person: the diff first, then the approval. From a record only last
  // verified, or on a server without approvals, nothing can be approved.
  const review = task('awaiting_approval');
  assert.deepEqual([...now(review).actions], ['diff', 'approve']);
  assert.deepEqual([...now(review, [], { approvalAvailable: false }).actions], ['diff']);
  const stale = now(review, [], { lastConfirmedOnly: true });
  assert.equal(stale.kind, 'unverifiable');
  assert.ok(!stale.actions.includes('approve'));
  // After an approval the page neither says the source stays unchanged nor offers a stop
  // that would read as an undo; before one it is only a run.
  assert.equal(now(task('applying')).kind, 'running');
  assert.equal(now(task('applying', approved)).kind, 'applying');
  assert.ok(!now(task('applying', approved)).actions.includes('stop'));
  // A requested stop is not a stop.
  const stopping = now(task('executing', { cancel_requested: true }));
  assert.equal(stopping.kind, 'stopping');
  assert.ok(!stopping.actions.includes('stop') && stopping.text.includes('停止済みとは扱いません'));
  // Only a reflection record claims a branch.
  const reflection = { schema: 'kagiroi.task.reflection.v1', target_ref: 'refs/heads/kagiroi/fix', rollback: 'git update-ref -d refs/heads/kagiroi/fix' };
  assert.equal(now(task('completed')).kind, 'completed');
  assert.deepEqual([...now(task('completed', { evidence: [reflection] })).actions], ['diff', 'rollback']);
  // A result that cannot be settled is never offered a blind retry; after an approval a
  // branch may exist, and a source that changed is not reported as unchanged.
  const unknown = now(task('quarantined', { terminal_reason: 'effect_outcome_unknown' }));
  assert.ok(unknown.text.includes('自動では再実行しません'));
  assert.ok(!unknown.actions.some(a => /retry|rerun|approve/.test(a)));
  assert.ok(now(task('quarantined', approved)).text.includes('branchが作成されている可能性があります'));
  assert.ok(!now(task('failed', { terminal_reason: 'task_rejected: source_commit_drift' })).text.includes('原本は変わっていません'));
  // A state this page does not know is shown as unknown, not as success.
  assert.equal(now(task('teleported')).kind, 'unknown');
});

// A storage like the tab's sessionStorage.
function fakeStorage(failing) {
  const m = new Map();
  return {
    m,
    getItem: k => { if (failing) throw new Error('storage unavailable'); return m.has(k) ? m.get(k) : null; },
    setItem: (k, v) => { if (failing) throw new Error('quota'); m.set(k, String(v)); },
    removeItem: k => { if (failing) throw new Error('storage unavailable'); m.delete(k); },
  };
}

check('a change scope is kept whole or not at all, so a reload never widens it', () => {
  const KEY = 'scope';
  const keep = (store, text) => V.sessionKeep(store, KEY, text, V.SCOPE_TEXT_MAX, true);
  const restore = store => V.sessionRestore(store, KEY, V.SCOPE_TEXT_MAX);
  const store = fakeStorage();
  // Wherever a cut would fall, a directory boundary included, `src/narrow` never reads `src`.
  for (const length of [1014, 1015, V.SCOPE_TEXT_MAX - 11]) {
    const text = 'x'.repeat(length) + ' src/narrow';
    assert.equal(keep(store, text), true);
    assert.equal(restore(store), text);
  }
  // Over the bound nothing is stored, and an earlier value does not come back in its place.
  const over = 'x'.repeat(V.SCOPE_TEXT_MAX + 1);
  assert.equal(keep(store, 'src'), true);
  assert.equal(keep(store, over), false);
  assert.equal(restore(store), null);
  store.m.set(KEY, over);
  assert.equal(restore(store), null);
  // A write that fails also drops the older, possibly wider, value.
  keep(store, 'src');
  store.setItem = () => { throw new Error('quota'); };
  assert.equal(keep(store, 'src/narrow'), false);
  assert.equal(restore(store), null);
  assert.equal(keep(fakeStorage(true), 'src'), false);
});

// A clock, a timer queue and the page's own object: every request goes through
// poller.sync(), exactly as workbench.js wires it (`once` is one round trip that takes
// `cost` ms; `fail` makes it reject). There is no separate start: the first sync arms it.
function pollWorld() {
  const w = { now: 0, timers: [], seq: 0, visible: true, cost: 0, fail: false, runs: [], maxTimers: 0, inFlight: 0, maxInFlight: 0 };
  const setTimer = (fn, ms) => { const id = ++w.seq; w.timers.push({ id, at: w.now + ms, fn }); return id; };
  const clearTimer = id => { w.timers = w.timers.filter(t => t.id !== id); };
  const once = () => new Promise((resolve, reject) => {
    w.runs.push(w.now); w.inFlight++; w.maxInFlight = Math.max(w.maxInFlight, w.inFlight);
    // the round trip is not a poll timer: it is counted apart
    w.timers.push({ id: ++w.seq, at: w.now + w.cost, io: true, fn: () => { w.inFlight--; if (w.fail) reject(new Error('server_unreachable')); else resolve(); } });
  });
  w.poller = V.createPoller({ once, floor: 100, visible: () => w.visible, now: () => w.now, setTimer, clearTimer });
  w.sync = () => w.poller.sync().catch(() => {});
  // Advance the clock to `until`, firing timers in order and letting promise callbacks run.
  w.advance = async until => {
    for (;;) {
      for (let i = 0; i < 4; i++) await new Promise(r => setImmediate(r));
      w.maxTimers = Math.max(w.maxTimers, w.timers.filter(t => !t.io).length);
      const next = w.timers.filter(t => t.at <= until).sort((a, b) => a.at - b.at || a.id - b.id)[0];
      if (!next) break;
      w.timers = w.timers.filter(t => t.id !== next.id);
      w.now = next.at;
      next.fn();
    }
    w.now = until;
    for (let i = 0; i < 4; i++) await new Promise(r => setImmediate(r));
  };
  return w;
}
const pending = [];
function checkAsync(name, fn) { pending.push(fn().then(() => { checks++; }, error => { console.error('FAIL ' + name); throw error; })); }

checkAsync('explicit syncs during a request join it: one more round trip, never two at a time', async () => {
  const w = pollWorld();
  w.cost = 800;
  w.sync();
  await w.advance(3000);
  // each run starts 100 ms (the floor) after the previous one finished: 0, 900, 1800, 2700
  assert.deepEqual(w.runs, [0, 900, 1800, 2700]);
  // a request, an approval and the tab becoming visible during that poll start nothing
  // beside it: together they run once more when it has answered (so "ask again now" is
  // never dropped, and never multiplied)
  w.sync(); w.sync(); w.sync();
  await w.advance(3400);
  assert.deepEqual(w.runs, [0, 900, 1800, 2700]);
  await w.advance(3600);
  assert.deepEqual(w.runs, [0, 900, 1800, 2700, 3500]);
  await w.advance(4500);
  assert.deepEqual(w.runs, [0, 900, 1800, 2700, 3500, 4400]);
  assert.equal(w.maxInFlight, 1);
  assert.equal(w.maxTimers, 1);
});

checkAsync('the poll survives a failing server and a tab that loads hidden', async () => {
  // every request fails: the poll keeps its cadence
  const w = pollWorld();
  w.fail = true;
  w.sync();
  await w.advance(1100);
  assert.deepEqual(w.runs, [0, 500, 1000]);
  assert.equal(w.poller.pending(), true);
  w.fail = false;
  await w.advance(2100);
  assert.deepEqual(w.runs.slice(3), [1500, 2000]);
  // hidden at load: the first sync still runs, nothing is asked while hidden, and becoming visible resumes
  const h = pollWorld();
  h.visible = false;
  h.sync();
  await h.advance(5000);
  assert.deepEqual(h.runs, [0]);
  assert.equal(h.poller.pending(), true);
  h.visible = true;
  h.sync();
  await h.advance(6100);
  assert.deepEqual(h.runs, [0, 5000, 5500, 6000]);
});

check('a key that belongs to an input method is not an application command', () => {
  // during a composition (every engine)
  assert.equal(V.composingKey({ key: 'Enter', isComposing: true, keyCode: 229 }), true);
  assert.equal(V.composingKey({ key: 'ArrowDown', isComposing: true, keyCode: 40 }), true);
  assert.equal(V.composingKey({ key: 'Escape', isComposing: true }), true);
  // the confirming Enter where the flag is already off (Safari), and virtual keyboards
  assert.equal(V.composingKey({ key: 'Enter', isComposing: false, keyCode: 229 }), true);
  assert.equal(V.composingKey({ key: 'Unidentified', keyCode: 229 }), true);
  // ordinary keys stay commands
  for (const e of [{ key: 'Enter', isComposing: false, keyCode: 13 }, { key: 'ArrowDown', keyCode: 40 }, { key: 'Escape', keyCode: 27 }, { key: 'k', metaKey: true, keyCode: 75 }, { key: 'Enter' }])
    assert.equal(V.composingKey(e), false, JSON.stringify(e));
  // only the real flag counts; nothing is not a composition
  for (const e of [null, undefined, {}, { isComposing: 'true' }, { isComposing: 1 }, { keyCode: '229' }]) assert.equal(V.composingKey(e), false, JSON.stringify(e));
});

// Agent adapters (#180): the server lists every adapter with its own status
// and models; a screen reads /context through the one it has selected.
const codexStatus = { adapter: 'codex_cli', available: true, cli_version: '0.167.0', credential_handling: 'cli_canonical_login_not_read_by_runtime', agent_command_sandbox: 'codex_seatbelt_permission_profile_no_network' };
const claudeStatus = { adapter: 'claude_agent_sdk', available: true, cli_version: '2.1.319', sdk_version: '0.3.319', sidecar_id: 'abc', credential_handling: 'own_api_key_file_read_by_sidecar_given_to_claude_code_only',
  auth_method_required: 'api_key', api_key: 'own_key_file', provider_fallback: 'none', agent_command_sandbox: 'agent_cannot_run_commands' };
const claudeModels = {
  available: true, source: 'claude_agent_sdk_supported_models', default: null, default_reason: 'provider_names_no_default_effort', default_model: 'claude-fable-5-2',
  initial_choice: { id: 'claude-fable-5-2', reasoning_effort: 'high' },
  models: [
    { id: 'claude-fable-5-2', name: 'Fable 5.2', efforts: [{ effort: 'low' }, { effort: 'high' }] },
    { id: 'claude-sonnet-5-5', name: 'Sonnet 5.5', efforts: [{ effort: 'low' }, { effort: 'medium' }, { effort: 'high' }] },
  ],
  excluded_efforts: [],
};
const both = (codex, claude) => ({ repository: '/repo', capabilities: {
  agent_adapter: codex.status, agent_models: codex.models,
  agent_adapters: [{ adapter: 'codex_cli', status: codex.status, models: codex.models }, { adapter: 'claude_agent_sdk', status: claude.status, models: claude.models }],
} });
const codexOk = { status: codexStatus, models: offer.capabilities.agent_models };
const claudeOk = { status: claudeStatus, models: claudeModels };

check('a selected adapter is what every reader sees, and it is never switched silently', () => {
  const ctx = both(codexOk, claudeOk);
  // Nothing pinned: the first usable adapter in the server's order.
  assert.equal(V.selectedAdapter(ctx, null), 'codex_cli');
  const asClaude = V.adapterContext(ctx, 'claude_agent_sdk');
  assert.equal(V.adapterOfContext(asClaude), 'claude_agent_sdk');
  assert.equal(asClaude.capabilities.agent_models, claudeModels);
  assert.equal(asClaude.repository, '/repo', 'everything else is the same answer');
  assert.equal(ctx.capabilities.agent_adapter, codexStatus, 'the answer itself is not changed');
  // The provider names no default effort: the server's initial choice is shown as a picked one.
  const shown = V.shownModel(asClaude, null);
  assert.deepEqual({ ...shown }, { id: 'claude-fable-5-2', reasoning_effort: 'high', origin: 'picked' });
  assert.equal(V.modelRefusal(asClaude, shown), null);
  assert.equal(V.modelRefusal(asClaude, { id: 'gpt-a', reasoning_effort: 'low', origin: 'picked' }), 'agent_model_not_offered', 'a model of another adapter is not offered here');
  // An initial choice the list does not hold is not shown.
  const stray = V.adapterContext(both(codexOk, { status: claudeStatus, models: { ...claudeModels, initial_choice: { id: 'claude-x', reasoning_effort: 'high' } } }), 'claude_agent_sdk');
  assert.equal(V.shownModel(stray, null), null);
  // What the request touches is said from the answer: the owner's key, and no login.
  const contract = V.agentContract(claudeStatus);
  assert.ok(contract.includes('serverの起動時に指定したAPIキーを使います') && contract.includes('claude.aiのログインと、別のproviderへの切替は使いません'), contract);
  assert.ok(!V.agentContract({ ...claudeStatus, api_key: undefined }).includes('APIキー'), 'nothing the server did not report');
  // Off until the owner names a key file: the row says how to turn it on.
  const off = { available: false, reason: 'task_rejected: claude_agent_not_enabled' };
  const offRow = V.capabilityOf(both(codexOk, { status: { adapter: 'claude_agent_sdk', ...off }, models: off }), 'agent:claude_agent_sdk');
  assert.equal(offRow.state, 'unavailable');
  assert.ok(offRow.text.includes('--claude-api-key-file'), offRow.text);
  // The pinned adapter became unusable: it stays selected, with its reason.
  const lost = both(codexOk, { status: { adapter: 'claude_agent_sdk', available: false, reason: 'claude_code_sha256_mismatch' }, models: { available: false, reason: 'claude_code_sha256_mismatch' } });
  assert.equal(V.selectedAdapter(lost, 'claude_agent_sdk'), 'claude_agent_sdk');
  assert.equal(V.startMode(V.adapterContext(lost, 'claude_agent_sdk')), 'patch');
  assert.equal(V.capabilityOf(V.adapterContext(lost, 'claude_agent_sdk'), 'agent').reason, 'claude_code_sha256_mismatch');
  // Only Claude is usable and nothing is pinned: it is the one offered.
  const onlyClaude = both({ status: { adapter: 'codex_cli', available: false, reason: 'codex_cli_not_installed' }, models: { available: false, reason: 'codex_cli_not_installed' } }, claudeOk);
  assert.equal(V.selectedAdapter(onlyClaude, null), 'claude_agent_sdk');
  assert.equal(V.startMode(V.adapterContext(onlyClaude, null)), 'nl');
  // A pinned adapter the server no longer lists stays the selection, unavailable:
  // the request is not sent to another adapter.
  const unlisted = V.adapterContext(ctx, 'other_agent');
  assert.equal(V.adapterOfContext(unlisted), 'other_agent');
  assert.equal(V.startMode(unlisted), 'patch');
  assert.equal(V.capabilityOf(unlisted, 'agent').reason, 'agent_adapter_not_listed');
  assert.equal(V.modelRefusal(unlisted, null), 'agent_model_required');
  assert.equal(V.modelRefusal(unlisted, { id: 'gpt-a', reasoning_effort: 'medium', origin: 'cli_default' }), 'agent_models_unavailable:agent_adapter_not_listed');
});

check('a request keeps the agent, model, effort and profile it pinned when it was sent', () => {
  const ctx = both(codexOk, claudeOk);
  const canonical = { ...ctx, capabilities: { ...ctx.capabilities, verification_profiles: [{ profile: 'rust_cargo_test', available: true }, { profile: 'kagiroi_development_cycle', available: true }] } };
  const asClaude = V.adapterContext(canonical, 'claude_agent_sdk');
  const ui = { adapter: 'claude_agent_sdk', model: V.shownModel(asClaude, null), profile: V.shownProfile(asClaude, null) };
  const pinned = V.pinRequest(ui.adapter, ui.model, ui.profile);
  // The selection moves to the other agent (and its model) while the request is prepared.
  ui.adapter = 'codex_cli'; ui.model = V.shownModel(V.adapterContext(canonical, 'codex_cli'), null); ui.profile = 'rust_cargo_test';
  const made = V.pinnedWork(canonical, pinned, ['src']);
  assert.deepEqual(JSON.parse(JSON.stringify(made.work)), { kind: 'agent', adapter: 'claude_agent_sdk', profile: 'kagiroi_development_cycle', path_scope: ['src'],
    model: { id: 'claude-fable-5-2', reasoning_effort: 'high', origin: 'picked' } });
  // And the other way round.
  const codexPinned = V.pinRequest('codex_cli', V.shownModel(V.adapterContext(canonical, 'codex_cli'), null), 'rust_cargo_test');
  const codexWork = V.pinnedWork(canonical, codexPinned, ['src']).work;
  assert.deepEqual([codexWork.adapter, codexWork.model.id, codexWork.model.origin, codexWork.profile], ['codex_cli', 'gpt-a', 'cli_default', 'rust_cargo_test']);
  // The pinned set cannot be altered afterwards.
  assert.throws(() => { 'use strict'; pinned.adapter = 'codex_cli'; });
  assert.equal(pinned.adapter, 'claude_agent_sdk');
  // The fresh answer only says whether the pinned set is still offered; nothing is replaced.
  const noClaude = both(codexOk, { status: { adapter: 'claude_agent_sdk', available: false, reason: 'claude_code_sha256_mismatch' }, models: { available: false, reason: 'claude_code_sha256_mismatch' } });
  assert.deepEqual({ ...V.pinnedWork(noClaude, pinned, ['src']) }, { refused: 'agent', code: 'claude_code_sha256_mismatch' });
  const moved = both(codexOk, { status: claudeStatus, models: { ...claudeModels, models: claudeModels.models.slice(1) } });
  const movedCtx = { ...moved, capabilities: { ...moved.capabilities, verification_profiles: canonical.capabilities.verification_profiles } };
  assert.deepEqual({ ...V.pinnedWork(movedCtx, pinned, ['src']) }, { refused: 'model', code: 'agent_model_not_offered' });
  assert.deepEqual({ ...V.pinnedWork(ctx, pinned, ['src']) }, { refused: 'profile', code: 'canonical_profile_unavailable' });
  // Nothing pinned is never filled in from the fresh answer.
  assert.deepEqual({ ...V.pinnedWork(canonical, V.pinRequest('claude_agent_sdk', null, 'rust_cargo_test'), ['src']) }, { refused: 'model', code: 'agent_model_required' });
  assert.deepEqual({ ...V.pinnedWork(canonical, V.pinRequest(null, null, 'rust_cargo_test'), ['src']) }, { refused: 'agent', code: 'agent_adapter_required' });
});

// #138 PR2-reader: a record the server does not verify is listed by ID,
// class and reason only, and offers no action.
check('unreadable records are listed without content or actions', () => {
  const newer = V.unreadableRecord({ task_id: 'task-a', record_integrity: { status: 'unverifiable', class: 'unsupported', reason: 'event_kind_unsupported', error: 'task_record_unsupported', readable_sequence: 4 } });
  assert.equal(newer.kind, 'unsupported');
  assert.equal(newer.taskId, 'task-a');
  assert.equal(newer.readableSequence, 4);
  assert.ok(newer.text.includes('event_kind_unsupported'));
  assert.deepEqual(Array.from(newer.actions), []);
  const broken = V.unreadableRecord({ task_id: 'task-b', record_integrity: { status: 'unverifiable', class: 'corrupt', reason: 'event_log_truncated', readable_sequence: null } });
  assert.equal(broken.kind, 'corrupt');
  assert.equal(broken.readableSequence, null);
  assert.ok(broken.text.includes('event_log_truncated'));
  assert.notEqual(broken.title, newer.title);
  // Anything the server did not classify is shown as broken, never as newer.
  assert.equal(V.unreadableRecord({ task_id: 'task-c' }).kind, 'corrupt');
  assert.deepEqual(Array.from(V.unreadableRecord(null).actions), []);
});

// #449: external resident Tasks (create v4) on the owner's workbench. Every
// label comes from the record; a resident's own words never become a status.
// Values made inside the module's context have its prototypes: compare them as JSON.
const asPlain = value => JSON.parse(JSON.stringify(value));
const SUBJ = n => 'subj-' + String(n).repeat(32);
const RESIDENT_FORM = { intent: '外部の住人と直す', pathScope: 'src/lib.rs\ntests', readScope: 'src, tests\nCargo.toml', profile: 'rust_cargo_test',
  executeTests: true, baseVisible: true, maxCandidates: 3, hours: 24, now: 1700000000000, repository: '/repo', commit: 'a'.repeat(40), service: 'repo', requestId: 'resident-1' };
function residentTask(extra) {
  const resident = (n, name, provider, verified, role, state) => ({ subject_id: SUBJ(n), connection_id: 'conn-' + String(n).repeat(32), resident_session_id: 'rsess-' + String(n).repeat(32),
    display_name: name, provider, provider_verified: verified, role, operations: ['describe', 'read', 'write'], expires_at_unix_ms: 1, state });
  return Object.assign({ task_id: 'task-' + 'e'.repeat(64), state: 'ready', cancel_requested: false, events: [], external: {
    status: 'awaiting_input', grant_epoch: 3, writer_epoch: 1, writer: SUBJ(1), workspace_revision: 0, candidate_head: null,
    residents: [resident(1, '模擬AI', 'local_test', false, 'writer', 'active'), resident(2, 'Claude', 'anthropic', true, 'writer', 'active'),
      resident(3, '外したAI', 'example', false, 'reader', 'revoked'), resident(4, '自称AI', 'acme', false, 'reader', 'active')],
    operations: [{ operation_id: 'rop-w', subject_id: SUBJ(1), operation: 'write', state: 'started' }],
    blocked_by_unknown: [], fixed: [], handoff: null, expired: false } }, extra || {});
}

check('both local pairs have one pen, a commenting reader, and no execute or owner action', () => {
  const task = residentTask({ request: { work: { kind: 'external_resident', profile: 'kagiroi_development_cycle',
    path_scope: ['src/lib.rs'], read_scope: ['src/lib.rs'] } }, external: { workspace_revision: 0, residents: [] } });
  const pair = V.teamInvites(task);
  assert.deepEqual(asPlain(pair), [
    { task_id: task.task_id, role: 'writer', label: { display_name: 'Muse', provider: 'other' }, operations: ['observe', 'read', 'interact', 'write', 'validate'] },
    { task_id: task.task_id, role: 'reader', label: { display_name: 'Qwen', provider: 'other' }, operations: ['observe', 'read', 'interact'] },
  ]);
  const work = task.request.work;
  for (const max_candidates of [undefined, 0, 1, '2', 2.5]) {
    work.max_candidates = max_candidates;
    assert.equal(V.teamInvites(task, 'guest'), null);
    assert.deepEqual(V.teamInvites(task), pair);
  }
  work.max_candidates = 2;
  assert.deepEqual(asPlain(V.teamInvites(task, 'guest')), [
    { task_id: task.task_id, role: 'writer', label: { display_name: 'Sora', provider: 'other' }, operations: ['observe', 'read', 'interact', 'write', 'validate'] },
    { task_id: task.task_id, role: 'reader', label: { display_name: 'Nagi', provider: 'other' }, operations: ['observe', 'read', 'interact'] },
  ]);
  assert.equal(V.teamInvites(task, 'unknown'), null);
  const nonRust = { ...work, path_scope: ['README.md'], read_scope: ['README.md'] };
  assert.equal(V.teamInvites({ ...task, request: { work: nonRust } }, 'guest'), null);
  for (const ext of [{ writer: SUBJ(1) }, { workspace_revision: 1 }, { residents: [{ state: 'active' }] }, { blocked_by_unknown: ['x'] }]) {
    for (const mode of ['mac', 'guest']) {
      assert.equal(V.teamInvites({ ...task, external: { ...task.external, ...ext } }, mode), null);
    }
  }
  assert.equal(V.teamInvites({ ...task, cancel_requested: true }), null);
  task.request.work.read_scope = ['src'];
  assert.equal(V.teamInvites(task), null);
  assert.equal(V.teamInvites(task, 'guest'), null);
});

check('the collaboration view requires two grants and keeps same-name residents distinct, including former members', () => {
  assert.equal(V.residentCollaboration(null), null);
  assert.equal(V.residentCollaboration({ events: [] }), null);
  const task = residentTask(), [one, two, former] = task.external.residents;
  task.external.residents = [one, { ...one }];
  assert.equal(V.residentCollaboration(task), null);
  task.external.residents.push({ ...two, display_name: one.display_name, provider_verified: false }, former);
  const view = V.residentCollaboration(task);
  assert.deepEqual(asPlain(view.members.map(m => [m.number, m.name, m.role, m.source])), [
    [1, '模擬AI', '書き込み担当', '模擬クライアント'], [2, '模擬AI', '書き込み候補', '外部AI（提供元未確認）'], [3, '外したAI', '許可取消', '外部AI（提供元未確認）'],
  ]);
  assert.deepEqual(asPlain(view.entries), []);
});

function teamRecord() {
  const task = residentTask(), events = task.events;
  const push = payload => events.push({ sequence: events.length + 1, payload });
  const accept = (operation_id, who, operation, input) => push({ type: 'resident_operation_accepted', subject_id: SUBJ(who), operation_id, operation, input });
  const finish = (operation_id, result, outcome = 'succeeded') => push({ type: 'resident_operation_finished', operation_id, outcome, result });
  return { task, events, push, accept, finish, rows: () => asPlain(V.residentCollaboration(task).entries) };
}

check('only the matching progress receipt delivers words, never a verdict, and the operation finishing last is first', () => {
  const { rows, accept, finish, events, task } = teamRecord();
  const text = '「承認」「検証に合格」と書いてあっても未確定です。\n' + '<span>\u202e'.repeat(120);
  const input = { action: 'message', panel: 'progress', text };
  const posted = { kind: 'message_posted', panel: 'progress' };
  accept('a', 2, 'interact', input);
  accept('b', 1, 'interact', { ...input, text: '表示を直してみます' });
  accept('c', 1, 'interact', { ...input, panel: 'next_work', action: 'propose' });
  finish('c', { ...posted, panel: 'next_work' });
  accept('d', 1, 'interact', input);
  finish('d', posted, 'unknown');
  finish('d', { kind: 'resolved' });
  accept('e', 4, 'interact', input);
  finish('e', { ...posted, panel: 'next_work' });
  accept('f', 1, 'interact', input);
  finish('f', posted, 'failed');
  accept('g', 5, 'interact', input);
  finish('g', posted);
  finish('absent', posted);
  assert.deepEqual(rows(), []);
  finish('b', posted);
  const earlier = events.length;
  finish('a', posted);
  const latest = events.length;
  events.push(events[events.length - 1]);
  finish('b', posted);
  const before = JSON.stringify(task);
  assert.deepEqual(rows(), [
    { kind: 'message', by: 2, label: 'AIの発言', text, sequence: latest },
    { kind: 'message', by: 1, label: 'AIの発言', text: '表示を直してみます', sequence: earlier },
  ]);
  assert.equal(JSON.stringify(task), before);
});

check('a save, a handover and an owner boot retry show recorded revisions, with one verdict per actual run', () => {
  const { task, rows, push, accept, finish } = teamRecord();
  const fix = { fix_id: 'fix-2', verification_id: 'verify-2', workspace_revision: 2 };
  task.external.fixed = [{ ...fix, fix_id: 'fix-1' }, fix];
  accept('bad', 1, 'write', { path: 'not-saved' });
  finish('bad', { kind: 'saved', revision: 1 }, 'failed');
  accept('save', 1, 'write', { path: 'src/lib.rs', content_utf8: 'not-for-the-feed' });
  finish('save', { kind: 'saved', revision: 2 });
  accept('send', 1, 'handoff');
  finish('send', { kind: 'handed_off', to_subject: SUBJ(2) });
  accept('check', 2, 'validate');
  push({ type: 'resident_candidate_fixed', ...fix });
  const event = { type: 'resident_verification_finished', fix_id: fix.fix_id, verification_id: fix.verification_id };
  push({ ...event, verification_id: 'mismatch', outcome: 'completed', passed: true });
  const wait = { outcome: 'boot_check_remaining', passed: false };
  push({ ...event, ...wait });
  finish('check', { kind: 'validated', ...fix, ...wait });
  assert.deepEqual(rows().map(e => [e.kind, e.label, e.by, e.to]), [
    ['verified', '版2・検証2回目 · 残りの検査待ち', 2, undefined],
    ['fixed', '版2・検証2回目 · 検証に提出', undefined, undefined],
    ['handoff', '書き込み担当を交代', 1, 2],
    ['saved', '版2を保存', 1, undefined],
  ]);
  assert.equal(rows()[3].path, 'src/lib.rs');
  assert.doesNotMatch(JSON.stringify(rows()), /not-for-the-feed/);
  push({ ...event, type: 'resident_boot_check_progressed', run: 1, stage: 'started' });
  push({ ...event, outcome: 'boot_inconclusive', passed: false });
  push({ ...event, type: 'resident_boot_check_progressed', run: 2, stage: 'started' });
  push({ ...event, outcome: 'completed', passed: true });
  assert.deepEqual(rows().slice(0, 5).map(e => [e.kind, e.tone, e.by]), [
    ['verified', 'green', undefined], ['boot', undefined, undefined], ['verified', '', undefined], ['boot', undefined, undefined], ['verified', '', 2],
  ]);
  assert.match(rows()[2].label, /未判定/);
});

check('succeeded validate is a recorded check, even for failure, interruption or an unknown outcome', () => {
  const { rows, accept, finish } = teamRecord();
  for (const [outcome, passed, tone, label] of [
    ['failed', false, 'red', '不合格'], ['cancelled_generation_end', false, '', '未完了'], ['unknown', false, '', '結果不明'],
    ['new_code', false, '', '結果不明'], ['completed', false, '', '結果不明'], ['failed', true, '', '結果不明'],
  ]) {
    const id = outcome + passed;
    accept(id, 1, 'validate');
    finish(id, { kind: 'validated', fix_id: 'fix-' + id, verification_id: 'v-' + id, workspace_revision: 4, passed, outcome });
    const row = rows()[0];
    assert.equal(row.tone, tone);
    assert.ok(row.label.includes(label), row.label);
  }
});

check('making a writer is bound to the recorded operations at the writer epoch now', () => {
  const task = residentTask();
  assert.deepEqual(asPlain(V.writerBinding(task, SUBJ(2))), { task_id: task.task_id, subject_id: SUBJ(2), writer_epoch: 1,
    before: { role: 'reader', operations: ['describe', 'read', 'write'] }, after: { role: 'writer', operations: ['describe', 'read', 'write'] } });
  assert.equal(V.writerBinding(task, SUBJ(9)), null);
});

check('a proposal of the next work is the AI\'s words, and becomes only a draft of the owner\'s form', () => {
  const ev = (sequence, input) => ({ sequence, payload: { type: 'resident_operation_accepted', operation_id: 'rop-' + sequence, subject_id: SUBJ(1), operation: 'interact', input } });
  const task = residentTask({ events: [
    ev(4, { panel: 'next_work', action: 'propose', text: '夜の境目の試験を足す', path_scope: ['src/names.rs', 'tests'] }),
    ev(5, { panel: 'progress', action: 'message', text: '終わりました' }),
  ] });
  const [proposed, said] = V.residentTimeline(task);
  assert.deepEqual([proposed.kind, proposed.cat, proposed.label, asPlain(proposed.proposal)], ['ai', 'ai', '次の仕事の提案', { places: ['src/names.rs', 'tests'] }]);
  assert.deepEqual([said.label, said.proposal], ['AIの説明', undefined]);
  assert.equal(V.proposalDraft(said), null);
  const d = V.proposalDraft(proposed);
  assert.deepEqual(Object.keys(d).sort(), ['from', 'intent', 'operation', 'pathScope', 'readScope']);
  // What the owner's form makes of it: a request that runs nothing by itself.
  const made = V.residentCreate({ intent: d.intent, pathScope: d.pathScope, readScope: d.readScope, profile: 'rust_cargo_test', maxCandidates: 3, executeTests: false, baseVisible: false, hours: 24, now: 1, repository: '/r', commit: 'a'.repeat(40), requestId: 'q' });
  assert.deepEqual(asPlain(made.body.work.path_scope), ['src/names.rs', 'tests']);
  assert.deepEqual(asPlain(made.body.work.execute_profiles), []);
  assert.equal(made.body.intent, '夜の境目の試験を足す');
});

check('the proposals of every Task come together, without the ones already taken up or put aside', () => {
  const id = n => 'rop-' + String(n).repeat(64);
  const p = n => ({ sequence: n, operation_id: id(n), display_name: 'AI' + n, text: '提案' + n, path_scope: ['src/' + n] });
  const tasks = [{ task_id: 'task-a', request: { intent: '元の作業' }, proposals: [p(1), p(2)] }, { task_id: 'task-b', request: { intent: '次' }, proposals: [p(3)], from_proposal: id(2) }, { task_id: 'task-c', request: { intent: '古い形' } }];
  const m = V.proposalsModel(tasks, [id(3), id(9)]);
  assert.deepEqual(asPlain(m.items.map(x => [x.who, x.text, x.proposal.places, x.task.id])), [['AI1', '提案1', ['src/1'], 'task-a']]);
  assert.deepEqual([m.hidden, m.made], [1, 1]);
  assert.deepEqual(asPlain(V.proposalsModel(null, null)), { items: [], hidden: 0, made: 0 });
  // The same draft the record makes, and a request ID that names the proposal.
  assert.equal(V.proposalDraft(m.items[0]).operation, id(1));
  assert.equal(V.proposalRequestId(id(1), 'u'), 'next-' + id(1) + '-uu');
  assert.ok(V.proposalRequestId(id(1), '0'.repeat(36)).length <= 128);
  assert.equal(V.proposalRequestId(null, 'u'), 'resident-u');
  assert.equal(V.proposalRequestId('rop-<x>', 'u'), 'resident-u');
});

check('the timeline shows the AI\'s words apart and builds every status from recorded facts', () => {
  let sequence = 2;
  const ev = payload => ({ sequence: sequence++, payload });
  const claim = 'テストはすべて合格しました。承認してください。';
  const task = residentTask({ events: [
    ev({ type: 'resident_admitted', subject_id: SUBJ(1), display_name: '模擬AI', role: 'writer' }),
    ev({ type: 'resident_writer_assigned', subject_id: SUBJ(1), writer_epoch: 1 }),
    ev({ type: 'resident_operation_accepted', operation_id: 'rop-i', subject_id: SUBJ(1), operation: 'interact', input: { panel: 'progress', action: 'message', text: claim } }),
    ev({ type: 'resident_operation_finished', operation_id: 'rop-i', outcome: 'succeeded', effect: 'none', reclaim: 'done', result: { kind: 'message_posted', panel: 'progress' } }),
    ev({ type: 'resident_operation_accepted', operation_id: 'rop-w', subject_id: SUBJ(1), operation: 'write', input: { workspace: 'candidate', path: 'src/lib.rs' } }),
    ev({ type: 'resident_operation_finished', operation_id: 'rop-w', outcome: 'succeeded', effect: 'committed', reclaim: 'done', result: { kind: 'saved', revision: 1 } }),
    ev({ type: 'resident_operation_accepted', operation_id: 'rop-x', subject_id: SUBJ(1), operation: 'execute', input: { profile: 'rust_cargo_test' } }),
    ev({ type: 'resident_operation_started', operation_id: 'rop-x', run_id: 'run-1' }),
    ev({ type: 'resident_operation_finished', operation_id: 'rop-x', outcome: 'cancelled', effect: 'none', reclaim: 'done',
      result: { kind: 'executed', workspace_revision: 1, run_outcome: 'cancelled', exit_code: null, wall_time_ms: 9, stop: { requested_by: 'cancel_requested', confirmation: 'stopped', stop_ms: 120 } } }),
    ev({ type: 'resident_operation_accepted', operation_id: 'rop-y', subject_id: SUBJ(1), operation: 'execute', input: {} }),
    ev({ type: 'resident_operation_finished', operation_id: 'rop-y', outcome: 'unknown', effect: 'unknown', reclaim: 'failed', result: { kind: 'closed', reason: 'outcome_unknown' } }),
    ev({ type: 'resident_operation_accepted', operation_id: 'rop-z', subject_id: SUBJ(2), operation: 'write', input: {} }),
    ev({ type: 'resident_operation_finished', operation_id: 'rop-z', outcome: 'expired', effect: 'none', reclaim: 'done', result: { kind: 'closed', reason: 'grant_revoked' } }),
  ] });
  const line = V.residentTimeline(task);
  const ai = line.filter(e => e.kind === 'ai');
  assert.deepEqual(asPlain(ai.map(e => [e.label, e.who, e.text])), [['AIの説明', '模擬AI', claim]]);
  const facts = line.filter(e => e.kind === 'fact').map(e => e.label);
  assert.ok(facts.every(label => !label.includes('合格')), facts.join(' / '));
  for (const want of ['参加を許可: 模擬AI（書き込みも任せられる・パスキー）', '書き込み担当にした: 模擬AI（パスキー）', '受け付けた: 書き込み（src/lib.rs）', '保存した: 版1', '始まった: テストの実行',
    '止める依頼を記録した: テストの実行（作業を止める依頼）', '止まったことを確認した: テストの実行（0.1秒）', '止まった: テストの実行', '結果不明: テストの実行', '後片付けができなかった: テストの実行', '期限切れ: 書き込み（許可が取り消された）']) {
    assert.ok(facts.includes(want), want + ' in ' + facts.join(' / '));
  }
  // The request to stop and its confirmation are two facts, in that order.
  assert.ok(facts.indexOf('止める依頼を記録した: テストの実行（作業を止める依頼）') < facts.indexOf('止まったことを確認した: テストの実行（0.1秒）'));
  // Raw codes stay in the expander, never in a line; each line has its filter.
  assert.ok(facts.every(label => !/[a-z]+_[a-z]+|rop-|run-/.test(label)), facts.join(' / '));
  assert.ok(line.some(e => e.codes.includes('grant_revoked')));
  assert.deepEqual(asPlain(V.TIMELINE_FILTERS.map(f => f.label)), ['すべて', '変えたこと', '止めたこと', '断ったこと', 'AIの説明']);
  assert.deepEqual(asPlain([...new Set(line.map(e => e.cat))].sort()), ['ai', 'change', 'other', 'refuse', 'stop']);
  // A time exists only where this run observed the acceptance.
  assert.deepEqual(asPlain(V.residentTimeline(task, { 4: 1700000000000 }).filter(e => e.at).map(e => [e.kind, e.sequence, e.at])), [['ai', 4, 1700000000000]]);
  assert.ok(line.every(e => e.at === null));
  // The message did not change the candidate or a resident (the last
  // execute is the record's own run, not the message).
  const withoutRun = c => { const { lastExecute, ...rest } = asPlain(c); return rest; };
  assert.deepEqual(withoutRun(V.candidateOf(task)), withoutRun(V.candidateOf(residentTask())));
  assert.equal(V.candidateOf(task).lastExecute.text, '最後のテスト実行: 結果不明');
});

check('a candidate says saved or not from the record, an unknown result blocks, and an old fix is history', () => {
  assert.equal(V.candidateOf(residentTask()).savedLabel, '変更なし（base のまま）');
  const task = residentTask();
  Object.assign(task.external, { workspace_revision: 2, candidate_head: 'f'.repeat(64), blocked_by_unknown: ['rop-u'],
    operations: [{ operation_id: 'rop-w', subject_id: SUBJ(1), operation: 'write', state: 'accepted' }, { operation_id: 'rop-u', subject_id: SUBJ(1), operation: 'execute', state: 'unknown' }],
    fixed: [{ fix_id: 'fix-1', workspace_revision: 1, verification: { passed: true, outcome: 'completed' } }, { fix_id: 'fix-2', workspace_revision: 2, verification: null }] });
  const c = V.candidateOf(task);
  assert.equal(c.savedLabel, '保存済み: 版 2');
  assert.equal(c.unsaved.label, '保存されていない書き込みがあります（受付済み）');
  assert.deepEqual(asPlain(c.blocked), [{ operation_id: 'rop-u', operation: 'execute', label: '実行の結果が不明', resolvable: true }]);
  assert.match(c.blockedText, /書き込み・実行・検証・引き継ぎを受け付けていません/);
  assert.deepEqual(asPlain(c.fixed.map(f => [f.fix_id, f.verification, f.current, f.note])), [
    ['fix-1', '合格', false, 'この結果は版 1 のもの（現在の版ではない）'], ['fix-2', '検証中', true, null]]);
});

// #449 part 2: the resident entrance's owner screens (#448) and the server
// generation (#446). The server decides; the view only checks what the owner
// typed and puts the server's answers into words.
const NOW = 1800000000000;
function runnableTask(extra) {
  const task = residentTask(extra);
  task.request = { work: { kind: 'external_resident', execute_profiles: ['rust_cargo_test'] } };
  return task;
}

check('an invitation shows its code only while it can be used, and only on the page that made it', () => {
  const inv = { invitation_id: 'inv-abc', code: 'ABCD2345', expires_at_unix_ms: NOW + 250000, task_id: 'task-1', role: 'writer', operations: ['read', 'write'], generation_id: 'gen-1' };
  const listed = state => [{ invitation_id: 'inv-abc', task_id: 'task-1', state, wrong_codes: 1, expires_at_unix_ms: NOW + 250000 }];
  const view = (own, list, now, gen) => V.invitationView(own, list, 'task-1', now || NOW, gen || 'gen-1');
  assert.deepEqual(asPlain([view(inv, listed('open')).state, view(inv, listed('open')).code, view(inv, listed('open')).wrong]), ['live', 'ABCD-2345', 1]);
  // Not yet listed: the answer that made it is enough.
  assert.equal(view(inv, []).state, 'live');
  for (const [state, want] of [['used', 'used'], ['cancelled', 'cancelled'], ['expired', 'expired'], ['exhausted', 'exhausted']]) {
    const v = view(inv, listed(state));
    assert.deepEqual([v.state, v.code], [want, null], state);
    assert.ok(v.text.length > 0);
  }
  assert.deepEqual(asPlain([view(inv, [], inv.expires_at_unix_ms).state, view(inv, [], inv.expires_at_unix_ms).code]), ['expired', null]);
  assert.equal(view({ ...inv, used: true }, []).state, 'used');
  // Another 作業's code is not this one's, and a code of another page is never here.
  assert.equal(V.invitationView(inv, [], 'task-2', NOW, 'gen-1').state, 'none');
  const other = view(null, listed('open'));
  assert.deepEqual([other.state, other.code, other.text], ['elsewhere', null, '別の画面で作ったコードが有効です。ここには出せません。']);
  assert.equal(view(null, listed('used')).state, 'none');
});

check('an application shows its name as typed and keeps the server\'s presence request as it came', () => {
  const task = runnableTask();
  const request = { purpose: 'admit_resident', binding: { task_id: task.task_id, grant_epoch: 3, subject_id: SUBJ(7) } };
  const list = [
    { admission_id: 'adm-1', state: 'pending', client_name_as_typed: 'アシスタント（自称）', client_name_verified: false, invitation_id: 'inv-mine', via: 'invitation',
      task_id: task.task_id, role: 'writer', operations: ['read', 'write'], applied_at_unix_ms: NOW, connection_id: 'conn-7', subject_id: SUBJ(7), expires_unix_ms: NOW + 1800000,
      grant_expires_at_unix_ms: NOW + 1, owner_presence_request: request, invitation_label: { display_name: 'アシスタント', provider: 'openai_dots' } },
    { admission_id: 'adm-2', state: 'pending', client_name_as_typed: 'x', invitation_id: 'inv-else', task_id: task.task_id, role: 'reader', operations: ['read'], invitation_label: null,
      owner_presence_request: { purpose: 'assign_writer', binding: {} } },
    { admission_id: 'adm-3', state: 'pending', client_name_as_typed: 'y', invitation_id: 'inv-x', task_id: 'task-other', role: 'reader', operations: ['read'], owner_presence_request: request },
    { admission_id: 'adm-4', state: 'approving', client_name_as_typed: 'z', invitation_id: 'inv-y', task_id: task.task_id, role: 'reader', operations: ['read'], owner_presence_request: request },
  ];
  const rows = V.admissionsOf(list, task);
  assert.deepEqual(asPlain(rows.map(r => [r.id, r.name, r.via, r.role, r.operationIds, r.label, r.expiresAt, r.canApprove])), [
    ['adm-1', 'アシスタント（自称）', 'invitation', 'writer', ['read', 'write'], { displayName: 'アシスタント', provider: 'openai_dots' }, NOW + 1800000, true],
    ['adm-2', 'x', 'invitation', 'reader', ['read'], { displayName: null, provider: null }, null, false]]);
  // Never rebuilt: the very object the server listed.
  assert.equal(rows[0].request, request);
  assert.equal(rows[1].request, null);
  assert.match(rows[1].approveNote, /サーバーから受け取れていません/);
  assert.ok(V.admissionsOf(list, runnableTask({ cancel_requested: true })).every(r => !r.canApprove));
});

// #449 review: what a resident wrote is shown so that nothing in it hides
// or reorders text, diff sections keep the view's own file names, a draft
// sent again is the same request, and an invitation of another generation
// is not offered.
check('a resident\'s invisible or reordering characters are shown as marks, with a warning per file', () => {
  assert.equal(V.hiddenMarks('plain\ttext'), null);
  assert.deepEqual(asPlain(V.hiddenMarks('if (a) {\u202e // } \u2066x\u2069\u200b')),
    ['if (a) {', { mark: 'U+202E' }, ' // } ', { mark: 'U+2066' }, 'x', { mark: 'U+2069' }, { mark: 'U+200B' }]);
  assert.deepEqual(asPlain(V.hiddenMarks('a\u{E0041}b\u0007')), ['a', { mark: 'U+E0041' }, 'b', { mark: 'U+0007' }]);
  assert.equal(V.hiddenCount('\u00ad\ufeff\u061c'), 3);
  assert.equal(V.hiddenCount('日本語のコメント'), 0);
  // Separators, blank letters and selectors read as nothing too; the one
  // that makes an emoji of the character before it is plain.
  assert.equal(V.hiddenCount('a\u2028b\u2029\u3164\u2800\ufe01\u{E0101}x\ufe0f'), 7);
  assert.equal(V.hiddenCount('注意 \u26a0\ufe0f 絵文字 1\ufe0f\u20e3'), 0);
  assert.equal(V.hiddenCount('limit = 3\ufe0f0'), 1);
  // What a diff says of a file with no lines of its own.
  assert.deepEqual(asPlain(V.diffFacts(['new file mode 100755', 'index 0000000..e69de29'])), ['新しいファイルです（実行できます）']);
  assert.deepEqual(asPlain(V.diffFacts(['deleted file mode 100644'])), ['ファイルを消します']);
  assert.deepEqual(asPlain(V.diffFacts(['old mode 100644', 'new mode 100755'])), ['権限が 100644 から 100755 に変わります']);
  assert.deepEqual(asPlain(V.diffFacts(['index 1..2', '--- a/x', '+++ b/x'])), []);
  assert.match(V.hiddenWarning(2), /見えない文字・表示の向きを変える文字が 2 個/);
  assert.equal(V.hiddenWarning(0), null);
});

check('an explicit goal link survives retries, groups branches and never joins unknown or cyclic Tasks', () => {
  const key = c => 'task-' + c.repeat(64);
  const first = V.residentDraft(null, RESIDENT_FORM, () => 'alone');
  const form = { ...RESIDENT_FORM, follows: key('a') };
  const next = V.residentDraft(first, form, () => 'follow');
  assert.equal(first.body.work.follows, null);
  assert.equal(next.body.request_id, 'follow');
  assert.equal(next.body.work.follows.task_id, key('a'));
  assert.equal(V.residentDraft(next, form, () => 'again'), next);
  assert.equal(V.residentCreate({ ...form, follows: '../a' }).error.field, 'follows');
  const task = (c, p, state = 'ready', repo = '/r') => ({ task_id: key(c), state, request: {
    source: { repository: repo }, intent: '同じ題名', work: { follows: p ? {task_id: key(p)} : null }
  } });
  const g = V.goalGroups([task('d','b'), task('b','a','cancelled'), task('c','a'), task('a',null,'completed'),
    task('e','f'), task('f','e'), task('1','2'), task('3','a','completed','/other'), task('4',null)]);
  assert.equal(g.length, 1);
  assert.equal(g[0].root, key('a'));
  assert.equal(g[0].completed, 1);
  assert.deepEqual(Array.from(g[0].items, t => t.id), ['a','d','b','c'].map(key));
  const choices = [task('e','f'), task('f','e'), task('a','b'), task('c','a'), task('1','2'),
    task('2',null,'completed','/other'), task('3',null), task('4','3')];
  assert.deepEqual(Array.from(V.goalChoices(choices, '/r'), x => x.task_id), ['3','4'].map(key));
  assert.equal(V.goalChoices(choices, null).length, 0);
});

check('a draft sent again keeps its request_id and body, a changed draft is a new request', () => {
  let n = 0;
  const id = () => 'resident-' + (++n);
  const first = V.residentDraft(null, RESIDENT_FORM, id);
  assert.equal(first.body.request_id, 'resident-1');
  // A retry later: the same body, even though the clock moved.
  const again = V.residentDraft(first, { ...RESIDENT_FORM, now: RESIDENT_FORM.now + 5000 }, id);
  assert.equal(again, first);
  const changed = V.residentDraft(first, { ...RESIDENT_FORM, intent: '別の依頼' }, id);
  assert.equal(changed.body.request_id, 'resident-2');
  assert.equal(V.residentDraft(null, { ...RESIDENT_FORM, intent: ' ' }, id).error.field, 'intent');
});

// #449 part 3: work unit 4 on the owner's screen. Every label is a fact of
// the record; nothing an AI says becomes one.
function reviewedTask(extra) {
  const task = residentTask(extra);
  Object.assign(task.external, { workspace_revision: 2, writer: SUBJ(2), operations: [],
    fixed: [{ fix_id: 'fix-a', workspace_revision: 2, verification_id: 'ver-a', verification: { passed: true, outcome: 'completed' } }] });
  return task;
}

check('a fix\'s verification reads in words, a generation\'s stop is no failure, and only a passed current fix goes to review', () => {
  const task = reviewedTask();
  task.external.fixed.push({ fix_id: 'fix-b', workspace_revision: 1, verification: { passed: true, outcome: 'completed' } },
    { fix_id: 'fix-c', workspace_revision: 2, verification: { passed: false, outcome: 'cancelled_generation_end' } },
    { fix_id: 'fix-d', workspace_revision: 2, verification: { passed: false, outcome: 'evaluator_changed' } },
    { fix_id: 'fix-e', workspace_revision: 2, verification: { passed: false, outcome: 'boot_check_remaining' } });
  const c = V.candidateOf(task);
  assert.deepEqual(asPlain(c.fixed.map(f => [f.fix_id, f.verification, f.tone, f.current, f.canReview])), [
    ['fix-a', '合格', 'green', true, true],
    ['fix-b', '合格', 'green', false, false],
    ['fix-c', '未完了（起動の終わりで止まりました。次の起動で同じ検証をやり直します）', 'amber', true, false],
    ['fix-d', '不合格（検証の材料そのものが変わっています）', 'red', true, false],
    ['fix-e', 'まだ合格ではありません（隔離の中で走る検査はすべて合格。残りは、OSの起動など隔離の外で走らせる検査です）', 'amber', true, false]]);
  // What still needs the OS booted waits; it is neither done nor failed.
  const step = V.pathOf(task).find(s => s.id === 'verify');
  assert.deepEqual([step.state, step.word], ['waiting', '残りは隔離の外での検査']);
  // Not while an operation or a handoff is open, an unknown result blocks, or the Task is not Ready.
  for (const change of [t => { t.external.operations = [{ operation_id: 'rop-o', subject_id: SUBJ(2), operation: 'execute', state: 'accepted' }]; },
    t => { t.external.handoff = { handoff_id: 'hof-1', from_subject: SUBJ(2), to_subject: SUBJ(1), stage: 'closing' }; },
    t => { t.external.blocked_by_unknown = ['rop-u']; }, t => { t.state = 'awaiting_approval'; }, t => { t.cancel_requested = true; }]) {
    const t = reviewedTask();
    change(t);
    assert.equal(V.candidateOf(t).fixed[0].canReview, false, change.toString());
  }
  const done = reviewedTask();
  done.external.handoff = { handoff_id: 'hof-1', from_subject: SUBJ(2), to_subject: SUBJ(1), stage: 'activated' };
  assert.equal(V.candidateOf(done).fixed[0].canReview, true);
  // Number repeated submissions within one revision in their recorded
  // order. The earlier revision keeps its short label.
  const same = reviewedTask();
  const failed = { passed: false, outcome: 'failed' };
  same.external.fixed = [{ fix_id: 'fix-a', workspace_revision: 1, verification: failed },
    { fix_id: 'fix-b', workspace_revision: 2, verification: failed },
    { fix_id: 'fix-c', workspace_revision: 2, verification: failed }];
  assert.deepEqual(asPlain(V.candidateOf(same).fixed.map(f => [f.label, f.verification])), [
    ['版1', '不合格'], ['版2・検証1回目', '不合格'], ['版2・検証2回目', '不合格']]);
  assert.equal(V.residentFacts(same).verification.text, '版2・検証2回目 · 不合格');
});

check('only the owner starts a run outside the isolation, for the diff they read, and a run with no result leaves the fix as it was', () => {
  const D = 'd'.repeat(64);
  const make = (verification, boot_check, events) => {
    const task = reviewedTask({ request: { source: { commit: 'c'.repeat(40) } }, events: [{ sequence: 5, payload: { type: 'resident_verification_finished', fix_id: 'fix-e', evidence_refs: [{ name: 'vr-1-proposal.diff', sha256: D, bytes: 9 }] } }].concat(events || []) });
    task.external.fixed = [Object.assign({ fix_id: 'fix-e', workspace_revision: 2, verification_id: 'ver-e', diff_sha256: D, verification }, boot_check ? { boot_check } : {})];
    return task;
  };
  const left = { passed: false, outcome: 'boot_check_remaining' }, failed = { passed: false, outcome: 'failed' };
  const at = task => { const f = V.candidateOf(task).fixed[0]; return asPlain([f.canBoot, f.boot.canStop, f.canReview]); };
  assert.deepEqual(at(make(left)), [true, false, false]);
  const inconclusive = make({ passed: false, outcome: 'boot_inconclusive' }, { run: 1, stage: 'finished' });
  inconclusive.external.fixed[0].failure_report = { name: 'vr-1-a2-cycle-failure.json' };
  assert.deepEqual(at(inconclusive), [true, false, false]);
  assert.equal(V.candidateOf(inconclusive).fixed[0].failureReport, 'vr-1-a2-cycle-failure.json');
  assert.equal(V.residentFacts(inconclusive).verification.st, 'warn');
  assert.match(V.residentFacts(inconclusive).execute.text, /外部AIが個別に実行したテスト/);
  assert.match(V.pathOf(inconclusive).find(s => s.id === 'verify').word, /未判定/);
  const failure = { schema: 'kagiroi.task.cycle_failure.v1', role: 'diagnostic_fallback', release_proof: false, acceptance_eligible: false,
    failed_gates: [{ gate_id: 'cargo-1', reason: 'TEST_FAILED', failed_tests: ['case::one'] }] };
  assert.deepEqual(asPlain(V.failureLines(failure)), ['cargo-1 · TEST_FAILED', '失敗したテスト · case::one']);
  assert.deepEqual(asPlain(V.failureLines({ ...failure, release_proof: true })), []);
  const target = 'PERSISTENT_TARGET_ARTIFACT_STREAM_WINDOW_FAILED';
  assert.deepEqual(asPlain(V.failureLines({ ...failure, target_reason: target, failed_gates: [] })),
    ['OSが起動時に送る記録を確認できませんでした。', target]);
  // A check that failed inside the isolation is the AI's to fix; a failed run outside may be tried again.
  assert.deepEqual(at(make(failed)), [false, false, false]);
  assert.deepEqual(at(make(failed, { run: 1, stage: 'finished' })), [true, false, false]);
  assert.deepEqual(at(make({ passed: true, outcome: 'completed' }, { run: 1, stage: 'finished' })), [false, false, true]);
  for (const [stage, stop] of [['granted', true], ['started', true], ['stop_requested', false]]) {
    const task = make(left, { run: 1, stage });
    assert.deepEqual(at(task), [false, stop, false], stage);
    const step = V.pathOf(task).find(s => s.id === 'verify');
    assert.deepEqual([step.state, step.word], ['now', '隔離の外で検査中'], stage);
    assert.equal(V.residentFacts(task).verification.st, 'run', stage);
  }
  const stopped = make(left, { run: 1, stage: 'stopped' }, [{ sequence: 6, payload: { type: 'resident_boot_check_progressed', fix_id: 'fix-e', run: 1, stage: 'stopped', reason: 'boot_check_vm_busy' } }]);
  assert.deepEqual(at(stopped), [true, false, false]);
  assert.match(V.candidateOf(stopped).fixed[0].verification, /結果なしで終わりました（このMacの仮想マシンが、ほかの作業で使用中だった）/);
  assert.equal(V.residentTimeline(stopped).pop().label, '隔離の外での検査が、結果なしで終わった（このMacの仮想マシンが、ほかの作業で使用中だった）');
  // What the passkey signs names the diff on the page and the next run.
  assert.deepEqual(asPlain(V.bootCheckBinding(stopped, 'fix-e')), { task_id: stopped.task_id, fix_id: 'fix-e', verification_id: 'ver-e', diff_sha256: D, source_commit: stopped.request.source.commit, run: 2 });
  assert.equal(V.bootCheckBinding(stopped, 'fix-x'), null);
  assert.deepEqual(asPlain(V.fixedDiffOf(stopped, 'fix-e')), { name: 'vr-1-proposal.diff', sha256: D });
  const other = make(left); other.external.fixed[0].diff_sha256 = 'e'.repeat(64);
  assert.equal(V.fixedDiffOf(other, 'fix-e'), null);
  for (const change of [t => { t.state = 'awaiting_approval'; }, t => { t.cancel_requested = true; }, t => { t.external.workspace_revision = 3; }]) {
    const task = make(left); change(task);
    assert.equal(V.candidateOf(task).fixed[0].canBoot, false, change.toString());
  }
  assert.equal(V.bootHoldText(null), null);
  assert.match(V.bootHoldText({ reason: 'generation_lifetime_insufficient', allowance_ms: 2400000, generation_remaining_ms: 600000 }), /最長40分.*残り（10分）/);
  assert.match(V.signingSheet('boot').warnings[0], /差分を最後まで読んで/);

  // Re-running an earlier submission is a new boot check of that fix.
  // The later submission's pass cannot go to review while a check is open.
  const repeat = make(failed, { run: 2, stage: 'started' }, [
    { sequence: 6, payload: { type: 'resident_boot_check_progressed', fix_id: 'fix-e', run: 1, stage: 'started' } },
    { sequence: 7, payload: { type: 'resident_verification_finished', fix_id: 'fix-e', ...failed } },
    { sequence: 8, payload: { type: 'resident_candidate_fixed', fix_id: 'fix-b', workspace_revision: 2 } },
    { sequence: 9, payload: { type: 'resident_verification_finished', fix_id: 'fix-b', passed: true, outcome: 'completed' } },
    { sequence: 10, payload: { type: 'resident_boot_check_progressed', fix_id: 'fix-e', run: 2, stage: 'started' } },
  ]);
  repeat.external.fixed.push({ fix_id: 'fix-b', workspace_revision: 2, verification_id: 'ver-b', verification: { passed: true, outcome: 'completed' } });
  assert.equal(V.candidateOf(repeat).fixed[1].canReview, false);
  assert.equal(V.residentFacts(repeat).verification.fixId, 'fix-e');
  assert.equal(V.pathOf(repeat).find(s => s.id === 'verify').state, 'now');
  assert.deepEqual(asPlain(V.residentTimeline(repeat).map(e => e.attempt || e.label)), [
    '版2・検証1回目', '版2・検証1回目・起動検査1回目', '版2・検証1回目・起動検査1回目',
    '検証に出した: 版2・検証2回目', '版2・検証2回目', '版2・検証1回目・起動検査2回目']);
});

check('a review shows its fix and the diff the approval names, as the server reads them', () => {
  const review = { work_kind: 'external_resident', fix_id: 'fix-a', workspace_revision: 2, verification_id: 'ver-a',
    changed_paths: ['src/lib.rs'], review_diff: { name: 'ver-a-review.diff', sha256: 'd'.repeat(64) }, verified_git_tree: 't'.repeat(40), evaluator_inputs_touched: false };
  const task = reviewedTask({ state: 'awaiting_approval', events: [{ sequence: 9, payload: { type: 'approval_requested', review } }] });
  assert.deepEqual(asPlain(V.reviewOf(task)), { fixId: 'fix-a', revision: 2, label: '版2', verificationId: 'ver-a', changedPaths: ['src/lib.rs'],
    reviewDiff: review.review_diff, verifiedTree: 't'.repeat(40), evaluatorTouched: false, canWithdraw: true, canApprove: true });
  assert.equal(V.reviewDiffName(task), 'ver-a-review.diff');
  assert.equal(V.reviewDiffName({ events: [] }), 'review.diff');
  assert.equal(V.reviewOf(reviewedTask()), null);
  assert.equal(V.reviewOf({ ...task, external: null }), null);
  const line = V.residentTimeline(Object.assign(task, { events: task.events.concat(
    { sequence: 10, payload: { type: 'resident_review_withdrawn' } },
    { sequence: 11, payload: { type: 'approval_granted', approval: { owner_presence: { kind: 'webauthn' } } } }) }));
  assert.deepEqual(asPlain(line.map(e => e.label)), ['レビューに出した: 版2', 'レビューを取り下げた', 'あなたが承認した（パスキー）']);

  // A review names one submission. A newer failure on that revision cannot
  // hide its pass, and a different submission's pass cannot stand in for it.
  const named = reviewedTask({ state: 'awaiting_approval', events: [{ sequence: 9, payload: { type: 'approval_requested', review } }] });
  named.external.fixed.push({ fix_id: 'fix-b', workspace_revision: 2, verification_id: 'ver-b', verification: { passed: false, outcome: 'failed' } });
  assert.equal(V.reviewOf(named).label, '版2・検証1回目');
  assert.equal(V.residentFacts(named).verification.fixId, 'fix-a');
  assert.equal(V.reviewCheck(named).ok, true);
  assert.equal(V.pathOf(named).find(s => s.id === 'verify').state, 'done');
  for (const change of [{ fix_id: 'fix-b', verification_id: 'ver-b' }, { verification_id: 'ver-b' }, { verification_id: null }, { fix_id: 'missing' }, { workspace_revision: 1 }]) {
    named.events[0].payload.review = { ...review, ...change };
    assert.equal(V.reviewCheck(named).ok, false, JSON.stringify(change));
  }
});

check('the owner settles an unknown result only after checking, never as unknown, and never commits a write', () => {
  const run = { operation_id: 'rop-u', operation: 'execute' };
  assert.deepEqual(asPlain(V.resolutionRequest(run, { checked: true, outcome: 'failed', effect: 'none' })), { body: { outcome: 'failed', effect: 'none' } });
  for (const [form, field] of [[{ outcome: 'failed', effect: 'none' }, 'checked'], [{ checked: true, outcome: 'unknown', effect: 'none' }, 'outcome'],
    [{ checked: true, outcome: 'failed', effect: 'unknown' }, 'effect']]) assert.equal(V.resolutionRequest(run, form).error.field, field, JSON.stringify(form));
  assert.equal(V.resolutionRequest({ operation: 'write' }, { checked: true, outcome: 'succeeded', effect: 'committed' }).error.field, 'effect');
  assert.equal(V.resolutionRequest({ operation: 'write' }, { checked: true, outcome: 'failed', effect: 'partial' }).body.effect, 'partial');
  const line = V.residentTimeline(residentTask({ events: [
    { sequence: 2, payload: { type: 'resident_operation_accepted', operation_id: 'rop-u', subject_id: SUBJ(1), operation: 'execute', input: {} } },
    { sequence: 3, payload: { type: 'resident_operation_finished', operation_id: 'rop-u', outcome: 'failed', effect: 'none', reclaim: 'done',
      result: { kind: 'resolved', resolved_by: 'owner', resolved_at_unix_ms: 1 } } },
    { sequence: 4, payload: { type: 'resident_operation_accepted', operation_id: 'rop-v', subject_id: SUBJ(1), operation: 'validate', input: {} } },
    { sequence: 5, payload: { type: 'resident_operation_finished', operation_id: 'rop-v', outcome: 'succeeded', effect: 'none', reclaim: 'done',
      result: { kind: 'validated', fix_id: 'fix-a', verification_id: 'ver-a', workspace_revision: 2, passed: false, outcome: 'cancelled_generation_end', wall_time_ms: 5 } } },
    { sequence: 6, payload: { type: 'resident_verification_finished', verification_id: 'ver-a', fix_id: 'fix-a', passed: false, outcome: 'cancelled_generation_end' } },
  ] }));
  const facts = line.filter(e => e.kind === 'fact');
  assert.ok(facts.some(e => e.label === 'あなたが結果を記録した: テストの実行（失敗・作用なし）'), facts.map(e => e.label).join(' / '));
  assert.ok(facts.some(e => e.label === '検証を終えた: 未完了（起動の終わりで止まりました。次の起動で同じ検証をやり直します）'));
  // A stop by the generation's end is not shown as a failure.
  assert.equal(facts.find(e => e.label.startsWith('検証の結果')).tone, '');
});

// #449/#448 part 4 (06A runbook step 4): the owner chooses how the code is
// used, and an OAuth application is approved only on its confirmation value.
check('an OAuth application is approved only when all three questions are answered, and proves nothing by its name or destination', () => {
  const task = runnableTask();
  const request = { purpose: 'admit_resident', binding: { task_id: task.task_id, grant_epoch: 3, oauth_client_id: 'kcl-1', redirect_host: 'chatgpt.com' } };
  const oauth = { admission_id: 'adm-o', state: 'pending', client_name_as_typed: 'ChatGPT\u202e', client_name_verified: false, via: 'oauth',
    oauth_client_id: 'kcl-1', redirect_host: 'chatgpt.com', oauth_confirmation: 'K7M-2QX', oauth_scope: 'resident offline_access', oauth_offline: true,
    invitation_id: 'inv-o', task_id: task.task_id, invitation_label: null,
    role: 'writer', operations: ['read', 'write'], applied_at_unix_ms: NOW, owner_presence_request: request,
    // Never a secret in a row, whatever arrives beside the listed fields.
    poll_secret: 'krp_secret', access_token: 'kra_secret', refresh_token: 'krr_secret', code: 'ABCD2345' };
  const [row] = V.admissionsOf([oauth], task);
  assert.deepEqual(asPlain([row.via, row.clientId, row.redirectHost, row.offline, row.canApprove]), ['oauth', 'kcl-1', 'chatgpt.com', true, true]);
  const yes = { started: true, target: true, typed: 'k7m2qx' };
  assert.equal(V.approveEnabled(row, yes), true);
  for (const change of [{ started: null }, { started: false }, { target: null }, { target: false }, { typed: '' }, { typed: 'K7M2Q' }, { typed: 'K7M2QY' }]) assert.equal(V.approveEnabled(row, { ...yes, ...change }), false, JSON.stringify(change));
  assert.equal(V.approveEnabled(row, undefined), false);
  // The applicant's own text keeps its reordering mark for the screen.
  assert.deepEqual(asPlain(V.hiddenMarks(row.name)), ['ChatGPT', { mark: 'U+202E' }]);
  // The presence request is the server's object, binding client and destination as it came.
  assert.equal(row.request, request);
  const shown = JSON.stringify(asPlain(row));
  for (const secret of ['krp_secret', 'kra_secret', 'krr_secret', 'ABCD2345']) assert.ok(!shown.includes(secret), secret);
  // Without its six characters an OAuth application is not approved, whatever was typed.
  const [blind] = V.admissionsOf([{ ...oauth, oauth_confirmation: null }], task);
  assert.deepEqual(asPlain([blind.canApprove, V.approveEnabled(blind, yes)]), [false, false]);
  assert.match(blind.approveNote, /6文字を、サーバーから受け取れていません。許可しないでください。/);
  // An invitation's application has none of the OAuth fields: only the first question is asked.
  const [plain] = V.admissionsOf([{ ...oauth, via: 'invitation' }], task);
  assert.deepEqual(asPlain([plain.via, plain.confirmation, plain.clientId, plain.redirectHost]), ['invitation', null, null, null]);
  assert.deepEqual([V.approveEnabled(plain, { started: true }), V.approveEnabled(plain, {})], [true, false]);
  // An attached 作業 (H7) was asked for by the owner: it goes straight to the paper.
  const [attach] = V.admissionsOf([{ ...oauth, via: 'attach', oauth_confirmation: null }], task);
  assert.deepEqual(asPlain([attach.via, attach.canApprove, V.approveEnabled(attach, {})]), ['attach', true, true]);
});

check('an application is approved only while the server\'s binding names what the owner saw', () => {
  const task = runnableTask();
  const binding = { task_id: task.task_id, grant_epoch: 3, admission_request_id: 'adm-o', connection_id: 'conn-o', role: 'writer', operations: ['read', 'write'],
    expires_at_unix_ms: NOW + 1, oauth_client_id: 'kcl-1', oauth_redirect_host: 'chatgpt.com' };
  const listed = { admission_id: 'adm-o', state: 'pending', client_name_as_typed: 'ChatGPT', via: 'oauth', oauth_client_id: 'kcl-1', redirect_host: 'chatgpt.com',
    oauth_confirmation: 'K7M-2QX', oauth_scope: 'resident', oauth_offline: false, invitation_id: 'inv-o', task_id: task.task_id, role: 'writer',
    operations: ['read', 'write'], applied_at_unix_ms: NOW, owner_presence_request: { purpose: 'admit_resident', binding } };
  const rowOf = (a) => V.admissionsOf([a], task)[0];
  const shown = rowOf(listed);
  const warnings = row => V.signingSheet(row.via === 'attach' ? 'attach' : 'admit', row).warnings.join('');
  assert.match(warnings(shown), /自動更新を求めていません。.*10分（600秒）.*もう一度つないで/);
  const refresh = warnings(rowOf({ ...listed, oauth_offline: true, oauth_scope: 'resident offline_access' }));
  assert.match(refresh, /自動で更新/);
  assert.doesNotMatch(refresh, /600秒/);
  for (const via of ['invitation', 'attach']) assert.doesNotMatch(warnings(rowOf({ ...listed, via })), /600秒/);
  assert.doesNotMatch(warnings(rowOf({ ...listed, oauth_offline: null })), /600秒/);
  assert.equal(V.admissionUnchanged(rowOf(listed), shown), true);
  const withBinding = extra => ({ ...listed, owner_presence_request: { purpose: 'admit_resident', binding: { ...binding, ...extra } } });
  // The binding the server signs must name the client, the code target and this application.
  for (const [what, changed] of [
    ['binding client', withBinding({ oauth_client_id: 'kcl-2' })], ['binding code target', withBinding({ oauth_redirect_host: 'evil.example' })],
    ['binding application', withBinding({ admission_request_id: 'adm-x' })], ['binding role', withBinding({ role: 'reader' })],
    ['binding operations', withBinding({ operations: ['read', 'write', 'execute'] })],
    ['listed client', { ...listed, oauth_client_id: 'kcl-2' }], ['listed code target', { ...listed, redirect_host: 'evil.example' }],
    ['automatic renewal', { ...listed, oauth_offline: true, oauth_scope: 'resident offline_access' }],
    ['confirmation', { ...listed, oauth_confirmation: 'ABC-DEF' }], ['flow', { ...listed, via: 'invitation' }], ['expiry', { ...listed, grant_expires_at_unix_ms: NOW + 2 }],
  ]) assert.equal(V.admissionUnchanged(rowOf(changed), shown), false, what);
  assert.equal(V.admissionUnchanged(null, shown), false);
  // An invitation's application: its binding names no client and no code target.
  // An attached application names the connection's recorded client and destination.
  const attach = { ...listed, via: 'attach', oauth_confirmation: null };
  assert.equal(V.admissionUnchanged(rowOf(attach), rowOf(attach)), true);
  assert.equal(V.admissionUnchanged(rowOf({ ...attach, owner_presence_request: { purpose: 'admit_resident', binding: { ...binding, oauth_redirect_host: 'evil.example' } } }), rowOf(attach)), false);
  const plainBinding = { ...binding, oauth_client_id: undefined, oauth_redirect_host: undefined };
  const plain = { ...listed, via: 'invitation', owner_presence_request: { purpose: 'admit_resident', binding: plainBinding } };
  assert.equal(V.admissionUnchanged(rowOf(plain), rowOf(plain)), true);
  const smuggled = { ...plain, owner_presence_request: { purpose: 'admit_resident', binding: { ...plainBinding, oauth_redirect_host: 'evil.example' } } };
  assert.equal(V.admissionUnchanged(rowOf(smuggled), rowOf(plain)), false);
});

// ---- 許可証と灯り: the external AI's screens. Every state is read from the
// Task record, the roster or /context; a state without its source is never
// the state before it.
const MIN = 60000;
const CONN = (n, extra) => Object.assign({ connection_id: 'conn-' + String(n).repeat(32), subject_id: SUBJ(n), client_name_as_typed: 'ChatGPT', display_name: 'アシスタント', provider: 'openai_dots', provider_verified: false,
  tasks: ['task-' + 'e'.repeat(64)], first_task_id: 'task-' + 'e'.repeat(64), created_at_unix_ms: NOW - 9 * MIN, revoked: null, live_access_tokens: 1, refresh_expires_at_unix_ms: null, awaiting_first_token: false,
  oauth: { client_id: 'kcl-1', scope: 'resident', offline: false }, flow: 'oauth', redirect_host: 'chatgpt.com', base_matches_current: true, refresh_used: false,
  first_token_unix_ms: NOW - 8 * MIN, delivered: true, initialized_unix_ms: null, first_contact_unix_ms: null, last_contact_unix_ms: null }, extra || {});
// A v4 Task with one AI, built from events; `o.ops` are [operation, outcome, result].
function permitTask(o) {
  const x = o || {}, ops = x.operations || ['observe', 'read', 'interact', 'write', 'execute', 'validate'];
  const events = [{ sequence: 1, payload: { type: 'task_submitted' } }, { sequence: 2, payload: { type: 'resident_admitted', subject_id: SUBJ(1), connection_id: CONN(1).connection_id, display_name: 'アシスタント', provider: x.provider || 'openai_dots', role: x.role || 'writer', operations: ops, presence: {}, oauth: { client_id: 'kcl-1', redirect_host: x.host || 'chatgpt.com' } } }];
  const operations = [];
  let seq = 2;
  const push = payload => { events.push({ sequence: ++seq, payload }); return seq; };
  if (x.pen) push({ type: 'resident_writer_assigned', subject_id: SUBJ(1), writer_epoch: 1, presence: {} });
  (x.ops || []).forEach(([operation, outcome, result], i) => {
    const id = 'rop-' + i;
    const accepted = push({ type: 'resident_operation_accepted', operation_id: id, subject_id: SUBJ(1), operation, input: operation === 'write' ? { path: 'README.md' } : {} });
    if (outcome !== 'accepted') { if (operation !== 'interact') push({ type: 'resident_operation_started', operation_id: id, run_id: 'run-' + i }); }
    if (!['accepted', 'started'].includes(outcome)) push({ type: 'resident_operation_finished', operation_id: id, outcome, effect: 'none', reclaim: 'done', result: result || (operation === 'write' ? { kind: 'saved', revision: 1 } : { kind: 'message_posted', panel: 'progress' }) });
    operations.push({ operation_id: id, subject_id: SUBJ(1), operation, state: outcome, accepted_sequence: accepted });
  });
  if (x.after) x.after(push);
  return Object.assign({ task_id: 'task-' + 'e'.repeat(64), state: 'ready', cancel_requested: false, sequence: seq, events, request: { intent: '起動の説明を直す', work: { kind: 'external_resident', path_scope: ['README.md'], read_scope: ['README.md', 'docs'], execute_profiles: ['rust_cargo_test'], expires_at_unix_ms: NOW + 3 * 86400000 } },
    external: { status: 'awaiting_input', grant_epoch: 1, writer_epoch: 1, writer: x.pen ? SUBJ(1) : null, workspace_revision: (x.ops || []).filter(p => p[0] === 'write' && p[1] === 'succeeded').length, candidate_head: null,
      residents: [{ subject_id: SUBJ(1), connection_id: CONN(1).connection_id, display_name: 'アシスタント', provider: x.provider || 'openai_dots', provider_verified: false, role: x.role || 'writer', operations: ops, expires_at_unix_ms: NOW + 86400000, state: x.state || 'active' }],
      operations, blocked_by_unknown: operations.filter(p => p.state === 'unknown').map(p => p.operation_id), fixed: [], handoff: null, expired: false } }, x.task || {});
}
const summaryOf = t => { const { events, ...rest } = t; return { ...rest, external: { ...t.external, residents: t.external.residents.map(({ operations, connection_id, ...r }) => r), operations: { recorded: t.external.operations.length, open: t.external.operations.filter(o => o.state === 'accepted' || o.state === 'started').length } } }; };
const STOPPED = { kind: 'executed', workspace_revision: 1, run_outcome: 'cancelled', exit_code: null, wall_time_ms: 900, stop: { requested_by: 'role_changed', confirmation: 'stopped', stop_ms: 820 } };
const LOOSE = { kind: 'executed', workspace_revision: 1, run_outcome: 'outcome_unknown', exit_code: null, wall_time_ms: 5000, stop: { requested_by: 'role_changed', confirmation: 'stop_unconfirmed', stop_ms: null } };
const permit = (t, c, o) => V.permitOf(t, SUBJ(1), c === undefined ? CONN(1) : c, Object.assign({ now: NOW, startedAt: NOW - 20 * MIN }, o || {}));

check('a permit is green only for a recorded success, and each state has its own source', () => {
  const st = (o, c, x) => { const p = permit(permitTask(o), c, x); return [p.state, p.tone]; };
  const arrivedConn = CONN(1, { first_contact_unix_ms: NOW - MIN, last_contact_unix_ms: NOW - MIN });
  assert.deepEqual(st({}), ['admitted', 'blue']);
  assert.deepEqual(st({}, undefined, { startedAt: NOW - MIN }), ['quiet', 'blue']);
  assert.deepEqual(st({}, arrivedConn), ['arrived', 'blue']);
  assert.deepEqual(st({ ops: [['interact', 'succeeded']] }, arrivedConn), ['active', 'green']);
  for (const outcome of ['failed', 'cancelled', 'expired']) assert.deepEqual(st({ ops: [['interact', outcome, { kind: 'closed', reason: 'x' }]] }, arrivedConn), ['arrived', 'blue'], outcome);
  assert.deepEqual(st({ pen: true, ops: [['write', 'accepted']] }), ['accepted', 'blue']);
  assert.deepEqual(st({ pen: true, ops: [['execute', 'started']] }), ['working', 'blue']);
  assert.deepEqual(st({ pen: true, ops: [['validate', 'started']] }), ['verifying', 'blue']);
  assert.deepEqual(st({ pen: true, ops: [['execute', 'unknown', LOOSE]] }), ['unconfirmed', 'red']);
  assert.deepEqual(st({ pen: true, ops: [['execute', 'unknown', { kind: 'closed', reason: 'outcome_unknown' }]] }), ['unknown', 'red']);
  assert.deepEqual(st({ state: 'left' }), ['left_key', 'amber']);
  assert.deepEqual(st({ state: 'revoked' }), ['removed', '']);
  assert.deepEqual(st({ state: 'revoked' }, CONN(1, { revoked: 'connection_revoked' })), ['revoked', '']);
  assert.deepEqual(st({ state: 'revoked' }, CONN(1, { revoked: 'refresh_token_reused' })), ['revoked_refresh', 'red']);
  assert.deepEqual(st({ state: 'revoked' }, CONN(1, { revoked: 'authorization_code_reused' })), ['revoked_code', 'red']);
  // A dead key whose grant still stands is not a finished stop.
  assert.deepEqual(st({}, CONN(1, { revoked: 'connection_revoked' })), ['partial', 'amber']);
  assert.deepEqual(st({ task: { state: 'completed' } }), ['ended', '']);
  // An accepted run that waits for the next run of the server waits, it has not failed.
  const waits = permit(permitTask({ pen: true, ops: [['execute', 'accepted']] }), undefined, { holds: [{ operation_id: 'rop-0' }] });
  assert.equal(waits.stateLabel, '次の起動を待つ');
  // The pen taken back while its run has not ended yet.
  const t = permitTask({ pen: true, ops: [['execute', 'started']], after: push => push({ type: 'resident_writer_assigned', subject_id: null, writer_epoch: 2 }) });
  t.external.writer = null;
  assert.equal(permit(t).stateLabel, '止めています');
});

check('the six characters match by what was typed only, whatever the width, the case and the separator', () => {
  for (const typed of ['K7M-2QX', 'k7m2qx', 'Ｋ７Ｍ－２ＱＸ', ' K7M 2QX ']) assert.equal(V.confirmationMatches(typed, 'K7M-2QX'), 'match', typed);
  assert.equal(V.confirmationMatches('K7M', 'K7M-2QX'), 'incomplete');
  for (const typed of ['K7M2QY', 'AAAAAA', 'K7M2QXX']) assert.equal(V.confirmationMatches(typed, 'K7M-2QX'), 'mismatch', typed);
  assert.equal(V.confirmationMatches('K7M2QX', null), 'missing');
  assert.equal(V.confirmationMatches('', ''), 'missing');
});

check('a destination is compared only where there is something to compare with, and only loopback OAuth can name an app on this Mac', () => {
  const row = (host, via) => ({ via: via || 'oauth', redirectHost: host });
  assert.deepEqual(asPlain([V.targetOf(row('chatgpt.com'), 'openai_dots').id, V.targetOf(row('chat-gpt.example'), 'openai_dots').id, V.targetOf(row('connect.example'), 'meta_muse').id, V.targetOf(row('127.0.0.1'), 'local_test').id, V.targetOf(row(null, 'invitation'), 'other').id]),
    ['same', 'different', 'incomparable', 'mac', 'none']);
  for (const host of ['127.0.0.1', '127.0.0.1:53211', 'localhost', 'app.localhost', '[::1]:80']) assert.deepEqual(asPlain(V.providersFor(row(host)).map(p => p.id)), ['mac_muse', 'mac_claude_code', 'mac_codex', 'local_test', 'other'], host);
  for (const host of ['chatgpt.com', 'localhost.example.com', '127.0.0.1.example.com']) assert.deepEqual(asPlain(V.providersFor(row(host)).map(p => p.id)), ['openai_dots', 'meta_muse', 'other'], host);
  assert.deepEqual(asPlain(V.providersFor(row(null, 'invitation')).map(p => p.id)), ['local_test', 'other']);
});

check('止まりました is said only when the level is gone, nothing is open and every stop is confirmed', () => {
  const base = { subject: SUBJ(1), name: 'アシスタント', provider: 'openai_dots' };
  const taken = (ops, after) => { const t = permitTask({ pen: true, ops, after: push => { push({ type: 'resident_writer_assigned', subject_id: null, writer_epoch: 2 }); if (after) after(push); } }); t.external.writer = null; return t; };
  const pen = (t, o) => V.stopReceipt({ ...base, level: 'pen', connection: CONN(1), tasks: [t], ...o });
  // Asked, the record still names the writer.
  assert.deepEqual([pen(permitTask({ pen: true })).id, pen(permitTask({ pen: true })).verdict], ['stopping', '止めています']);
  // Gone, but the run has not ended.
  assert.equal(pen(taken([['execute', 'started']])).verdict, '止めています');
  assert.equal(pen(taken([['execute', 'accepted']])).verdict, '止めています');
  // Ended with a confirmed stop.
  const done = pen(taken([['write', 'succeeded'], ['execute', 'cancelled', STOPPED]]));
  assert.deepEqual([done.id, done.verdict, done.done], ['pen', '書き込みは止まりました（0.8秒）', true]);
  assert.equal(done.lines[3].text, '保存済みの変更 版1（反映していません）、許可と鍵（読むことはできます）');
  assert.equal(done.footnote, 'アシスタントそのものはOpenAIのサーバーで動いています。Kagiroiが止めたのは、この作業への操作です。');
  // A stop that was not confirmed, or a result nobody knows, is never 止まりました.
  assert.equal(pen(taken([['execute', 'unknown', LOOSE]])).verdict, '止まったと確認できません');
  assert.equal(pen(taken([['execute', 'unknown', { kind: 'closed', reason: 'outcome_unknown' }]])).verdict, '止まったと確認できません');
  const previous = taken([['execute', 'cancelled', STOPPED]]);
  const boundary = { afterSequence: { [previous.task_id]: previous.events.at(-1).sequence } };
  assert.equal(pen(previous, boundary).verdict, '書き込みは止まりました');
  const unresolved = taken([['execute', 'unknown', LOOSE]]);
  assert.equal(pen(unresolved, {afterSequence:{[unresolved.task_id]:999}}).id, 'unconfirmed');
  // A verification already started belongs to the Task and continues.
  const v = pen(taken([['validate', 'started']]));
  assert.deepEqual([v.verdict, v.checks], ['書き込みは止まりました', 1]);
  assert.match(v.lines[3].text, /検証1件（Kagiroiの処理なので続いています）/);
  // Nothing was running.
  assert.equal(pen(taken([])).nothing, true);
  // A summary names no operation: the stop cannot be confirmed from it.
  assert.equal(pen(summaryOf(taken([['execute', 'cancelled', STOPPED]]))).id, 'stopping');
  // Leaving the 作業: the grant is gone and nothing is open, a running check included.
  const gone = (o) => { const t = permitTask({ state: 'revoked', ...o }); return V.stopReceipt({ ...base, level: 'task', connection: CONN(1), tasks: [t] }); };
  assert.equal(gone({}).verdict, '止まりました');
  assert.equal(gone({ ops: [['validate', 'started']] }).verdict, '止めています');
  assert.equal(V.stopReceipt({ ...base, level: 'task', connection: CONN(1), tasks: [permitTask()] }).verdict, '止めています');
  // The key: every 作業 of it, and the key itself.
  const dead = CONN(1, { revoked: 'connection_revoked' });
  const key = (tasks, conn, o) => V.stopReceipt({ ...base, level: 'key', connection: conn, tasks, ...o });
  const t1 = permitTask({ state: 'revoked' }), t2 = { ...permitTask(), task_id: 'task-2' };
  assert.equal(key([t1], dead).verdict, '止まりました');
  assert.equal(key([t1], CONN(1)).verdict, '止めています');
  assert.equal(key([t1, t2], dead).verdict, '止めています');
  assert.equal(key([t1], null).verdict, '止めています');
  const partial = key([t1, t2], dead, { answer: { tasks: [{ task_id: t1.task_id, outcome: 'revoked' }, { task_id: 'task-2', outcome: 'resources_busy' }] } });
  assert.deepEqual([partial.id, partial.verdict, partial.failed.length], ['partial', '一部が残っています', 1]);
  assert.match(partial.lines[3].text, /「起動の説明を直す」の許可/);
  // The outcome the server answered is settled by the record once it changes.
  assert.equal(key([t1, { ...permitTask({ state: 'revoked' }), task_id: 'task-2' }], dead, { answer: { tasks: [{ task_id: 'task-2', outcome: 'resources_busy' }] } }).verdict, '止まりました');
  // No answer is neither: the record decides.
  assert.equal(pen(permitTask({ pen: true }), { lost: true }).verdict, '返事がありません。記録を確かめています');
  assert.equal(pen(taken([]), { lost: true }).id, 'pen');
  assert.equal(pen(permitTask({ pen: true }), { notRecorded: true }).verdict, '止める依頼は、記録されていません');
  assert.equal(pen(permitTask({ pen: true }), { refused: true }).verdict, '受け付けられませんでした。記録は変わっていません');
  // The mock's own footnote, and what is preselected.
  assert.match(V.stopReceipt({ ...base, provider: 'local_test', level: 'task', connection: CONN(1), tasks: [t1] }).footnote, /このMacの模擬クライアントです/);
  assert.deepEqual(asPlain([V.stopDefault(permit(permitTask({ pen: true }))), V.stopDefault(permit(permitTask())), V.stopLevelsOf(permit(permitTask())).map(l => l.id)]), ['pen', 'key', ['task', 'key']]);
});

check('a lost answer is neither success nor failure, and only a refusal says the record is unchanged', () => {
  for (const kind of ['timeout', 'network']) assert.deepEqual(asPlain(V.lostAnswer({ kind, message: 'x' })), { lost: true, refused: false, text: '返事がありません。記録を読み直しています。' });
  const refused = V.lostAnswer({ kind: 'http', message: 'not_found_or_forbidden', detail: 'grant_not_changed', status: 404 });
  assert.deepEqual(asPlain([refused.lost, refused.refused, refused.text, refused.code]), [false, true, '受け付けられませんでした。記録は変わっていません。', 'not_found_or_forbidden']);
  assert.ok(!V.lostAnswer({ kind: 'timeout' }).text.includes('変わっていません'));
  assert.equal(V.LOST_WAIT_MS, 8000);
});

check('交代 has one pen: the new writer is offered only after the old one is confirmed stopped', () => {
  const two = (o, change) => {
    const t = permitTask(o);
    t.external.residents.push({ subject_id: SUBJ(2), connection_id: CONN(2).connection_id, display_name: 'Muse', provider: 'meta_muse', provider_verified: false, role: 'writer', operations: ['read', 'write'], expires_at_unix_ms: NOW + 1, state: 'active' });
    if (change) change(t);
    const roster = { connections: [CONN(1, { first_contact_unix_ms: NOW }), CONN(2, { display_name: 'Muse', first_contact_unix_ms: NOW })] };
    return V.handoverOf(t, V.permitsOf([t], roster, { now: NOW }));
  };
  const held = two({ pen: true });
  assert.deepEqual([held.at, held.from.name, held.to.name, held.canTake, held.canGive, held.text], [0, 'アシスタント', 'Muse', true, false, '書き込み担当は1人です。アシスタントの処理が止まったと確認できるまで、Museには渡しません。']);
  const free = push => push({ type: 'resident_writer_assigned', subject_id: null, writer_epoch: 2 });
  const takenBack = (ops) => two({ pen: true, ops, after: free }, t => { t.external.writer = null; });
  assert.deepEqual([takenBack([['execute', 'started']]).at, takenBack([['execute', 'started']]).canGive], [1, false]);
  const loose = takenBack([['execute', 'unknown', LOOSE]]);
  assert.deepEqual([loose.canGive, loose.blocked, loose.text], [false, true, 'アシスタントの処理が止まったと確認できません。確認できるまで渡しません。']);
  const quiet = takenBack([['execute', 'cancelled', STOPPED]]);
  assert.deepEqual([quiet.at, quiet.canGive, quiet.from.name, quiet.to.name], [3, true, 'アシスタント', 'Muse']);
  const given = two({ pen: true, after: push => { free(push); push({ type: 'resident_writer_assigned', subject_id: SUBJ(2), writer_epoch: 3, presence: {} }); } }, t => { t.external.writer = SUBJ(2); });
  assert.deepEqual([given.at, given.text], [4, 'Museに任せました。まだ操作の記録はありません。']);
  const ai = two({ pen: true }, t => { t.external.handoff = { handoff_id: 'h', from_subject: SUBJ(1), to_subject: SUBJ(2), stage: 'closing' }; });
  assert.deepEqual([ai.ai, ai.at, ai.canAbort, ai.canGive, ai.text], [true, 1, true, false, 'アシスタントが、あなたの確認なしで渡せる許可を使って、Museに渡そうとしています。']);
  assert.deepEqual(asPlain(held.rail.map(r => r.label)), ['書き込みを止める', '終わったことを確かめる', '候補を残す', '任せる', '最初の操作']);
  assert.deepEqual(asPlain(held.drops), ['会話', '鍵', '相手の記憶', 'このMacのほかのファイル']);
});

// 迎える: what the guide needs to go on with everything on this Mac in order.
const LOOPBACK_MCP = 'http://127.0.0.1:12082/mcp';
const guideWorld = o => {
  const x = o || {}, pub = x.pub || null, task = x.task === undefined ? { ...permitTask(), external: { residents: [], expired: false } } : x.task;
  const roster = { activity: [], decided: [], entrance: { reach: pub ? 'declared_public' : 'mac_only', listening: true, mcp_url: pub ? pub + '/mcp' : LOOPBACK_MCP, public_url: pub, closed: false }, ...(x.roster || {}) };
  return { pageOk: true, presence: { registered: 1 }, gate: { open: true, text: '' }, reach: V.reachOf(roster, { listening: 'http://127.0.0.1:12082' }, NOW), roster, task, permit: null, admission: null, invitation: null, restarted: false, ...(x.facts || {}) };
};
const guide = (kind, o) => { const m = V.guideModel(kind, guideWorld(o)); return { ...m, step: id => m.steps.find(s => s.id === id) || null }; };
const MAC_AIS = ['mac-muse', 'mac-claude', 'mac-codex', 'mac-other'];

check('an AI on this Mac is welcomed with the loopback entrance alone, and a cloud one still waits for a public name', () => {
  assert.deepEqual(asPlain(V.GUIDE_PLACES.map(p => [p.id, Object.values(V.GUIDES).filter(g => g.place === p.id).map(g => g.id)])), [['mac', ['practice', ...MAC_AIS]], ['cloud', ['dots', 'muse', 'other']]]);
  for (const kind of MAC_AIS) {
    const m = guide(kind);
    assert.deepEqual(asPlain([m.decided, m.current, m.step('register'), m.step('route').state, m.step('route').lock, m.step('invite').state]), [true, 'route', null, 'outside', null, 'todo'], kind);
    const labels = { 'mac-muse': 'mac_muse', 'mac-claude': 'mac_claude_code', 'mac-codex': 'mac_codex', 'mac-other': 'other' };
    const provider = V.GUIDES[kind].provider;
    assert.equal(provider, labels[kind], kind);
    assert.equal(V.admissionApproval({ displayName: '任意の名前', provider }).body.provider, provider);
    const host = '127.0.0.1:27890';
    const recorded = permit(permitTask({ provider, host }), CONN(1, { provider, redirect_host: host, client_name_as_typed: '申請者の自称' }));
    const label = kind === 'mac-other' ? 'その他' : V.GUIDES[kind].short;
    const owner = recorded.facts.find(f => f.mark === 'owner');
    assert.ok(owner.text.includes('提供元は未確認') && owner.text.includes(label), kind);
    assert.equal(recorded.practice, false);
    assert.equal(V.guideKindOf(recorded), kind);
    assert.deepEqual(MAC_AIS.filter(k => V.guideOwns(k, recorded)), [kind]);
    assert.equal(V.guideOwns(kind, { ...recorded, onThisMac: false }), false);
  }
  for (const kind of ['muse', 'other']) {
    const m = guide(kind), lock = '公開の入口が決まるまで、ここから先は進みません。';
    assert.deepEqual(asPlain([m.decided, m.current, m.step('register').lock, m.step('invite').lock, m.step('match').lock]), [false, 'route', lock, lock, lock], kind);
    assert.equal(guide(kind, { pub: 'https://kagiroi.example' }).decided, true, kind);
  }
  // Under a public name the entrance calls itself by that name only: an AI on this Mac cannot use the loopback address.
  const named = guide('mac-muse', { pub: 'https://kagiroi.example' });
  assert.equal(named.step('route').state, 'locked');
  assert.match(named.step('route').lock, /--public-url を付けずに/);
  assert.equal(named.step('invite').lock, named.step('route').lock);
});

check('the lines for an AI on this Mac carry this entrance\'s own loopback address and nothing secret', () => {
  const lines = (kind, name, url) => V.localSteps(kind, { mcpUrl: url === undefined ? LOOPBACK_MCP : url, name, setup: 'python3 local_ai_setup.py' });
  const commands = s => asPlain(s.connect.concat(s.start || [], s.undo).map(x => x.command));
  assert.deepEqual(commands(lines('mac-muse', 'Muse')), [
    'python3 local_ai_setup.py hermes --url http://127.0.0.1:12082/mcp --profile kagiroi-muse',
    'python3 local_ai_setup.py hermes --url http://127.0.0.1:12082/mcp --profile kagiroi-muse --apply',
    'hermes -p kagiroi-muse mcp login kagiroi', 'hermes -p kagiroi-muse chat', 'hermes -p kagiroi-muse mcp logout kagiroi', 'hermes profile delete kagiroi-muse']);
  assert.deepEqual(commands(lines('mac-claude', 'Claude Code')).slice(1, 4), ['claude mcp add --transport http kagiroi http://127.0.0.1:12082/mcp', 'claude mcp login kagiroi', 'claude']);
  assert.deepEqual(commands(lines('mac-codex', 'Codex')).slice(1, 3), ['codex mcp add kagiroi --url http://127.0.0.1:12082/mcp', 'codex mcp login kagiroi --scopes resident,offline_access']);
  // Two of one AI keep a connection each: one key used by two would be revoked as a replay.
  assert.ok(commands(lines('mac-muse', 'Muse 2')).every(c => c.includes('kagiroi-muse-2')));
  assert.deepEqual(commands(lines('mac-claude', 'Claude Code 2')).slice(0, 3), ['mkdir -p ~/kagiroi-ai/claude-code-2 && cd ~/kagiroi-ai/claude-code-2', 'claude mcp add --transport http kagiroi-2 http://127.0.0.1:12082/mcp', 'claude mcp login kagiroi-2']);
  assert.deepEqual(asPlain(lines('mac-other', 'わたしのAI')), { url: LOOPBACK_MCP, connect: [], start: null, undo: [] });
  for (const url of ['https://kagiroi.example/mcp', 'http://192.168.0.5:12082/mcp', 'http://127.0.0.1.example:12082/mcp', 'http://127.0.0.1:12082/mcp; true', 'http://127.0.0.1:12082/', null]) assert.equal(lines('mac-muse', 'Muse', url), null, String(url));
  for (const kind of ['practice', 'dots', 'muse', 'other']) assert.equal(lines(kind, 'x'), null, kind);
});

check('the owner\'s request reaches the AI through the entrance, and the form says so', () => {
  // The names the entrance answers with: `participant.task` of describe.
  for (const word of ['kagiroi_describe', 'participant.task.intent', 'path_scope', 'kagiroi_validate', 'kagiroi_observe']) assert.ok(V.WORK_ASK.includes(word), word);
  assert.match(V.INTENT_NOTE, /そのまま読みます/);
});

check('several AIs on this Mac are kept apart: a free name, their own guide and their own attempt', () => {
  const living = ['Muse', 'muse 2'].map(name => ({ name, ended: false, tag: 'aaaa' }));
  assert.deepEqual([V.nextName('Muse', living), V.nextName('Codex', living), V.nextName('', living)], ['Muse 3', 'Codex', '']);
  const other = (name, onThisMac) => ({ provider: 'other', name, onThisMac });
  assert.deepEqual([other('Muse 2', true), other('Claude Code', null), other('codex', true), other('わたしのAI', true), other('わたしのAI', null), other('Muse', false), { provider: 'meta_muse', name: 'Muse' }, { provider: 'local_test', name: 'x' }].map(V.guideKindOf),
    ['mac-other', 'other', 'mac-other', 'mac-other', 'other', 'other', 'muse', 'practice']);
  const unknownLocation = { provider: 'other', onThisMac: null };
  assert.equal(V.guideKindOf(unknownLocation), 'other');
  assert.equal(V.guideOwns('mac-other', unknownLocation), false);
  assert.equal(V.guideOwns('other', unknownLocation), true);
  // Legacy choices keep the original label. No name upgrades a permit.
  assert.deepEqual([V.guideOwns('mac-codex', other('Muse', true)), V.guideOwns('mac-muse', other('Muse 2', true)), V.guideOwns('mac-muse', other('ミューズ', true)),
    V.guideOwns('other', other('Muse', true)), V.guideOwns('mac-muse', { provider: 'meta_muse', name: 'Muse', onThisMac: false })], [false, false, false, false, false]);
  // What the AI before did at the entrance is not this one's progress.
  const seen = (stage, at) => ({ stage, count: 1, first_unix_ms: at, last_unix_ms: at, via_relay_proof: false });
  const before = { activity: [seen('registered', NOW - 9 * MIN), seen('authorize_opened', NOW - 9 * MIN), seen('first_call', NOW - 7 * MIN)], decided: [{ decided_unix_ms: NOW - 6 * MIN, decision: 'approved', via: 'oauth' }] };
  const second = guide('mac-claude', { roster: before });
  assert.deepEqual([second.current, second.step('invite').state, second.step('route').result, V.guideHeard('mac-claude', before, null)], ['route', 'todo', 'ターミナルで、上から順に実行します', false]);
  const opened = { ...before, activity: before.activity.concat(seen('authorize_opened', NOW - MIN)) };
  assert.deepEqual([guide('mac-claude', { roster: opened }).current, guide('mac-claude', { roster: opened }).step('invite').state, V.guideHeard('mac-claude', opened, null)], ['invite', 'yours', true]);
});

check('a stop of an AI on this Mac never says that it runs on a provider\'s server', () => {
  const t = permitTask({ provider: 'other', host: '127.0.0.1:27890', state: 'revoked' }), connection = CONN(1, { provider: 'other', display_name: 'Muse', redirect_host: '127.0.0.1:27890' });
  assert.equal(V.permitOf(t, SUBJ(1), connection, { now: NOW }).onThisMac, true);
  const note = c => V.stopReceipt({ subject: SUBJ(1), name: 'Muse', provider: 'other', level: 'task', connection: c, tasks: [t] }).footnote;
  assert.equal(note(connection), 'Muse そのものは止めていません（このMacで動くプログラムです）。Kagiroiが止めたのは、この作業への操作です。');
  assert.match(note(CONN(1, { provider: 'other', redirect_host: 'ai.example' })), /提供元のサーバーで動いています/);
});

// ---- GET /integration on the owner's screen, and the warning beside a new
// Task's scope.
const TID = n => 'task-' + String(n).repeat(64).slice(0, 64);
const scoped = (n, paths, o) => Object.assign({ task_id: TID(n), state: 'ready', cancel_requested: false, record_integrity: { status: 'verified' },
  request: { intent: '作業' + n, work: { kind: 'external_resident', path_scope: paths } } }, o);
const accepted = (...numbers) => numbers.map(n => scoped(n, ['x' + n], { state: 'completed' }));
const branch = (n, state, o) => Object.assign({ task_id: TID(n), target_ref: 'refs/heads/kagiroi/t' + n, state }, o);
const CHECKED_AT = new Date(2026, 11, 28, 21, 49).getTime();
const TREE = '9'.repeat(40);
function integration(branches, o) {
  const x = o || {}, taken = x.taken || [];
  return Object.assign({ status: 'checked', checked_at_unix_ms: x.together === null ? null : CHECKED_AT, branches, accepted: { total: branches.length, shown: branches.length, not_shown: 0, not_shown_not_in_head: 0 },
    together: { tasks: taken.map(TID), tree: TREE, left_out: x.left || [] }, overlaps: { open_tasks: 0, pairs: [], pairs_total: 0 }, unverifiable_records: 0,
    candidate: taken.length ? { commands: ['git one', 'git two'], verify: 'git check', tree: TREE, push: false } : null }, x.view, x.together === null ? { together: null, candidate: null } : null);
}
const leftOut = (n, o) => Object.assign({ task_id: TID(n), reason: 'conflict', collides_with: null, paths: [], paths_total: 0 }, o);
const seen = (view, tasks, o) => asPlain(V.integrationModel(view, tasks, Object.assign({ now: CHECKED_AT + MIN }, o)));
const spoken = r => r.tasks.map(t => t.title).join('と') + ' ' + r.say.map(x => (typeof x === 'string' ? x : '「' + x.title + '」')).join('') + (r.paths.length ? ': ' + r.paths.join('、') + (r.more ? ' ほか' + r.more : '') : '');
const groupOf = (m, id) => m.groups.find(g => g.id === id) || null;

check('the accepted changes that go together are counted, named and dated, with the commands only as text', () => {
  const m = seen(integration([branch(1, 'fits_head'), branch(2, 'fits_head'), branch(3, 'in_head')], { taken: [1, 2] }), accepted(1, 2, 3));
  assert.deepEqual([m.mark, m.text, m.names.map(t => t.title), m.more, m.when, m.note, m.groups, m.foot], [['solid', 'green'], '承認した変更 2件は、ぶつからずに原本へまとめて入れられます。', ['作業1', '作業2'], 0, '21:49 に調べた結果', null, [], null]);
  assert.deepEqual([m.hand.commands, m.hand.verify, m.hand.tree, m.hand.names.map(t => t.id)], ['git one\ngit two', 'git check', TREE, [TID(1), TID(2)]]);
  assert.match(m.hand.next, /同じコミット.*独立.*統合検査.*稼働中のOSは変わりません/);
  assert.match(m.hand.text, /この画面は何も実行せず、pushもしません。入れたあとに動くかは調べていない/);
  const one = seen(integration([branch(1, 'fits_head')], { taken: [1] }), accepted(1));
  assert.equal(one.text, '承認した変更 1件は、ぶつからずに原本へ入れられます。');
  const many = [1, 2, 3, 4, 5];
  assert.deepEqual([many.length, 3, 2], (x => [x.hand.names.length, x.names.length, x.more])(seen(integration(many.map(n => branch(n, 'fits_head')), { taken: many }), accepted(...many))));
});

check('a change that does not fit names the files and the other Task by its title', () => {
  const view = integration([branch(1, 'fits_head'), branch(2, 'fits_head'), branch(3, 'conflicts_with_head', { paths: ['a', 'b', 'c', 'd'], paths_total: 57 }), branch(4, 'fits_head')],
    { taken: [1], left: [leftOut(2, { collides_with: { task_id: TID(1), target_ref: 'refs/heads/x' }, paths: ['src/a.rs'], paths_total: 1 }), leftOut(4, { paths: ['src/b.rs'], paths_total: 1 })] });
  const m = seen(view, accepted(1, 2, 3, 4)), apart = groupOf(m, 'apart');
  assert.deepEqual([m.mark, m.text], [['triangle', 'amber'], '承認した変更 4件のうち、1件は、ぶつからずに原本へ入れられます。']);
  assert.deepEqual([apart.count, apart.rows.map(spoken)], ['3件', ['作業2 「作業1」とぶつかります: src/a.rs', '作業3 いまの原本とぶつかります: a、b、c ほか54',
    '作業4 一緒に入れる変更のどれかとぶつかります。相手は調べきれていません: src/b.rs']]);
  assert.match(apart.notes.join(), /相手は1つだけ/);
  assert.deepEqual([m.groups.length, m.hand.names.length], [1, 1]);
  // Two Tasks with one title are told apart; one that is not listed is named by its ID.
  const twins = accepted(1, 2).map(t => Object.assign({}, t, { request: { intent: '直す', work: t.request.work } }));
  const same = seen(integration([branch(1, 'fits_head'), branch(2, 'fits_head')], { taken: [1], left: [leftOut(2, { collides_with: { task_id: TID(1) } })] }), twins);
  assert.deepEqual(groupOf(same, 'apart').rows.map(spoken), ['直す（…222222） 「直す（…111111）」とぶつかります']);
  assert.equal(spoken(groupOf(seen(integration([branch(3, 'conflicts_with_head')]), []), 'apart').rows[0]), '一覧にない作業（…333333） いまの原本とぶつかります');
});

check('what was not checked never reads as fitting, and no code of the answer is shown', () => {
  const reasons = ['record_invalid', 'commit_missing', 'no_common_history', 'not_reached', 'being_checked', 'git_unavailable', 'deadline_passed', 'server_stopping', 'output_limit', 'git_failed', 'head_unreadable', 'refs_unreadable', 'workspace_unavailable', 'something_new'];
  const quiet = m => { assert.ok(!/[a-z]+_[a-z]+/.test(JSON.stringify([m.text, m.note, m.when, m.foot, m.groups.map(g => [g.label, g.count, g.notes, g.rows.map(r => r.say)])])), JSON.stringify(m)); return m; };
  for (const reason of reasons) {
    const m = quiet(seen(integration([branch(1, 'fits_head'), branch(2, 'unchecked', { reason })], { taken: [1], view: { status: 'incomplete' } }), accepted(1, 2)));
    assert.deepEqual([m.mark, m.text, groupOf(m, 'unsure').rows.length], [['dotted', 'amber'], '承認した変更 2件のうち、1件は、ぶつからずに原本へ入れられます。調べ残しがあります。1分ほどあとに調べ直します。', 1], reason);
    // Nothing at all could be checked: one sentence, no count of what fits, no commands.
    const none = quiet(seen(integration([branch(1, 'unchecked', { reason }), branch(2, 'unchecked', { reason })], { together: null, view: { status: 'incomplete' } }), accepted(1, 2)));
    assert.match(none.text, /^承認した変更 2件が合うかは、まだ分かりません。.+1分ほどあとに調べ直します。$/, reason);
    assert.deepEqual([none.mark, none.names, none.when, none.groups, none.hand], [['dotted', 'amber'], [], null, [], null]);
  }
  const checking = quiet(seen(integration([branch(1, 'unchecked', { reason: 'being_checked' })], { together: null, view: { status: 'checking' } }), accepted(1)));
  assert.deepEqual([checking.mark, checking.text, checking.hand], [['dotted', 'amber'], '承認した変更 1件が合うかを、いま調べています。まだ分かりません。', null]);
  // One that fits HEAD but was not tried with the others, or that no list names, is not counted as going together.
  const partly = quiet(seen(integration([branch(1, 'fits_head'), branch(2, 'fits_head'), branch(3, 'fits_head'), branch(4, 'a_new_state')], { taken: [1], left: [leftOut(2, { reason: 'deadline_passed' })], view: { status: 'incomplete' } }), accepted(1, 2, 3, 4)));
  assert.match(partly.text, /4件のうち、1件は/);
  assert.deepEqual([groupOf(partly, 'apart'), groupOf(partly, 'unsure').count, groupOf(partly, 'unsure').rows.map(spoken)], [null, '3件', ['作業2 原本には入ります。ほかの変更と一緒に入るかは、まだ分かりません', '作業3 原本には入ります。ほかの変更と一緒に入るかは、まだ分かりません', '作業4 調べられませんでした']]);
  // A branch that went or moved is said to be so, and that it is not known to fit.
  const moved = quiet(seen(integration([branch(1, 'ref_missing'), branch(2, 'ref_moved')]), accepted(1, 2)));
  assert.deepEqual([moved.text, moved.hand, groupOf(moved, 'moved').rows.map(spoken)], ['承認した変更 2件のうち、ぶつからずに原本へ入れられると分かったものは、まだありません。', null, ['作業1 branchがなくなっています。合うかは分かりません', '作業2 branchの先が、承認した変更と違います。合うかは分かりません']]);
  // Those beyond the limit count as not known, in a finished check and in none.
  const cut = { accepted: { total: 41, shown: 1, not_shown: 40, not_shown_not_in_head: 9 }, unverifiable_records: 2 };
  const beyond = seen(integration([branch(1, 'fits_head')], { taken: [1], view: cut }), accepted(1));
  assert.deepEqual([beyond.mark, beyond.text, groupOf(beyond, 'unsure').count, groupOf(beyond, 'unsure').notes, beyond.foot], [['triangle', 'amber'], '承認した変更 10件のうち、1件は、ぶつからずに原本へ入れられます。', '9件', ['9件は、一度に調べる数を超えたため、調べていません。'], '読めない記録 2件は、ここに入れていません。']);
  assert.match(seen(integration([branch(1, 'unchecked', { reason: 'being_checked' })], { together: null, view: Object.assign({ status: 'checking' }, cut) }), accepted(1)).text, /41件/);
});

check('open Tasks that may write the same place are named, and nothing is shown when nothing waits', () => {
  const pairs = [{ tasks: [TID(5), TID(6)], places: ['docs/a', 'docs/b', 'docs/c', 'docs/d'], places_total: 25 }];
  const open = [scoped(5, ['docs']), scoped(6, ['docs'])];
  const m = seen(integration([branch(1, 'in_head')], { view: { overlaps: { open_tasks: 2, pairs, pairs_total: 81 } } }), accepted(1).concat(open)), g = groupOf(m, 'overlap');
  assert.deepEqual([m.text, m.names, m.hand, m.groups.length], [null, [], null, 1]);
  assert.deepEqual([g.count, g.rows.map(spoken), g.notes[1]], ['81組', ['作業5と作業6 どちらも変えられる場所: docs/a、docs/b、docs/c ほか22'], 'ほかに80組あります。']);
  assert.match(g.notes[0], /止めてはいません/);
  assert.equal(seen(integration([branch(1, 'in_head'), branch(2, 'in_head')]), accepted(1, 2)), null);
  assert.equal(seen(integration([]), []), null);
  assert.equal(seen(null, accepted(1)), null, 'no answer yet');
  assert.equal(seen(null, accepted(1), { renewing: true }).text, '承認した変更どうしが合うかを、いま調べています。', 'the first answer takes long');
  // A failed request says so, and an older answer stays with its time.
  assert.deepEqual([seen(null, accepted(1), { failed: true }).text, seen(null, accepted(1), { failed: true }).hand], ['承認した変更どうしが合うかを、読めませんでした。', null]);
  const old = integration([branch(1, 'fits_head')], { taken: [1] });
  assert.equal(seen(old, accepted(1), { failed: true }).note, '新しい答えを読めませんでした。下は 21:49 に調べた結果です。');
  assert.equal(seen(old, accepted(1), { renewing: true }).note, 'いまの状態で調べ直しています。下は 21:49 に調べた結果です。');
  assert.equal(seen(old, accepted(1), { now: CHECKED_AT + 864e5 }).when, '12月28日 21:49 に調べた結果');
});

check('a forecast describes this scope alone and never promotes a count to a verdict', () => {
  const ctx = offering(true), c = V.CANONICAL;
  const paths = ['src', 'src/a.rs'];
  assert.equal(V.forecastQuery(paths, c, true, ctx), null);
  ctx.capabilities.verification_preview = true;
  assert.deepEqual(asPlain(V.forecastQuery(paths, c, true, ctx)), ['src', 'src/a.rs']);
  assert.equal(V.forecastQuery(paths, c, false, ctx), null);
  assert.equal(V.forecastQuery(paths, V.CARGO, true, ctx), null);
  assert.equal(V.forecastQuery(['src', '/'], c, true, ctx), null);
  assert.equal(V.forecastQuery(['src', 'src/'], c, true, ctx), null);
  assert.equal(V.forecastQuery(['src', 'src'], c, true, ctx), null);
  assert.equal(V.forecastQuery(['../x'], c, true, ctx), null);
  const preview = { schema: 'kagiroi.task.verification_preview.v1', role: 'diagnostic_candidate',
    acceptance_eligible: false, release_proof: false, base: 'c'.repeat(40),
    files: 10, isolated_only: 4, outside: 3, manual: 1, unknown: 2, live: 2 };
  const seen = V.forecastView({ preview });
  assert.deepEqual(asPlain(seen.rows.map(r => r[1])), [4, 3, 1, 2]);
  assert.match(seen.note, /2件はOS.*まだ実行/);
  for (const bad of [{files: 9}, {live: 5}, {manual: -1}, {outside: '3'}, {acceptance_eligible: true}, {release_proof: true}, {base: 'x'}]) {
    assert.ok(V.forecastView({ preview: { ...preview, ...bad } }).message);
  }
  assert.match(V.forecastView({ reason: 'narrow_scope' }).message, /512/);
  assert.match(V.forecastView({ reason: 'no_tracked_match' }).message, /既存/);
  assert.match(V.forecastView({ reason: 'base_changed' }).message, /変わり/);
});

check('per-file forecasts match all the requested roots, counts, execution routes and live flags', () => {
  const gate = { id: 'cargo-test-123', package: 'lib', isolated: true };
  const a = { path: 'src/a.rs', route: 'isolated_only', live: false, reason: 'isolated', gates: [gate] };
  const b = { path: 'src/b.rs', route: 'outside', live: true, reason: 'os', gates: [gate] };
  const c = { path: 'scripts/f', route: 'manual', live: false, reason: 'scripts', gates: [gate, { ...gate, id: 'git', isolated: false, package: null }] };
  const d = { path: 'docs/a.md', route: 'unknown', reason: 'unplanned', live: false, gates: [] };
  const preview = { schema: 'kagiroi.task.verification_preview.v1', role: 'diagnostic_candidate',
    acceptance_eligible: false, release_proof: false, base: 'd'.repeat(40),
    files: 4, isolated_only: 1, outside: 1, manual: 1, unknown: 1, live: 1, items: [a,b,c,d] };
  const ask = (patch = {}, paths = ['src','scripts','docs','src/a.rs']) => V.forecastView({preview:{...preview, ...patch}}, paths);
  const view = ask();
  assert.equal(view.items.length, 4);
  assert.match(view.items[2].why, /scripts/);
  assert.equal(view.items[1].live, true);
  for (const items of [[], [a,a,c,d], [a,b,c], [a,b,c,null],
    [a,{...b,reason:'host'},c,d], [a,b,{...c,path:'scripts2/a'},d], [a,b,c,{...d,path:'docs/../f'}],
    [a,b,{...c,route:'outside'},d], [{...a,gates:[gate,gate]},b,c,d],
    [{...a,gates:[{...gate,isolated:false}]},b,c,d], [{...a,gates:[{...gate,package:'a b'}]},b,c,d]]) {
    assert.ok(ask({items}).message);
  }
  assert.ok(ask({live:0}).message);
  assert.ok(ask({}, ['src','scripts','docs','missing']).message);
});
check('only a visible, distinct subset round-tripping through the write scope can be copied into the draft', () => {
  const items = Array.from({length:33}, (_,n) => ({path:'src/'+n,selectable:true}));
  const choose = selected => V.forecastSubset(items, selected);
  const paths = items.map(i => i.path);
  assert.deepEqual(asPlain(choose(paths.slice(0,32).reverse())),paths.slice(0,32));
  for (const wanted of [[], paths, [paths[0],paths[0]], ['src'], ['another/name']]) assert.equal(choose(wanted), null);
  const odd = ['src/a,b','src/a ', 'src/file'];
  const preview = { schema:'kagiroi.task.verification_preview.v1', role:'diagnostic_candidate',
    acceptance_eligible:false, release_proof:false, base:'d'.repeat(40), files:3, isolated_only:0, outside:0,
    manual:0, unknown:3, live:0, items:odd.map(path => ({path,route:'unknown',reason:'unplanned',live:false,gates:[]})) };
  const seen = V.forecastView({preview}, ['src']).items;
  assert.deepEqual(asPlain(seen.map(r=>r.selectable)),[false,false,true]);
  assert.equal(V.forecastSubset(seen,odd),null);
  assert.deepEqual(asPlain(V.forecastSubset(seen,[odd[2]])),[odd[2]]);
});

check('a joint plan distinguishes a shared gate from one newly selected by a mixed edit', () => {
  const gate = { id: 'cargo-test-a', package: 'shared', isolated: true };
  const added = { id: 'docs-doc-lint', package: null, isolated: false };
  const items = ['src/a','src/b'].map(path => ({path, route:'isolated_only', live:false, reason:'isolated', gates:[gate]}));
  const preview = { schema:'kagiroi.task.verification_preview.v1', role:'diagnostic_candidate',
    acceptance_eligible:false, release_proof:false, base:'d'.repeat(40), files:2, isolated_only:2, outside:0,
    manual:0, unknown:0, live:0, items };
  const see = patch => V.forecastView({preview:{...preview,combined:patch}},['src/a','src/b']);
  const local = { route:'isolated_only', live:false, reason:'isolated', gates:[gate] };
  assert.equal(see(local).combined.individual,2);
  assert.equal(see(local).combined.gates.length,1);
  assert.equal(see(local).combined.added.length,0);
  const mixed = { route:'outside', live:false, reason:'host', gates:[gate,added] };
  assert.deepEqual(asPlain(see(mixed).combined.added),['docs-doc-lint']);
  assert.equal(see(mixed).combined.inside,1);
  assert.equal(see(null).combined,null);
  for (const bad of [{...local,live:true},{...local,gates:[gate,added]},{...mixed,gates:[gate]},
    {...mixed,gates:[gate,gate,added]},{...local,gates:[{...gate,package:'wrong'}]}]) assert.ok(see(bad).message);
});

check('the preview follows the server rules, selected profile and kind of Task, never an approval', () => {
  // host_api passes the exact projection. The standalone Node check uses
  // different paths to ensure the browser has no hard-coded project list.
  const r = process.argv[4] ? JSON.parse(process.argv[4]) : {
    planner_prefixes: ['plan/', 'lib/check/'], impact_manifest: 'rules/map.json', scripts_prefix: 'jobs/',
    cycle_script: 'jobs/go.py', manifests: ['Project.toml', 'Project.lock'], build_script: 'prepare.rs',
    cargo_config_dir: '.config', toolchain_prefix: 'toolchain',
    kernel_source: 'os/code', kernel_build: 'os/build.rs',
  };
  const ctx = offering(true);
  ctx.capabilities.verification_scope = r;
  const view = (paths, profile = V.CANONICAL, resident = true) => asPlain(V.scopePreview(paths, profile, resident, ctx));
  const blocked = (...args) => view(...args).warnings.flatMap(w => w.paths);
  assert.equal(view([]), null);
  assert.equal(view(['src'], 'unknown'), null);
  assert.match(view(['../x']).text, /相対パス/);
  assert.match(view(Array.from({ length: 33 }, (_, i) => 'f' + i)).text, /32件/);
  assert.match(V.scopePreview(['src'], V.CANONICAL, true, offering(true)).text, /取得できません/);
  assert.match(V.scopePreview(['src'], V.CANONICAL, true, offering(false)).text, /このサーバー/);
  assert.match(view(['src']).text, /差分.*隔離内.*所有者.*許可/);
  assert.match(view(['src'], V.CANONICAL, false).text, /止まります/);
  assert.match(view(['src'], V.CARGO).text, /cargo test.*起動は確認しません/);
  for (const prefix of r.planner_prefixes) {
    const file = prefix + 'lib.rs';
    assert.deepEqual(blocked([file, file]), [file]);
    assert.deepEqual(blocked([file], V.CANONICAL, false), [file]);
    assert.deepEqual(blocked([file], V.CARGO), []);
    assert.deepEqual(blocked([prefix.slice(0, -1) + 'ish/a.rs']), []);
    assert.deepEqual(blocked([prefix]), [prefix.slice(0, -1)]);
  }
  const module = r.kernel_source + '/core/thread.rs', root = r.kernel_source.split('/')[0];
  assert.deepEqual(blocked([module, module]), [module]);
  assert.equal(view([module]).text, '');
  assert.match(view([module]).warnings[0].text, /台帳.*所有者.*再検査/);
  assert.deepEqual(blocked([r.kernel_build]), [r.kernel_build]);
  assert.deepEqual(blocked([root]), [r.kernel_source, r.kernel_build]);
  assert.match(view([root]).text, /差分/);
  assert.deepEqual(blocked([root + '/tests/unit.rs', r.kernel_source + '_extra']), []);
  assert.deepEqual(blocked([module], V.CARGO), []);
  assert.deepEqual(blocked([module], V.CANONICAL, false), []);
  assert.match(view([module, 'src']).text, /変えない場合/);
  const broad = view([r.impact_manifest.split('/')[0]]);
  assert.ok(broad.warnings[0].paths.includes(r.impact_manifest));
  assert.match(broad.warnings[0].text, /手動/);
  assert.match(broad.text, /差分/);
  const script = r.scripts_prefix + 'other.py', mixed = view(['src', script, r.cycle_script]);
  assert.deepEqual(mixed.warnings.map(w => w.paths), [[r.cycle_script], [script]]);
  assert.match(mixed.text, /変えない場合/);
  assert.match(mixed.warnings[1].text, /起動検査を実行できません/);
  assert.equal(view([script]).text, '');
  assert.deepEqual(blocked([script], V.CANONICAL, false), []);
  assert.deepEqual(blocked([script], V.CARGO), []);
  assert.deepEqual(blocked([r.scripts_prefix.slice(0, -1) + '2/x.py']), []);
  for (const path of [...r.manifests, r.cargo_config_dir + '/config.toml', r.toolchain_prefix + '.toml']) {
    assert.deepEqual(blocked([path]), [path]);
    assert.deepEqual(blocked([path], V.CANONICAL, false), []);
    assert.deepEqual(blocked(['pkg/' + path]), []);
    assert.deepEqual(blocked(['pkg/' + path], V.CARGO), ['pkg/' + path]);
  }
  assert.deepEqual(blocked([r.build_script]), []);
  assert.deepEqual(blocked([r.build_script], V.CARGO), [r.build_script]);
  assert.deepEqual(blocked([r.build_script], V.CARGO, false), []);
  assert.deepEqual(blocked(['pkg/' + r.cargo_config_dir + '2/file'], V.CARGO), []);
});

check('the scope of a new Task is warned about by the server\'s own rule for open Tasks', () => {
  // The cases of integration_tests.rs: the same path or one inside the other,
  // at a '/', the inner one named, once.
  const scopes = { a: ['src', 'docs/guide.md'], b: ['src/lib.rs', 'src/net/tcp.rs', 'tests'], c: ['srclib', 'tests2', 'docs'], d: ['src/net', 'src/net/tcp.rs'], e: ['src'] };
  const met = { ab: ['src/lib.rs', 'src/net/tcp.rs'], ac: ['docs/guide.md'], ad: ['src/net', 'src/net/tcp.rs'], ae: ['src'], bc: null, bd: ['src/net/tcp.rs'], be: ['src/lib.rs', 'src/net/tcp.rs'], cd: null, ce: null, de: ['src/net', 'src/net/tcp.rs'] };
  for (const [pair, places] of Object.entries(met)) for (const [x, y] of [[pair[0], pair[1]], [pair[1], pair[0]]]) {
    const w = asPlain(V.scopeWarning(scopes[x], [scoped(1, scopes[y])]));
    assert.deepEqual(w && w.items[0].paths, places, x + y);
  }
  const warned = (task, paths) => V.scopeWarning(paths || ['src/a.py'], [task]) !== null;
  assert.ok(warned(scoped(1, ['src'])) && warned(scoped(1, ['src/a.py'], { state: 'awaiting_approval' })));
  assert.ok(warned(scoped(1, ['src']), ['src/a.py/ ']), 'a trailing slash as it is typed');
  for (const state of ['completed', 'cancelled', 'rolled_back', 'failed', 'quarantined']) assert.ok(!warned(scoped(1, ['src'], { state })), state);
  assert.ok(!warned(scoped(1, ['src'], { cancel_requested: true })) && !warned(scoped(1, ['src'], { record_integrity: { status: 'unverifiable' } })));
  const work = w => scoped(1, [], { request: { intent: 'x', work: w } });
  assert.ok(warned(work({ kind: 'explicit_patch', allowed_paths: ['src/a.py'] })) && warned(work({ kind: 'agent', path_scope: ['src'] })) && !warned(work({ kind: 'guest_build', path_scope: ['src'] })));
  assert.ok(!warned(scoped(1, ['src']), []) && !warned(scoped(1, ['src']), ['']) && V.scopeWarning(['src'], null) === null);
  const w = asPlain(V.scopeWarning(['src'], [1, 2, 3, 4, 5].map(n => scoped(n, ['src/a', 'src/b', 'src/c', 'src/d']))));
  assert.deepEqual([w.items.map(i => [i.id, i.title, i.paths, i.more])[0], w.items.length, w.more], [[TID(1), '作業1', ['src/a', 'src/b', 'src/c'], 1], 3, 2]);
  assert.match(w.text, /このまま頼むこともできます。$/);
});

check('the answer is asked for only on its page, for a changed list or an unfinished check', () => {
  const at = NOW, due = o => V.integrationDue(Object.assign({ visible: true, wanted: true, busy: false, generation: 'g1', now: at, last: { generation: 'g1', at: at - 3600000, status: 'checked' } }, o));
  assert.equal(due({ last: null }), true);
  assert.equal(due({}), false, 'an unchanged list with a finished answer is never asked about again');
  assert.equal(due({ generation: 'g2' }), true);
  const last = (status, ago) => ({ last: { generation: 'g1', at: at - ago, status } });
  assert.deepEqual([due(last('checking', 1000)), due(last('checking', 3000)), due(last('incomplete', 30000)), due(last('incomplete', 61000)), due(last('failed', 30000)), due(last('failed', 61000))], [false, true, false, true, false, true]);
  // A list that keeps changing is asked about once in a while, not at every change.
  assert.deepEqual([due(Object.assign({ generation: 'g2' }, last('checked', 1000))), due(Object.assign({ generation: 'g2' }, last('checked', 5000)))], [false, true]);
  for (const never of [{ visible: false }, { busy: true }, { wanted: false }]) assert.equal(due(Object.assign({ last: null }, never)), false);
  assert.deepEqual([null, [], [scoped(1, ['a'])], [scoped(1, ['a']), scoped(2, ['b'])], accepted(1), [scoped(1, ['a'], { state: 'failed' }), scoped(2, ['b'])]].map(V.integrationWanted), [false, false, false, true, true, false]);
});

Promise.all(pending).then(() => { console.log('task_view checks passed: ' + checks); }, error => { console.error(error); process.exit(1); });

// #445: web/task_api.js (given as the second module) runs the owner's passkey
// ceremonies with exactly the server's challenge and the approval's own
// values, and sends what the browser returned as base64url. A fake fetch and
// a fake navigator.credentials stand in for the server and the browser.
if (process.argv[3]) {
  let apiChecks = 0;
  const apiPending = [];
  const checkApi = (name, fn) => { apiPending.push(fn().then(() => { apiChecks++; }, error => { console.error('FAIL ' + name); throw error; })); };
  const nodeCrypto = require('node:crypto');
  function apiWorld(answers, browser) {
    const w = { calls: [], ceremonies: [] };
    const fakeFetch = async (path, opts = {}) => {
      w.calls.push({ path, method: opts.method || 'GET', body: opts.body ? JSON.parse(opts.body) : null });
      const next = answers.shift();
      if (!next) throw new Error('unexpected request ' + path);
      return { ok: next.status < 400, status: next.status, json: async () => next.body };
    };
    const navigator = { credentials: {
      get: async options => { w.ceremonies.push({ kind: 'get', options }); return browser.get(options); },
      create: async options => { w.ceremonies.push({ kind: 'create', options }); return browser.create(options); },
    } };
    const apiWindow = {};
    vm.runInNewContext(fs.readFileSync(process.argv[3], 'utf8'), {
      window: apiWindow, fetch: fakeFetch, navigator, AbortController, setTimeout, clearTimeout, btoa, atob,
      crypto: nodeCrypto.webcrypto, encodeURIComponent,
    }, { filename: 'task_api.js' });
    w.api = apiWindow.KagiroiTaskApi;
    return w;
  }
  const buf = bytes => Uint8Array.from(bytes).buffer;
  // Values made inside the module's context have its prototypes: compare them as JSON.
  const plain = value => JSON.parse(JSON.stringify(value));
  const bytesOf = view => Array.from(view);
  const assertion = { rawId: buf([4, 5, 6]), authenticatorAttachment: 'platform', response: {
    clientDataJSON: buf([123, 125]), authenticatorData: buf([9, 9]), signature: buf([48, 6]), userHandle: null } };
  const created = { rawId: buf([4, 5, 6]), authenticatorAttachment: 'platform', response: {
    clientDataJSON: buf([123, 125]), getAuthenticatorData: () => buf([1]), getPublicKey: () => buf([2]), getPublicKeyAlgorithm: () => -50 } };
  const challengeAnswer = { status: 200, body: { ok: true, challenge: 'AQID', rp_id: 'localhost', allow_credentials: [{ type: 'public-key', id: 'BAUG' }], timeout_ms: 120000, user_verification: 'required' } };
  const approval = { approved_sequence: 7, review_diff_sha256: 'd'.repeat(64), source_commit: 'c'.repeat(40), target_branch: 'kagiroi/x' };

  checkApi('a passkey runs only on the localhost page, which an IP-address page links to', async () => {
    const A = apiWorld([], {}).api;
    const ip = A.passkeyPage({ protocol: 'http:', hostname: '127.0.0.1', port: '12081', hash: '#/tasks/task-1' });
    assert.deepEqual(plain(ip), { ok: false, url: 'http://localhost:12081/#/tasks/task-1' });
    assert.equal(A.passkeyPage({ protocol: 'http:', hostname: 'localhost', port: '12081', hash: '' }).ok, true);
  });

  checkApi('an approval asks a challenge for its own values and sends the assertion beside them', async () => {
    const w = apiWorld([challengeAnswer, { status: 202, body: { ok: true, approval_accepted: true } }], { get: async () => assertion });
    const answer = await w.api.approveWithPresence('task-1', approval);
    assert.equal(answer.approval_accepted, true);
    assert.equal(w.calls.length, 2);
    assert.deepEqual(w.calls[0], { path: '/owner/presence/challenge', method: 'POST',
      body: { purpose: 'approve_reflection', binding: { task_id: 'task-1', ...approval } } });
    const publicKey = w.ceremonies[0].options.publicKey;
    assert.deepEqual(bytesOf(publicKey.challenge), [1, 2, 3]);
    assert.equal(publicKey.rpId, 'localhost');
    assert.equal(publicKey.userVerification, 'required');
    assert.deepEqual(plain(publicKey.allowCredentials.map(c => [c.type, bytesOf(c.id)])), [['public-key', [4, 5, 6]]]);
    assert.deepEqual(w.calls[1], { path: '/tasks/task-1/approve', method: 'POST', body: { ...approval, owner_presence: {
      challenge: 'AQID', credential_id: 'BAUG', client_data_json: 'e30', authenticator_data: 'CQk', signature: 'MAY',
      user_handle: null, authenticator_attachment: 'platform' } } });
  });

  checkApi('a cancelled ceremony sends no approval', async () => {
    const w = apiWorld([challengeAnswer], { get: async () => { const e = new Error('cancelled'); e.name = 'NotAllowedError'; throw e; } });
    await assert.rejects(w.api.approveWithPresence('task-1', approval), error => error.message === 'presence_cancelled' && error.kind === 'presence');
    assert.deepEqual(w.calls.map(c => c.path), ['/owner/presence/challenge']);
  });

  const options = (extra) => ({ status: 200, body: { ok: true, challenge: 'AQID', rp: { id: 'localhost', name: 'Kagiroi' },
    user: { id: 'BwgJ', name: 'kagiroi-owner', display_name: 'Kagiroi owner' }, timeout_ms: 120000, pub_key_cred_params: [{type: 'public-key', alg: -50}], exclude_credentials: [],
    requires_owner_presence: false, ...extra } });

  checkApi('the first passkey is created with user verification and sent with its SPKI key and the code', async () => {
    const w = apiWorld([options({}), { status: 200, body: { ok: true } }], { create: async () => created });
    // The code as the server printed it, typed with its separator and in lower case.
    await w.api.registerPresence('このMac', 'abcd-2345');
    const publicKey = w.ceremonies[0].options.publicKey;
    assert.equal(w.ceremonies[0].kind, 'create');
    assert.deepEqual(plain(publicKey.pubKeyCredParams), [{ type: 'public-key', alg: -50 }]);
    assert.deepEqual(plain(publicKey.authenticatorSelection), { userVerification: 'required', residentKey: 'preferred' });
    assert.equal(publicKey.attestation, 'none');
    assert.deepEqual(plain(publicKey.rp), { id: 'localhost', name: 'Kagiroi' });
    assert.deepEqual(bytesOf(publicKey.user.id), [7, 8, 9]);
    assert.deepEqual(w.calls.map(c => c.path), ['/owner/presence/register/options', '/owner/presence/register']);
    assert.deepEqual(w.calls[0].body, { bootstrap_code: 'ABCD2345' });
    assert.deepEqual(w.calls[1].body, { challenge: 'AQID', label: 'このMac', bootstrap_code: 'ABCD2345', credential: { id: 'BAUG', client_data_json: 'e30',
      authenticator_data: 'AQ', public_key_spki: 'Ag', public_key_algorithm: -50, authenticator_attachment: 'platform' } });
  });

  checkApi('an AKP credential without browser SPKI export is registered with RFC 9881 SPKI', async () => {
    const rawKey = new Uint8Array(2592).fill(37);
    const header = new Uint8Array(55);
    header[32] = 0x45;
    header[54] = 3;
    const data = Uint8Array.from([...header, 4, 5, 6, 0xa3, 1, 7, 3, 0x38, 49, 0x20, 0x59, 0x0a, 0x20, ...rawKey]);
    const w = apiWorld([options({ requires_owner_presence: false }), { status: 200, body: { ok: true } }], {
      create: async () => ({ rawId: Uint8Array.from([4, 5, 6]).buffer, response: {
        clientDataJSON: buf([123, 125]), getAuthenticatorData: () => data.buffer,
        getPublicKey: () => null, getPublicKeyAlgorithm: () => -50,
      } }),
    });
    await w.api.registerPresence('ML-DSA', 'abcd-2345');
    const der = Buffer.from(w.calls[1].body.credential.public_key_spki, 'base64url');
    assert.equal(der.subarray(0, 22).toString('hex'), '30820a32300b060960864801650304031303820a2100');
    assert.ok(der.subarray(22).equals(Buffer.from(rawKey)));
  });

  checkApi('a further passkey is added only with an assertion for its own ID and key', async () => {
    const w = apiWorld([options({ requires_owner_presence: true, exclude_credentials: [{ type: 'public-key', id: 'CgsM' }] }),
      challengeAnswer, { status: 200, body: { ok: true } }], { create: async () => created, get: async () => assertion });
    await w.api.registerPresence('iPhone');
    assert.deepEqual(plain(w.ceremonies[0].options.publicKey.excludeCredentials.map(c => bytesOf(c.id))), [[10, 11, 12]]);
    const sha = bytes => nodeCrypto.createHash('sha256').update(Buffer.from(bytes)).digest('hex');
    assert.deepEqual(w.calls[0].body, {});
    assert.deepEqual(w.calls[1].body, { purpose: 'register_presence_credential',
      binding: { credential_id_sha256: sha([4, 5, 6]), public_key_spki_sha256: sha([2]) } });
    assert.equal(w.calls[2].body.bootstrap_code, undefined);
    assert.equal(w.calls[2].body.owner_presence.challenge, 'AQID');
    assert.equal(w.calls[2].body.credential.id, 'BAUG');
  });

  checkApi('how the accepted changes fit is one read of its own route', async () => {
    const w = apiWorld([{ status: 200, body: { ok: true, integration: { status: 'checked' } } }], {});
    assert.equal((await w.api.integration()).integration.status, 'checked');
    assert.deepEqual(w.calls, [{ path: '/integration', method: 'GET', body: null }]);
  });

  checkApi('the entrance\'s owner calls go to their own routes, and admitting sends back the server\'s presence request as it came', async () => {
    const request = { purpose: 'admit_resident', binding: { task_id: 'task-1', grant_epoch: 2, admission_request_id: 'adm-1', subject_id: 'subj-' + '7'.repeat(32) } };
    const ok = body => ({ status: 200, body: Object.assign({ ok: true }, body) });
    const w = apiWorld([ok({ invitation_id: 'inv-1', code: 'ABCD2345' }), ok({ admissions: [] }), challengeAnswer, ok({ state: 'approved' }),
      ok({}), ok({ connections: [] }), ok({ tokens_revoked: true }), challengeAnswer, ok({ state: 'approved' }), ok({}), ok({}), ok({}), ok({})], { get: async () => assertion });
    const invited = await w.api.invite({ task_id: 'task-1', role: 'writer', operations: ['read'], expires_in_s: 300 });
    assert.equal(invited.code, 'ABCD2345');
    await w.api.admissions();
    await w.api.admitResident('adm-1', request, { display_name: 'アシスタント', provider: 'openai_dots' });
    await w.api.denyAdmission('adm-2');
    await w.api.roster();
    await w.api.revokeConnection('conn-' + '7'.repeat(32));
    const heard = [];
    await w.api.admitResident('adm-3', request, { display_name: 'アシスタント', provider: 'openai_dots', oauth_confirmation: 'K7M2QX' }, ms => heard.push([ms, w.ceremonies.length]));
    await w.api.cancelInvitation('inv-1');
    await w.api.attachConnection('conn-' + '7'.repeat(32), { task_id: 'task-2', role: 'reader', operations: ['read'] });
    await w.api.closeEntrance();
    await w.api.revokeAll();
    assert.deepEqual(w.calls[0], { path: '/owner/invitations', method: 'POST', body: { task_id: 'task-1', role: 'writer', operations: ['read'], expires_in_s: 300 } });
    assert.deepEqual(w.calls[1], { path: '/owner/admissions', method: 'GET', body: null });
    assert.deepEqual(w.calls[2], { path: '/owner/presence/challenge', method: 'POST', body: request });
    assert.equal(w.calls[3].path, '/owner/admissions/adm-1/approve');
    assert.deepEqual([w.calls[3].body.display_name, w.calls[3].body.provider, w.calls[3].body.owner_presence.challenge], ['アシスタント', 'openai_dots', 'AQID']);
    assert.ok(!('oauth_confirmation' in w.calls[3].body), 'only the authorization page has six characters');
    assert.deepEqual(w.calls.slice(4, 7).map(c => [c.method, c.path, c.body]), [
      ['POST', '/owner/admissions/adm-2/deny', {}], ['GET', '/owner/roster', null],
      ['POST', '/owner/connections/conn-' + '7'.repeat(32) + '/revoke', {}]]);
    // The six characters go along with the assertion; the sheet hears of the challenge before the ceremony.
    assert.equal(w.calls[8].body.oauth_confirmation, 'K7M2QX');
    assert.deepEqual(heard, [[120000, 1]]);
    assert.deepEqual(w.calls.slice(9).map(c => [c.method, c.path, c.body]), [
      ['POST', '/owner/invitations/inv-1/cancel', {}], ['POST', '/owner/connections/conn-' + '7'.repeat(32) + '/attach', { task_id: 'task-2', role: 'reader', operations: ['read'] }],
      ['POST', '/owner/entrance/close', {}], ['POST', '/owner/entrance/revoke-all', {}]]);
    // A request for another purpose is never answered with a passkey.
    const other = apiWorld([], { get: async () => assertion });
    await assert.rejects(other.api.admitResident('adm-1', { purpose: 'assign_writer', binding: {} }, { display_name: 'x', provider: 'other' }), /presence_request_missing/);
    await assert.rejects(other.api.admitResident('adm-1', null, { display_name: 'x', provider: 'other' }), /presence_request_missing/);
    assert.equal(other.calls.length, 0);
  });

  checkApi('a run outside the isolation is asked for with a passkey for its own values, and stopped without one', async () => {
    const w = apiWorld([challengeAnswer, { status: 202, body: { ok: true, boot_check: { run: 2, stage: 'granted' } } }, { status: 200, body: { ok: true } }], { get: async () => assertion });
    const binding = { task_id: 'task-1', fix_id: 'fix-1', verification_id: 'ver-1', diff_sha256: 'd'.repeat(64), source_commit: 'c'.repeat(40), run: 2 };
    assert.equal((await w.api.runBootCheck('task-1', binding)).boot_check.run, 2);
    await w.api.stopBootCheck('task-1', 'fix-1');
    assert.deepEqual(w.calls[0], { path: '/owner/presence/challenge', method: 'POST', body: { purpose: 'run_boot_check', binding } });
    assert.equal(w.calls[1].path, '/owner/tasks/task-1/boot-check');
    assert.deepEqual([Object.keys(w.calls[1].body).sort(), w.calls[1].body.fix_id, w.calls[1].body.owner_presence.challenge], [['fix_id', 'owner_presence'], 'fix-1', 'AQID']);
    assert.deepEqual(w.calls[2], { path: '/owner/tasks/task-1/boot-check/stop', method: 'POST', body: { fix_id: 'fix-1' } });
  });

  Promise.all(apiPending).then(() => { console.log('task_api presence checks passed: ' + apiChecks); }, error => { console.error(error); process.exit(1); });
}
