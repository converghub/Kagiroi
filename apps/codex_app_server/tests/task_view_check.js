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

check('making a writer is bound to the recorded operations at the writer epoch now', () => {
  const task = residentTask();
  assert.deepEqual(asPlain(V.writerBinding(task, SUBJ(2))), { task_id: task.task_id, subject_id: SUBJ(2), writer_epoch: 1,
    before: { role: 'reader', operations: ['describe', 'read', 'write'] }, after: { role: 'writer', operations: ['describe', 'read', 'write'] } });
  assert.equal(V.writerBinding(task, SUBJ(9)), null);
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
  assert.match(V.hiddenWarning(2), /見えない文字・表示の向きを変える文字が 2 個/);
  assert.equal(V.hiddenWarning(0), null);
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
    { fix_id: 'fix-d', workspace_revision: 2, verification: { passed: false, outcome: 'evaluator_changed' } });
  const c = V.candidateOf(task);
  assert.deepEqual(asPlain(c.fixed.map(f => [f.fix_id, f.verification, f.tone, f.current, f.canReview])), [
    ['fix-a', '合格', 'green', true, true],
    ['fix-b', '合格', 'green', false, false],
    ['fix-c', '未完了（起動の終わりで止まりました。次の起動で同じ検証をやり直します）', 'amber', true, false],
    ['fix-d', '不合格（検証の材料そのものが変わっています）', 'red', true, false]]);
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
});

check('a review shows its fix and the diff the approval names, as the server reads them', () => {
  const review = { work_kind: 'external_resident', fix_id: 'fix-a', workspace_revision: 2, verification_id: 'ver-a',
    changed_paths: ['src/lib.rs'], review_diff: { name: 'ver-a-review.diff', sha256: 'd'.repeat(64) }, verified_git_tree: 't'.repeat(40), evaluator_inputs_touched: false };
  const task = reviewedTask({ state: 'awaiting_approval', events: [{ sequence: 9, payload: { type: 'approval_requested', review } }] });
  assert.deepEqual(asPlain(V.reviewOf(task)), { fixId: 'fix-a', revision: 2, verificationId: 'ver-a', changedPaths: ['src/lib.rs'],
    reviewDiff: review.review_diff, verifiedTree: 't'.repeat(40), evaluatorTouched: false, canWithdraw: true, canApprove: true });
  assert.equal(V.reviewDiffName(task), 'ver-a-review.diff');
  assert.equal(V.reviewDiffName({ events: [] }), 'review.diff');
  assert.equal(V.reviewOf(reviewedTask()), null);
  assert.equal(V.reviewOf({ ...task, external: null }), null);
  const line = V.residentTimeline(Object.assign(task, { events: task.events.concat(
    { sequence: 10, payload: { type: 'resident_review_withdrawn' } },
    { sequence: 11, payload: { type: 'approval_granted', approval: { owner_presence: { kind: 'webauthn' } } } }) }));
  assert.deepEqual(asPlain(line.map(e => e.label)), ['レビューに出した: 版2', 'レビューを取り下げた', 'あなたが承認した（パスキー）']);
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
  assert.equal(V.admissionUnchanged(rowOf(listed), shown), true);
  const withBinding = extra => ({ ...listed, owner_presence_request: { purpose: 'admit_resident', binding: { ...binding, ...extra } } });
  // The binding the server signs must name the client, the code target and this application.
  for (const [what, changed] of [
    ['binding client', withBinding({ oauth_client_id: 'kcl-2' })], ['binding code target', withBinding({ oauth_redirect_host: 'evil.example' })],
    ['binding application', withBinding({ admission_request_id: 'adm-x' })], ['binding role', withBinding({ role: 'reader' })],
    ['binding operations', withBinding({ operations: ['read', 'write', 'execute'] })],
    ['listed client', { ...listed, oauth_client_id: 'kcl-2' }], ['listed code target', { ...listed, redirect_host: 'evil.example' }],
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

check('a destination is compared only where there is something to compare with, and a loopback one can only be a test client or その他', () => {
  const row = (host, via) => ({ via: via || 'oauth', redirectHost: host });
  assert.deepEqual(asPlain([V.targetOf(row('chatgpt.com'), 'openai_dots').id, V.targetOf(row('chat-gpt.example'), 'openai_dots').id, V.targetOf(row('connect.example'), 'meta_muse').id, V.targetOf(row('127.0.0.1'), 'local_test').id, V.targetOf(row(null, 'invitation'), 'other').id]),
    ['same', 'different', 'incomparable', 'mac', 'none']);
  for (const host of ['127.0.0.1', '127.0.0.1:53211', 'localhost', 'app.localhost', '[::1]:80']) assert.deepEqual(asPlain(V.providersFor(row(host)).map(p => p.id)), ['local_test', 'other'], host);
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

  Promise.all(apiPending).then(() => { console.log('task_api presence checks passed: ' + apiChecks); }, error => { console.error(error); process.exit(1); });
}
