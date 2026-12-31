// Kagiroi Task view model: the fixed steps of a Task, how each recorded step
// is judged, and which verification profile a request carries. It has no DOM
// access and talks to no server; workbench.js renders what it returns, and
// tests/host_api.rs runs it on its own under Node.
(function () {
  'use strict';
  const TERMINAL = new Set(['completed', 'cancelled', 'rolled_back', 'failed', 'quarantined']);
  const stopPending = t => !!t.cancel_requested && !TERMINAL.has(t.state);
  const isCanonical = t => !!(t && t.request && t.request.agent && t.request.agent.profile === 'kagiroi_development_cycle');
  const STEPS = [
    { id: 'source-root', label: '原本repositoryを確認', kind: 'git' },
    { id: 'source-head', label: '対象commitを確認', kind: 'git' },
    { id: 'source-status', label: '原本の変更状態を記録', kind: 'git' },
    { id: 'source-format', label: 'object形式を確認', kind: 'git' },
    { id: 'archive-init', label: 'tree取出し用の私有repositoryを作成', kind: 'git' },
    { id: 'source-list', label: 'commitのtreeを一覧して確認', kind: 'git' },
    { id: 'materialize', label: '隔離コピーを作成', kind: 'git' },
    { id: 'workspace-init', label: '作業領域を初期化', kind: 'git' },
    { id: 'workspace-stage', label: '変更前の状態を記録', kind: 'git' },
    { id: 'reproduce', label: '修正前の失敗を再現', kind: 'verifier' },
    { id: 'source-recheck', label: '原本を再確認', kind: 'git' },
    { id: 'patch-check', label: 'patchの適用可否を確認', kind: 'git' },
    { id: 'patch-apply', label: 'patchを適用', kind: 'git' },
    { id: 'verify', label: '修正後に検証', kind: 'verifier' },
    { id: 'review-diff', label: '検証後の差分を作成', kind: 'git' },
    { id: 'workspace-final-stage', label: '検証した内容を記録', kind: 'git' },
    { id: 'workspace-tree', label: '検証したtreeを記録', kind: 'git' },
    { id: 'source-final', label: '原本commitを最終確認', kind: 'git' },
    { id: 'source-final-status', label: '原本の保全を確認', kind: 'git' },
  ];
  // The fixed profile of an agent Task: the agent changes one copy, the diff
  // is re-applied to a second copy whose tree must match, then cargo verifies.
  const AGENT_STEPS = [
    { id: 'source-root', label: '原本repositoryを確認', kind: 'git' },
    { id: 'source-head', label: '対象commitを確認', kind: 'git' },
    { id: 'source-status', label: '原本の変更状態を記録', kind: 'git' },
    { id: 'source-format', label: 'object形式を確認', kind: 'git' },
    { id: 'source-tree', label: '対象treeを記録', kind: 'git' },
    { id: 'archive-init', label: 'tree取出し用の私有repositoryを作成', kind: 'git' },
    { id: 'source-list', label: 'commitのtreeを一覧して確認', kind: 'git' },
    { id: 'materialize', label: 'agent用の隔離コピーを作成', kind: 'git' },
    { id: 'workspace-init', label: '作業領域を初期化', kind: 'git' },
    { id: 'workspace-stage', label: '変更前の状態を記録', kind: 'git' },
    { id: 'workspace-tree', label: '変更前のtreeを照合', kind: 'git' },
    { id: 'toolchain', label: '固定されたtoolchainを確認', kind: 'snapshot' },
    { id: 'dependencies', label: 'Cargo.lockの依存をキャッシュから準備', kind: 'snapshot' },
    { id: 'dependencies-check', label: '依存の解決を事前確認', kind: 'verifier' },
    { id: 'agent', label: 'Codexが隔離コピーを変更', kind: 'agent' },
    { id: 'agent-dependencies', label: 'agent用の依存領域を照合', kind: 'snapshot' },
    { id: 'change-stage', label: '変更を記録', kind: 'git' },
    { id: 'change-tree', label: '変更後のtreeを作成', kind: 'git' },
    { id: 'change-raw', label: '変更範囲と種別を確認', kind: 'git' },
    { id: 'change-diff', label: '差分を作成', kind: 'git' },
    { id: 'materialize-verify', label: '検証用の隔離コピーを作成', kind: 'git' },
    { id: 'verify-init', label: '検証用の作業領域を初期化', kind: 'git' },
    { id: 'verify-stage', label: '検証前の状態を記録', kind: 'git' },
    { id: 'verify-base', label: '検証用コピーのtreeを照合', kind: 'git' },
    { id: 'verify-apply', label: '差分を適用', kind: 'git' },
    { id: 'verify-tree', label: '適用後のtreeを照合', kind: 'git' },
    { id: 'verify-dependencies', label: '検証用の依存領域を照合', kind: 'snapshot' },
    { id: 'verify', label: 'cargo testで検証', kind: 'verifier' },
    { id: 'review-diff', label: '検証後の差分を照合', kind: 'git' },
    { id: 'source-final', label: '原本commitを最終確認', kind: 'git' },
    { id: 'source-final-status', label: '原本の保全を確認', kind: 'git' },
  ];
  // The development-cycle profile replaces the one verification step: a
  // Task-owned lane builds and seals the base commit's xtask, the recorded
  // diff is applied there as data, and that xtask runs the canonical
  // DevelopmentCycleV1, whose candidate-executing gates run in its isolated
  // Seatbelt lane.
  const CANONICAL_LANE_STEPS = [
    { id: 'lane-create', label: 'Task専用laneを基点commitで作成', kind: 'git' },
    { id: 'lane-broker', label: 'laneのbrokerを準備', kind: 'verifier' },
    { id: 'xtask-build', label: '基点のxtaskをビルドして封印', kind: 'verifier' },
    { id: 'lane-apply', label: '記録した差分をlaneに適用', kind: 'git' },
    { id: 'lane-tree', label: 'laneのtreeを検証済みtreeと照合', kind: 'git' },
    { id: 'lane-status', label: 'laneの作業ツリーを確認', kind: 'git' },
    { id: 'lane-generation', label: 'source generationを記録', kind: 'verifier' },
    { id: 'cycle', label: '正規DevelopmentCycleV1を実行', kind: 'verifier' },
    { id: 'cycle-record', label: 'cycleの記録とgateの判定を照合', kind: 'snapshot' },
    { id: 'lane-after-tree', label: 'cycle後のtreeを照合', kind: 'git' },
    { id: 'lane-after-status', label: 'cycle後の作業ツリーを確認', kind: 'git' },
  ];
  // Once its lease is released the lane is retired by the source's storage
  // lifecycle (#148): a plan for this lane alone, applied by its digest.
  const CANONICAL_TAIL = [
    { id: 'lane-release', label: 'laneのleaseを解放', kind: 'git' },
    { id: 'lane-retire-plan', label: 'laneの引退を計画（証跡の参照をdigestで記録）', kind: 'snapshot' },
    { id: 'lane-retire', label: '計画のdigestでlaneを引退', kind: 'git' },
    { id: 'lane-retire-record', label: '引退の計画と結果を保存', kind: 'snapshot' },
    { id: 'verify-status', label: '検証用コピーのtreeを確認', kind: 'git' },
  ];
  // Since #148 W2a a development cycle has no Task-side verify Cargo area: its
  // `verify-dependencies` binds the dependency area the gate lane used to the
  // verified tree, right after the cycle's record. The same step ID checked
  // the Task's own verify area, before the lane, in Tasks recorded earlier, so
  // only a Task whose record says so is listed the new way (`gateLane`, from
  // `gateLaneBound`); any other keeps what it ran then.
  const GATE_LANE_DEPENDENCIES = { id: 'verify-dependencies', label: 'gate laneが使った依存領域を照合', kind: 'snapshot' };
  // Since #239 P3 a development cycle applies the recorded diff to a
  // Task-private index (the candidate snapshot), never to a second copy, and
  // checks that index again once the lane is retired. Only a record that ran
  // the second copy (`materialize-verify`) is listed with its steps
  // (`candidateSnapshot`); every such record is also a gate-lane one or older.
  const CANDIDATE_STEPS = [
    { id: 'candidate-init', label: '候補snapshot用の私有repositoryを作成', kind: 'git' },
    { id: 'candidate-snapshot', label: '差分を私有indexに適用しtreeを照合', kind: 'git' },
  ];
  const CANDIDATE_STATUS = { id: 'candidate-status', label: '候補snapshotのtreeを再照合', kind: 'git' };
  const VERIFY_COPY = new Set(['materialize-verify', 'verify-init', 'verify-stage', 'verify-base', 'verify-apply', 'verify-tree']);
  function canonicalSteps(gateLane, snapshot) {
    if (!gateLane) return AGENT_STEPS.flatMap(s => (s.id === 'verify' ? [...CANONICAL_LANE_STEPS, ...CANONICAL_TAIL] : [s]));
    const lane = CANONICAL_LANE_STEPS.flatMap(s => (s.id === 'cycle-record' ? [s, GATE_LANE_DEPENDENCIES] : [s]));
    const tail = snapshot ? CANONICAL_TAIL.map(s => (s.id === 'verify-status' ? CANDIDATE_STATUS : s)) : CANONICAL_TAIL;
    return AGENT_STEPS.flatMap(s => (s.id === 'verify' ? [...lane, ...tail]
      : s.id === 'verify-dependencies' ? []
      : snapshot && s.id === 'materialize-verify' ? CANDIDATE_STEPS
      : snapshot && VERIFY_COPY.has(s.id) ? [] : [s]));
  }
  const candidateSnapshot = by => !by.has('materialize-verify');
  // The record's own evidence of the gate-lane binding: the binding's receipt
  // names its consumer, and before it runs the `dependencies` receipt carries
  // the area plan naming the verification consumer.
  function gateLaneBound(by) {
    const last = id => { const r = by.get(id); return r && r.receipts.length ? r.receipts[r.receipts.length - 1] : null; };
    const bound = last('verify-dependencies'), prepared = last('dependencies');
    return !!((bound && bound.consumer === 'canonical_gate_lane')
      || (prepared && prepared.areas && prepared.areas.verification_consumer === 'canonical_gate_lane'));
  }
  const isAgentTask = t => !!(t && t.request && t.request.viewOf === 'agent');
  const OUTCOMES = {
    exited: '終了', applied: '適用', stopped: '停止', cancelled: '取消で停止', timed_out: '時間上限で停止',
    prepared: '準備', matched: '一致', resolved: '解決', selected: '選定', blocked: '停止（理由を記録）', output_budget_exceeded: '出力上限で停止', memory_budget_exceeded: 'メモリ上限で停止',
    kept: 'laneを保持（理由を記録）', cleanup_pending: 'laneの回収は保守passで継続中', unconfirmed: 'laneの引退を確定できていません（理由を記録）', parent_disconnected: '接続終了で停止', outcome_unknown: '結果不明', output_read_failed: '出力の読取りに失敗',
  };
  const REFLECT_LABELS = { 'reflect-read-tree': '基点commitのtreeを読む', 'reflect-apply': '承認された差分を適用', 'reflect-write-tree': 'treeを作り検証済みtreeと照合', 'reflect-commit-tree': 'commitを作成', 'reflect-update-ref': '指定branchを新規作成', 'reflect-verify': '作成したbranchを確認' };
  const expectedExit = (step, task) => (step.id === 'reproduce' ? task.request.expected_failure_exit : 0);
  // Steps that are not commands record the outcome they must reach. Records
  // written before the isolated copy was a git command (4f177de) record
  // `materialize` / `materialize-verify` as applied; current records judge
  // them as commands. A recorded step that matches passes; one that is not a
  // command (no exit code) and does not match fails.
  const RECORDED_OUTCOME = { materialize: 'applied', 'materialize-verify': 'applied', toolchain: 'resolved', dependencies: 'prepared', 'agent-dependencies': 'matched', 'verify-dependencies': 'matched', 'cycle-record': 'passed', 'lane-retire-record': 'retired' };
  // #160 E11a: a lane retirement left pending (a lane larger than one plan,
  // a stop at a bound) goes on in maintenance passes. Its record step is
  // complete and reads as cleanup in progress, not as a failure.
  const IN_PROGRESS_OUTCOME = { 'lane-retire-record': 'pending' };
  function judge(step, receipt, task) {
    if (!receipt) return false;
    const recorded = RECORDED_OUTCOME[step.id];
    if (recorded && receipt.outcome === recorded) return true;
    if (IN_PROGRESS_OUTCOME[step.id] && receipt.outcome === IN_PROGRESS_OUTCOME[step.id]) return true;
    if (recorded && receipt.exit_code === undefined) return false;
    if (receipt.outcome !== 'exited' || receipt.child_reaped === false) return false;
    return receipt.exit_code === expectedExit(step, task);
  }
  // Records keep the step names they were written with: a renamed step is
  // shown under its recorded name, and a step added later is left out of a
  // record that went past it without it (it was never part of that run).
  const LEGACY_STEPS = { 'source-list': { id: 'source-archive', label: 'sourceを取得', kind: 'git' } };
  // The lane retirement (#148) came later; its apply step is also left out
  // when the plan kept the lane.
  const ADDED_LATER = new Set(['toolchain', 'lane-retire-plan', 'lane-retire', 'lane-retire-record']);
  function recordedSteps(base, by) {
    const legacy = base.map(s => {
      const old = LEGACY_STEPS[s.id];
      return old && !by.has(s.id) && by.has(old.id) ? old : s;
    });
    return legacy.filter((s, i) => !(ADDED_LATER.has(s.id) && !by.has(s.id) && legacy.slice(i + 1).some(x => by.has(x.id))));
  }
  function analyze(task) {
    const by = new Map();
    const get = s => { if (!by.has(s)) by.set(s, { started: 0, receipts: [] }); return by.get(s); };
    if (Array.isArray(task.events)) {
      for (const e of task.events) {
        const p = e.payload || {};
        if (p.type === 'step_started') get(p.step).started = e.sequence;
        else if (p.type === 'tool_completed') get(p.step).receipts.push(p.receipt || {});
      }
    } else {
      // A list summary (kagiroi.task.summary.v1) carries the same steps.
      for (const st of task.step_log || []) { const r = get(st.step); r.started = st.started_sequence || 0; r.receipts.push(...(st.receipts || [])); }
    }
    // The agent step is named after the adapter the request names. An adapter
    // this build does not have is shown as that, never as one it has: the
    // record is kept and the Task is not run.
    const named = list => list.map(x => (x.id !== 'agent' ? x : Object.assign({}, x, {
      label: ADAPTERS[adapterOfTask(task)] ? adapterName(adapterOfTask(task)) + 'が隔離コピーを変更' : 'このbuildにないagent（' + adapterOfTask(task) + '）が隔離コピーを変更' })));
    const base = recordedSteps(isCanonical(task) ? named(canonicalSteps(gateLaneBound(by), candidateSnapshot(by))) : isAgentTask(task) ? named(AGENT_STEPS) : STEPS, by);
    const known = new Set(base.map(s => s.id));
    const list = base.concat([...by.keys()].filter(k => !known.has(k)).map(id => ({ id, label: REFLECT_LABELS[id] || id, kind: id.startsWith('reflect-') ? 'git' : 'unknown' })));
    const terminal = TERMINAL.has(task.state);
    return list.map((s, i) => {
      const r = by.get(s.id);
      let status = 'pending', receipt = null, note = '';
      if (r && r.receipts.length > 1) { status = 'warn'; receipt = r.receipts[r.receipts.length - 1]; note = '複数の記録・要確認'; }
      else if (r && r.receipts.length === 1) {
        receipt = r.receipts[0];
        status = judge(s, receipt, task) ? 'done' : 'fail';
        if (status === 'fail') note = receipt.outcome && receipt.outcome !== 'exited' ? (OUTCOMES[receipt.outcome] || receipt.outcome) : receipt.child_reaped === false ? '回収未確認' : `exit ${receipt.exit_code ?? '—'}（期待 ${expectedExit(s, task)}）`;
        else if (s.id === 'reproduce') note = `期待どおり exit ${receipt.exit_code}`;
        else if (IN_PROGRESS_OUTCOME[s.id] === receipt.outcome) note = OUTCOMES.cleanup_pending;
      } else if (r && r.started) {
        status = terminal ? (task.state === 'quarantined' ? 'warn' : 'stopped') : 'running';
        note = terminal ? (task.state === 'quarantined' ? '結果不明' : '結果未記録で停止') : stopPending(task) ? '停止要求中' : '実行中';
      }
      return { ...s, index: i + 1, status, receipt, note };
    });
  }

  // The verification of a Task as one outcome, whatever its profile, so the
  // step list, the summaries, the evaluation list and the approval card read
  // the same thing. The default profiles verify with one `verify` command.
  // The development-cycle profile replaces it: the cycle's flight (its broker
  // exits 0) and its checked record (`cycle-record` passed) verify the change
  // only together, and a blocked record carries the reason.
  const STEP_RESULT = { done: '成立', fail: '不成立', warn: '要確認', running: '実行中', stopped: '停止', pending: '未実行' };
  function verificationOf(task, steps) {
    const by = new Map(steps.map(s => [s.id, s]));
    if (isCanonical(task)) {
      const cycle = by.get('cycle'), record = by.get('cycle-record');
      const parts = [cycle, record].filter(Boolean);
      const status = cycle && record && cycle.status === 'done' && record.status === 'done' ? 'done'
        : ['fail', 'warn', 'running', 'stopped'].find(st => parts.some(x => x.status === st)) || 'pending';
      const receipt = record && record.receipt ? record.receipt : null;
      const reason = receipt && typeof receipt.reason === 'string' ? receipt.reason
        : cycle && cycle.status === 'fail' && cycle.receipt && Number.isInteger(cycle.receipt.exit_code) ? 'cycle exit ' + cycle.receipt.exit_code : null;
      return {
        id: 'cycle-record', status, receipt: receipt || (cycle && cycle.receipt) || null, reason,
        label: '正規cycleで検証', detail: '正規DevelopmentCycleV1 · 候補を実行するgateは隔離lane',
        result: '正規cycle ' + STEP_RESULT[status] + (status !== 'done' && reason ? '（' + reason + '）' : ''),
      };
    }
    const vf = by.get('verify');
    const status = vf ? vf.status : 'pending';
    const exit = vf && vf.receipt && Number.isInteger(vf.receipt.exit_code) ? 'exit ' + vf.receipt.exit_code : '—';
    return {
      id: 'verify', status, receipt: vf ? vf.receipt : null, reason: null,
      label: isAgentTask(task) ? 'cargo testで検証' : '修正後の検証',
      detail: isAgentTask(task) ? '隔離環境・ネットワークなし · 期待 exit 0' : 'ホスト診断 · 期待 exit 0',
      result: exit,
    };
  }
  // The evaluation list's verdict: an explicit patch counts the reproduced
  // failure and the verification; an agent Task (either profile) only its
  // verification.
  function evaluationOf(task, steps) {
    const rp = isAgentTask(task) ? null : steps.find(x => x.id === 'reproduce') || { id: 'reproduce', status: 'pending', receipt: null };
    const v = verificationOf(task, steps);
    const parts = rp ? [rp, v] : [v];
    const ok = parts.filter(x => x.status === 'done').length;
    const bad = parts.some(x => x.status === 'fail' || x.status === 'warn');
    const verdict = ok === parts.length ? 'pass' : bad ? (ok ? 'partial' : 'fail') : ok ? 'partial' : 'none';
    return { rp, v, ok, of: parts.length, verdict };
  }
  // The record summary's sentence on a development cycle: passed; not yet
  // checked (the cycle exited 0 and the check recorded nothing): still being
  // checked while the Task runs, ended unchecked once the Task ended
  // (cancelled, quarantined or failed, before or during the check); or not
  // passed with its reason. Whether the check recorded anything is read from
  // its receipt, not from the step's status: a quarantined Task marks a
  // started step `warn`, which also marks a step with more than one receipt.
  // Null before the cycle has run.
  function cycleSentence(task, steps) {
    if (!isCanonical(task)) return null;
    const v = verificationOf(task, steps);
    if (!v.receipt) return null;
    const head = 'Task専用laneで正規DevelopmentCycleV1を実行し、';
    if (v.status === 'done') return head + '記録とgateの判定の照合が成立しました。';
    const cycle = steps.find(s => s.id === 'cycle'), record = steps.find(s => s.id === 'cycle-record');
    if (cycle && cycle.status === 'done' && !(record && record.receipt)) {
      return head + (TERMINAL.has(task.state) ? '記録とgateの判定の照合が未完了のまま終了しました。' : '記録とgateの判定を照合中です。');
    }
    return head + '記録とgateの判定の照合が成立しませんでした' + (v.reason ? '（' + v.reason + '）' : '') + '。';
  }
  // What the approval card says about verification.
  function approvalVerificationText(task, steps) {
    const v = verificationOf(task, steps);
    if (isAgentTask(task)) return v.label + ' · ' + (isCanonical(task) ? v.result : v.result + '（' + STEP_RESULT[v.status] + '）');
    const rp = steps.find(x => x.id === 'reproduce');
    const exit = x => (x && x.receipt && Number.isInteger(x.receipt.exit_code) ? 'exit ' + x.receipt.exit_code : '—');
    return '修正前 ' + exit(rp) + ' → 修正後 ' + v.result;
  }

  // The verification profile a request carries is the one the composer
  // showed: pinned when first shown and never switched by a later /context
  // answer. A pinned profile the server no longer offers refuses the request
  // with its reason instead of falling back to another profile.
  const CANONICAL = 'kagiroi_development_cycle';
  const CARGO = 'rust_cargo_test';
  function offered(ctx, profile) {
    const ps = ctx && ctx.capabilities && ctx.capabilities.verification_profiles;
    return Array.isArray(ps) ? ps.find(p => p && p.profile === profile) || null : null;
  }
  const canonicalAvailable = ctx => { const p = offered(ctx, CANONICAL); return !!(p && p.available === true); };
  const shownProfile = (ctx, pinned) => (pinned === CANONICAL || pinned === CARGO ? pinned : canonicalAvailable(ctx) ? CANONICAL : CARGO);
  // The composer's choice of profile. It is shown when the canonical cycle is
  // offered, and also while a pinned canonical choice is no longer offered:
  // that option stays selected but disabled with its reason, and cargo test
  // stays selectable, so the user can change it (never a silent switch).
  function profileOptions(ctx, pinned) {
    const shown = shownProfile(ctx, pinned);
    const available = canonicalAvailable(ctx);
    const offeredCanonical = offered(ctx, CANONICAL);
    const reason = offeredCanonical && offeredCanonical.reason ? offeredCanonical.reason : 'not_offered';
    return {
      show: available || shown === CANONICAL,
      options: [
        { value: CANONICAL, label: available ? '正規cycle（隔離）' : '正規cycle（隔離）— 利用不可', disabled: !available, reason: available ? null : reason, selected: shown === CANONICAL },
        { value: CARGO, label: 'cargo test', disabled: false, reason: null, selected: shown === CARGO },
      ],
    };
  }
  function profileRefusal(ctx, profile) {
    if (profile !== CANONICAL && profile !== CARGO) return 'verification_profile_unknown';
    if (profile === CANONICAL && !canonicalAvailable(ctx)) {
      const p = offered(ctx, CANONICAL);
      return 'canonical_profile_unavailable' + (p && p.reason ? ':' + p.reason : '');
    }
    return null;
  }

  // Agent adapters (#180). The server lists every adapter with its own status
  // and models (`agent_adapters`); a server that predates the list offers the
  // one adapter in `agent_adapter` / `agent_models`. A screen works with one
  // adapter at a time: `adapterContext` is the same /context answer with that
  // adapter's status and models in the two places every other function reads,
  // so nothing else needs to know which adapter is selected.
  const CODEX = 'codex_cli', CLAUDE = 'claude_agent_sdk';
  const ADAPTERS = {
    [CODEX]: { name: 'Codex', product: 'Codex CLI' },
    [CLAUDE]: { name: 'Claude', product: 'Claude Code' },
  };
  const adapterInfo = id => ADAPTERS[id] || { name: String(id || 'agent'), product: String(id || 'agent') };
  const adapterName = id => adapterInfo(id).name;
  const adapterIdOf = adapter => (adapter && typeof adapter.adapter === 'string' ? adapter.adapter : CODEX);
  function adapterList(ctx) {
    const c = (ctx && ctx.capabilities) || {};
    const listed = Array.isArray(c.agent_adapters) ? c.agent_adapters.filter(a => a && typeof a.adapter === 'string') : [];
    const rows = listed.length ? listed : (c.agent_adapter ? [{ adapter: adapterIdOf(c.agent_adapter), status: c.agent_adapter, models: c.agent_models || null }] : []);
    return rows.map(a => {
      const status = a.status || {}, models = a.models || {};
      const available = status.available === true, modelsAvailable = models.available === true;
      return { id: a.adapter, name: adapterName(a.adapter), product: adapterInfo(a.adapter).product, status, models, available, usable: available && modelsAvailable,
        reason: available ? (modelsAvailable ? null : models.reason || 'agent_models_unavailable') : status.reason || 'agent_adapter_unavailable' };
    });
  }
  // The adapter a composer works with: the pinned one, usable or not (an
  // unusable or no longer listed adapter stays selected with its reason,
  // never a silent switch); with nothing pinned, the first usable one the
  // server lists, else the first.
  function selectedAdapter(ctx, pinned) {
    if (pinned) return pinned;
    const list = adapterList(ctx);
    const first = list.find(a => a.usable) || list[0];
    return first ? first.id : CODEX;
  }
  function adapterContext(ctx, pinned) {
    if (!ctx || !ctx.capabilities) return ctx;
    const list = adapterList(ctx);
    // A server that reports no adapter at all is left as it answered.
    if (!list.length) return ctx;
    const id = selectedAdapter(ctx, pinned);
    // A pinned adapter the server no longer lists stays the selection, as
    // unavailable with that reason: a request never goes to another adapter.
    const gone = { available: false, reason: 'agent_adapter_not_listed' };
    const entry = list.find(a => a.id === id) || { status: Object.assign({ adapter: id }, gone), models: gone };
    return Object.assign({}, ctx, { capabilities: Object.assign({}, ctx.capabilities, { agent_adapter: entry.status, agent_models: entry.models }) });
  }
  const adapterOfContext = ctx => adapterIdOf(ctx && ctx.capabilities && ctx.capabilities.agent_adapter);
  // The adapter a Task ran with, from its request (records made before the
  // field was read by the screen are Codex records).
  function adapterOfTask(task) {
    const r = task && task.request, w = r && r.work;
    return (w && w.adapter) || (r && r.agent && r.agent.adapter) || CODEX;
  }

  // What a request pins the moment it is sent (#180): the agent, its model
  // and effort and the verification profile the composer showed, taken as
  // one set before anything is awaited. A selection changed while the
  // request is being prepared is a choice for the next request, never for
  // this one.
  function pinRequest(adapter, model, profile) {
    const picked = model && model.id && model.reasoning_effort
      ? Object.freeze({ id: model.id, reasoning_effort: model.reasoning_effort, origin: model.origin === 'cli_default' ? 'cli_default' : 'picked' }) : null;
    return Object.freeze({ adapter: adapter || null, model: picked, profile: profile || null });
  }
  // The agent work of a request from its pinned set. The fresh /context only
  // answers whether the server still offers what was pinned; it replaces
  // nothing. `{ refused: 'agent' | 'profile' | 'model', code }` or `{ work }`.
  function pinnedWork(fresh, pinned, pathScope) {
    if (!pinned || !pinned.adapter) return { refused: 'agent', code: 'agent_adapter_required' };
    const ctx = adapterContext(fresh, pinned.adapter);
    const adapter = ctx && ctx.capabilities && ctx.capabilities.agent_adapter;
    if (!adapter || adapter.available !== true) return { refused: 'agent', code: (adapter && adapter.reason) || 'agent_adapter_unavailable' };
    const profile = profileRefusal(ctx, pinned.profile);
    if (profile) return { refused: 'profile', code: profile };
    const model = modelRefusal(ctx, pinned.model);
    if (model) return { refused: 'model', code: model };
    return { work: { kind: 'agent', adapter: pinned.adapter, profile: pinned.profile, path_scope: pathScope, model: { id: pinned.model.id, reasoning_effort: pinned.model.reasoning_effort, origin: pinned.model.origin } } };
  }

  // What an agent is doing now, from the tail of its unrecorded output, read
  // the adapter's way: Codex writes its own JSONL events, the Claude sidecar
  // writes its frames. Rows for the screen only; nothing here is evidence.
  const CLAUDE_WRITES = ['edit_file', 'write_file', 'delete_file'];
  function agentLive(adapter, tail) {
    const rows = [];
    for (const line of String(tail || '').split('\n')) {
      let ev; try { ev = JSON.parse(line); } catch (_) { continue; }
      if (!ev || typeof ev !== 'object') continue;
      if (adapter === CLAUDE) {
        if (ev.type === 'tool') rows.push({ k: ev.outcome === 'ok' && CLAUDE_WRITES.includes(ev.tool) ? 'file' : 'tool', text: String(ev.tool || '') + (ev.path ? ' ' + ev.path : ''), st: ev.outcome === 'ok' ? null : '拒否: ' + String(ev.reason || '理由なし') });
        else if (ev.type === 'permission') rows.push({ k: 'tool', text: String(ev.tool || ''), st: '拒否: ' + String(ev.reason || '理由なし') });
        else if (ev.type === 'text') rows.push({ k: 'msg', text: String(ev.text || '') });
        else if (ev.type === 'provider_error') rows.push({ k: 'tool', text: 'provider', st: String(ev.error || '') });
        continue;
      }
      const it = ev.item || {};
      if (it.type === 'command_execution') rows.push({ k: 'cmd', text: it.command || '', st: ev.type === 'item.completed' ? 'exit ' + (it.exit_code == null ? '—' : it.exit_code) : '実行中', id: it.id });
      else if (it.type === 'agent_message' && ev.type === 'item.completed') rows.push({ k: 'msg', text: String(it.text || ''), id: it.id });
      else if (it.type === 'file_change' && ev.type === 'item.completed') rows.push({ k: 'file', text: (it.changes || []).map(c => c.path + (c.kind ? '（' + c.kind + '）' : '')).join(', '), id: it.id });
      else if (it.type === 'reasoning' && ev.type === 'item.completed') rows.push({ k: 'think', text: '考えを整理', id: it.id });
    }
    // A started command is replaced by its completion.
    const seen = new Map(); rows.forEach((r, i) => { if (r.id) seen.set(r.id, i); });
    return rows.filter((r, i) => !r.id || seen.get(r.id) === i).slice(-8);
  }

  // The model and reasoning effort a request pins. The offer is the server's
  // agent_models: the installed CLI's own list for its signed-in account. The
  // composer pins what it shows: a later /context answer never swaps it, and
  // a pinned choice the server no longer offers refuses the request with the
  // server's own reason instead of falling back to another model.
  const modelsAnswer = ctx => (ctx && ctx.capabilities && ctx.capabilities.agent_models) || null;
  const modelOffer = ctx => { const m = modelsAnswer(ctx); return m && m.available === true && Array.isArray(m.models) ? m : null; };
  const modelsUnavailable = ctx => { const m = modelsAnswer(ctx); return (m && m.reason) || 'agent_models_unavailable'; };
  function shownModel(ctx, pinned) {
    if (pinned && pinned.id && pinned.reasoning_effort) return pinned;
    const offer = modelOffer(ctx);
    if (offer && offer.default) return { id: offer.default.id, reasoning_effort: offer.default.reasoning_effort, origin: 'cli_default' };
    // An adapter whose provider names no default effort: the server's initial
    // choice is shown and pinned as a picked one, never as the CLI's default.
    const first = offer && offer.initial_choice;
    return first && first.id && first.reasoning_effort && offer.models.some(m => m.id === first.id && (m.efforts || []).some(e => e.effort === first.reasoning_effort))
      ? { id: first.id, reasoning_effort: first.reasoning_effort, origin: 'picked' } : null;
  }
  // What the picker lists: every offered model with the efforts a Task may
  // use, plus a pinned model that is no longer offered (disabled, with why).
  function modelChoices(ctx, pinned) {
    const offer = modelOffer(ctx);
    const shown = shownModel(ctx, pinned);
    const models = offer ? offer.models.map(m => ({
      id: m.id, name: m.name || m.id, description: m.description || '', default_effort: m.default_effort,
      efforts: (m.efforts || []).map(e => ({ effort: e.effort, description: e.description || '' })), disabled: false, reason: null,
    })) : [];
    if (shown && !models.some(m => m.id === shown.id)) {
      models.push({ id: shown.id, name: shown.id, description: '', default_effort: shown.reasoning_effort, efforts: [{ effort: shown.reasoning_effort, description: '' }], disabled: true, reason: offer ? 'agent_model_not_offered' : modelsUnavailable(ctx) });
    }
    return { available: !!offer, reason: offer ? null : modelsUnavailable(ctx), default: (offer && offer.default) || null, excluded: (offer && offer.excluded_efforts) || [], shown, models };
  }
  // The same refusals the server gives, checked before anything is sent.
  function modelRefusal(ctx, choice) {
    if (!choice || !choice.id || !choice.reasoning_effort) return 'agent_model_required';
    const offer = modelOffer(ctx);
    if (!offer) return 'agent_models_unavailable:' + modelsUnavailable(ctx);
    const m = offer.models.find(x => x.id === choice.id);
    if (!m) return 'agent_model_not_offered';
    if (!(m.efforts || []).some(e => e.effort === choice.reasoning_effort)) {
      return (offer.excluded_efforts || []).some(x => x.effort === choice.reasoning_effort) ? 'agent_effort_not_available_for_tasks' : 'agent_effort_not_offered';
    }
    const d = offer.default;
    if (choice.origin === 'cli_default' && !(d && d.id === choice.id && d.reasoning_effort === choice.reasoning_effort)) return 'agent_model_default_changed';
    return null;
  }
  // What a record says about its model: what the request pinned, the CLI
  // version that ran, and whether the CLI reported what it used. A value the
  // CLI did not report is never shown as matching.
  const MODEL_COMPARISON = { match: 'CLIの報告と一致', mismatch: 'CLIの報告と不一致', partly_reported: 'CLIは一部だけ報告', not_reported_by_cli: '未観測（CLIが報告しない）' };
  function modelOf(task) {
    const r = task && task.request;
    const w = r && r.work;
    const pinned = (w && w.model) || (r && r.agent && r.agent.model) || null;
    const review = task && Array.isArray(task.evidence) ? [...task.evidence].reverse().find(e => e && e.schema === 'kagiroi.task.review.v1') : null;
    const agent = review && review.agent;
    const comparison = agent && agent.model ? agent.model.comparison : null;
    // An adapter whose program names the model but never the effort: say
    // exactly that instead of an unexplained partial report.
    const reported = (agent && agent.model && agent.model.reported) || null;
    const modelOnly = adapterOfTask(task) === CLAUDE && comparison === 'partly_reported' && pinned && reported && reported.model === pinned.id && reported.reasoning_effort == null;
    return {
      pinned, cli_version: (agent && agent.cli_version) || null, comparison, reported,
      adapter: adapterOfTask(task), product: adapterInfo(adapterOfTask(task)).product,
      observed: modelOnly ? 'モデルはCLIの報告と一致（思考量はCLIが報告しない）' : comparison ? MODEL_COMPARISON[comparison] || comparison : null,
      text: pinned ? pinned.id + ' · ' + pinned.reasoning_effort : null,
    };
  }

  // What the composer says once a request is accepted, from the accepted
  // request itself: the model it pinned and how it will be verified.
  function acceptedSentence(work) {
    const m = work && work.model;
    const who = adapterName((work && work.adapter) || CODEX) + (m && m.id ? '（' + m.id + ' · ' + m.reasoning_effort + '）' : '');
    const how = work && work.profile === CANONICAL
      ? '正規のDevelopmentCycleV1で検証します（候補を実行するgateはSeatbeltの分離lane）'
      : 'cargo testで検証します';
    return who + 'が隔離コピーを変更し、' + how + '。原本は承認するまで変わりません。';
  }

  // A submitted Task the server does not start because a filesystem would fall
  // below its free-space floor (#148): what to show, from the server's
  // admission. Null when this Task is not the one waiting.
  const gib = bytes => (Number(bytes) / 1073741824).toFixed(1) + ' GiB';
  function storageWait(admission, task) {
    if (!admission || admission.admitted !== false || !task || admission.task_id !== task.task_id || task.state !== 'submitted') return null;
    const short = (admission.volumes || []).find(v => Number(v.available_bytes) < Number(v.required_bytes));
    if (admission.reason === 'storage_capacity_insufficient' && short) {
      return { text: '容量待ち（空き ' + gib(short.available_bytes) + ' / 開始に必要 ' + gib(short.required_bytes) + '）', title: '空きが戻ると自動で開始します。大きな作業領域はまだ作っていません。対象: ' + (short.roots || []).join(', ') };
    }
    return { text: '開始待ち（' + (admission.reason || 'storage_admission_pending') + '）', title: '大きな作業領域はまだ作っていません。' };
  }

  // What became of a run's scratch (#148): the closeout in its review, or the
  // one kept beside the events for a run that ended without a review. Nothing
  // is shown for a Task that has not reached a closeout yet.
  function closeoutOf(task, sidecar) {
    const reviews = task && Array.isArray(task.evidence) ? task.evidence.filter(e => e && e.schema === 'kagiroi.task.review.v1') : [];
    const review = reviews.length ? reviews[reviews.length - 1] : null;
    const c = (review && ((review.storage && review.storage.closeout) || review.closeout)) || sidecar || null;
    if (!c || !c.status) return null;
    if (c.status === 'held') return { held: true, text: '作業領域を保留（' + (c.reason || 'unknown') + '）', title: '大きな作業領域を消していません: ' + (c.held_areas || []).join(', ') };
    if (c.status === 'retained_for_diagnosis') return { held: true, text: '作業領域を調査用に保持（' + gib(c.allocated_bytes || 0) + '）', title: '失敗した実行の作業領域を、期限 ' + new Date(Number(c.retained_until_unix_ms) || 0).toISOString() + ' まで残しています: ' + (c.held_areas || []).join(', ') };
    const freed = gib(c.reclaimed_allocated_bytes || 0);
    if (c.status === 'partly_reclaimed') return { held: true, text: '作業領域を一部回収（' + freed + '）', title: '回収できなかった領域: ' + (c.failed || []).map(f => f.area + ':' + f.reason).join(', ') };
    return { held: false, text: '作業領域を回収済み（' + freed + '）', title: '成果物 ' + (c.artifacts_checked || 0) + ' 件を照合してから、作り直せる領域を回収しました。' };
  }

  // A Task whose record this server does not verify (#138 PR2-reader): the
  // list gives only its ID, its class and a fixed reason, never request text
  // or paths. It offers no action. A newer version's record is kept as it is;
  // a broken one is kept as evidence.
  function unreadableRecord(entry) {
    const r = (entry && entry.record_integrity) || {};
    const unsupported = r.class === 'unsupported';
    return {
      taskId: String((entry && entry.task_id) || ''),
      kind: unsupported ? 'unsupported' : 'corrupt',
      title: unsupported ? 'このserverより新しい形式の記録' : '検証できない記録',
      text: (unsupported
        ? '新しい版のKagiroiが書いた記録です。このserverでは表示・実行・承認・停止・回収をせず、そのまま残します。'
        : '記録を検証できません。実行・承認・停止・回収をせず、そのまま残します。')
        + '（' + String(r.reason || r.error || 'unknown') + '）',
      readableSequence: Number.isInteger(r.readable_sequence) ? r.readable_sequence : null,
      actions: [],
    };
  }

  // What this server can do, as one projection of GET /context. Every screen
  // that says a capability is connected or not reads these rows, so two
  // screens cannot disagree and none can state more than the server answered.
  // `state` is available (usable as is), limited (usable inside the stated
  // bound) or unavailable (not offered: the row carries the server's reason
  // when it gave one). A capability the server did not report is unavailable,
  // never assumed.
  // What an agent request touches, in two separate statements: the CLI itself
  // talks to its model provider (Codex with its own login, Claude with the API
  // key the server was started with), and only the commands it
  // starts are isolated. Each half is stated only from what the server reported.
  function agentContract(adapter) {
    const a = adapter || {};
    if (adapterIdOf(a) === CLAUDE) {
      const key = a.credential_handling === 'own_api_key_file_read_by_sidecar_given_to_claude_code_only' && a.api_key === 'own_key_file'
        ? 'モデルとの通信には、serverの起動時に指定したAPIキーを使います（料金はそのキーの持ち主に請求されます。キーはClaude Codeにだけ渡し、記録には残しません）。'
        : 'モデルとの通信にはClaude Codeを使います。';
      const others = a.auth_method_required === 'api_key' && a.provider_fallback === 'none' ? 'claude.aiのログインと、別のproviderへの切替は使いません。' : '';
      const tools = a.agent_command_sandbox === 'agent_cannot_run_commands'
        ? 'Claudeはコマンドを実行できません。読取りは隔離コピーの中、書込みは依頼の変更範囲の中だけです。'
        : 'Claudeが使える道具の範囲を、serverは報告していません。';
      return 'Claudeが隔離コピーだけを変更します。' + key + others + tools + '原本は承認するまで変わりません。';
    }
    const model = a.credential_handling === 'cli_canonical_login_not_read_by_runtime'
      ? 'モデルとの通信にはCodex CLI自身のログインを使います（Kagiroiはその認証情報を読みません）。'
      : 'モデルとの通信にはCodex CLIを使います。';
    const commands = a.agent_command_sandbox === 'codex_seatbelt_permission_profile_no_network'
      ? 'CLIが起動する実装・検証コマンドは隔離環境内で動き、networkや認証情報を利用できません。'
      : 'CLIが起動するコマンドの隔離方法を、serverは報告していません。';
    return 'Codex CLIが隔離コピーだけを変更します。' + model + commands + '原本は承認するまで変わりません。';
  }
  // The request method the server can take right now. Natural language needs
  // both the adapter and its model list (an adapter whose model list cannot be
  // read refuses every request). The guide, the next-move text and the method
  // the new-request page opens with all read this one answer.
  function startMode(ctx) {
    return capabilityUsable(ctx, 'agent') && capabilityUsable(ctx, 'models') ? 'nl' : 'patch';
  }

  // The first-run steps, from the same answer: only what this server offers
  // is promised. Without an agent adapter the path is a brought-in patch with
  // the verifier named in the request, not cargo test.
  function startSteps(ctx) {
    const usable = id => capabilityUsable(ctx, id);
    const c = (ctx && ctx.capabilities) || {};
    const steps = [];
    if (startMode(ctx) === 'nl') {
      steps.push({ id: 'request', icon: 'spark', title: '自然文で依頼する', text: agentContract(c.agent_adapter) });
      const cycle = usable('cycle'), cargo = usable('cargo');
      steps.push({ id: 'verify', icon: 'flask', title: '検証を待つ', text: cycle && cargo ? '正規のDevelopmentCycleV1、またはcargo testで検証します。途中で止めることもできます。'
        : cycle ? '正規のDevelopmentCycleV1で検証します。途中で止めることもできます。'
        : cargo ? 'cargo testで検証します。途中で止めることもできます。'
        : 'このserverは自然文の依頼の検証方法を提供していません。能力表で理由を確認してください。' });
    } else {
      // An adapter whose model list cannot be read cannot take a request either.
      steps.push({ id: 'request', icon: 'diff', title: '差分を持ち込んで依頼する', text: (usable('agent') ? 'モデルの一覧を取得できないため、自然文の依頼は今は送れません。' : '') + '用意した差分を隔離コピーへ適用します。原本は変わりません。' });
      const programs = ctx && Array.isArray(ctx.verification_programs) ? ctx.verification_programs.length : 0;
      steps.push({ id: 'verify', icon: 'flask', title: '検証を待つ', text: programs ? '依頼で指定した検証スクリプトを、修正前と修正後に隔離コピーで実行します。途中で止めることもできます。' : '検証の実行環境をserverが報告していません。設定で確認してください。' });
    }
    steps.push(usable('approval')
      ? { id: 'review', icon: 'eye', title: '差分を見て承認する', text: usable('reflect') ? '検証済みの差分を確認して承認すると、新しいbranchだけを作成します。承認しなければ原本は変わりません。' : '検証済みの差分を確認して承認できます。このserverは承認後の反映を行いません。' }
      : { id: 'review', icon: 'eye', title: '差分を確認する', text: 'このserverは承認を受け付けないため、レビュー待ちが終点です。' });
    return steps;
  }

  // What is kept across a reload of the tab is kept whole or not at all. A
  // value over the bound is never cut: a change scope cut at a character count
  // names a different, possibly wider, set of paths than the one typed.
  // `storage` is the tab's own session store, handed in by the page (or nothing
  // when it is unavailable): this module itself never reaches for a storage.
  const SCOPE_TEXT_MAX = 32 * (4096 + 1); // the runtime accepts 32 paths of 4,096 bytes
  const DRAFT_TEXT_MAX = 65536;
  // Returns whether `text` would come back after a reload. A value that cannot
  // be stored also removes what was stored before, so an older (possibly wider)
  // value never comes back in its place. With `keepEmpty` an emptied box is
  // stored as empty, so a default does not reappear instead of it.
  function sessionKeep(storage, key, text, max, keepEmpty) {
    const value = typeof text === 'string' ? text : '';
    try {
      if (value.length <= max && (value || keepEmpty)) { storage.setItem(key, value); return true; }
    } catch (_) { /* fall through: drop the old value */ }
    try { storage.removeItem(key); } catch (_) { return !value && !keepEmpty; }
    return !value && !keepEmpty;
  }
  // The stored value, or null when there is none to restore (absent, over the
  // bound, or storage unavailable). An empty string is a stored empty value.
  function sessionRestore(storage, key, max) {
    try {
      const v = storage.getItem(key);
      return typeof v === 'string' && v.length <= max ? v : null;
    } catch (_) { return null; }
  }
  // The paths a scope text names, as the request carries them.
  const scopePaths = text => [...new Set(String(text == null ? '' : text).split(/[\s,]+/).map(x => x.trim().replace(/\/+$/, '')).filter(Boolean))];

  // A key event that belongs to an input method (a Japanese conversion being
  // typed, chosen or confirmed) is not an application command: its Enter
  // confirms the conversion, its arrows move inside the candidates, its Escape
  // cancels the conversion. `isComposing` marks the keys pressed during a
  // composition; keyCode 229 marks the ones an input method consumed where the
  // flag is already off (the confirming Enter in Safari arrives after the
  // composition has ended) and virtual keyboards.
  const composingKey = event => !!event && (event.isComposing === true || event.keyCode === 229);

  // How often a visible page asks the list: one interval, whatever Tasks the
  // page knows. Another tab, another device or another client can record an
  // event at any moment (a new Task, an approval, a decline, a stop), and every
  // page that shows the list must show it within the D05 budget (a durable
  // event on the screen within 1 s at P95, #138 W201), a page that knows only
  // finished Tasks included. The list answers "unchanged" from its generation,
  // so a poll with nothing new is a small answer and draws nothing.
  const POLL_MS = 500;

  // The page's one way to ask the server, and the one timer that repeats it.
  // sync() runs `once` (a call made while one is in flight runs once more after
  // it, never two at a time) and, whoever called it, re-arms the timer when it
  // finishes: the next poll comes POLL_MS after the start of the latest sync,
  // so an explicit sync (after a request, an approval, a stop, a refresh, or
  // the tab becoming visible) moves the next poll instead of adding one. A
  // hidden tab does not ask; a sync slower than the interval still leaves
  // `floor` ms. Nothing here can leave the page without a timer: a failing
  // `once` still arms the next one.
  // `o`: once() -> promise, visible(), now(), setTimer(fn, ms) -> handle,
  // clearTimer(handle), floor (ms).
  function createPoller(o) {
    let timer = null, lastStart = null, current = null, queued = false;
    const arm = () => {
      if (timer !== null) { o.clearTimer(timer); timer = null; }
      timer = o.setTimer(fire, lastStart === null ? 0 : Math.max(o.floor, POLL_MS - (o.now() - lastStart)));
    };
    const sync = () => {
      if (current) { queued = true; return current; }
      const startedAt = o.now();
      const settle = () => {
        current = null;
        if (lastStart === null || startedAt > lastStart) lastStart = startedAt;
        arm();
      };
      current = (async () => { do { queued = false; await o.once(); } while (queued); })();
      current.then(settle, settle);
      return current;
    };
    function fire() {
      timer = null;
      // Hidden: nothing is asked; the wait simply starts over.
      if (!o.visible()) { lastStart = o.now(); arm(); return; }
      // A sync already in flight arms the timer when it finishes, from its own start.
      if (!current) sync().catch(() => {});
    }
    return { sync, pending: () => timer !== null, busy: () => current !== null };
  }

  function capabilityModel(ctx) {
    const c = (ctx && ctx.capabilities) || {};
    const adapter = c.agent_adapter || {};
    const models = c.agent_models || {};
    const profiles = Array.isArray(c.verification_profiles) ? c.verification_profiles : [];
    const profile = id => profiles.find(p => p && p.profile === id) || null;
    const domains = Array.isArray(c.execution_domains) ? c.execution_domains.filter(d => d && d.id) : [];
    const row = (id, name, state, label, text, extra) => Object.assign({ id, name, state, label, text, reason: null }, extra || {});
    const off = (id, name, label, text, reason) => row(id, name, 'unavailable', label, text, { reason: reason || null });
    const rows = [];
    rows.push(c.task_runtime_available === true && c.task_store_available === true
      ? row('runtime', 'Taskの受付と記録', 'available', '利用可', '依頼は永続のTaskとして記録し、同じrequest IDの再送は同じTaskへ戻ります。')
      : off('runtime', 'Taskの受付と記録', '未確認', 'Taskの受付または記録をserverが報告していません。'));
    rows.push(domains.length
      ? row('sandbox', '実行場所', 'limited', domains.map(d => d.id).join(', '), 'このhostの隔離環境で実行します。開始はTaskごとにserverが判定します（' + domains.map(d => d.availability).filter(Boolean).join(', ') + '）。')
      : off('sandbox', '実行場所', '未確認', '実行場所をserverが報告していません。'));
    const product = adapterInfo(adapterIdOf(adapter)).product;
    rows.push(adapter.available === true
      ? row('agent', '自然文の依頼', 'available', product + (adapter.cli_version ? ' ' + adapter.cli_version : ''), agentContract(adapter))
      : off('agent', '自然文の依頼', '未接続', '自然文の依頼は受け付けません。差分を持ち込む依頼は使えます。', adapter.reason || null));
    if (adapter.available === true) {
      const d = models.available === true ? models.default : null;
      rows.push(models.available === true
        ? row('models', 'モデルと思考量', 'available', d && d.id ? d.id + ' · ' + d.reasoning_effort : '選択可', '依頼ごとにモデルと思考量を固定して記録します。一覧はこのhostの' + product + 'が返したものです。')
        : off('models', 'モデルと思考量', '取得不可', 'モデルの一覧を取得できないため、自然文の依頼は送れません。', models.reason || null));
    }
    // Every other adapter the server lists, so the table never hides one.
    for (const other of adapterList(ctx).filter(a => a.id !== adapterIdOf(adapter))) {
      rows.push(other.usable
        ? row('agent:' + other.id, other.name + 'での依頼', 'available', other.product + (other.status.cli_version ? ' ' + other.status.cli_version : ''), agentContract(other.status))
        : off('agent:' + other.id, other.name + 'での依頼', other.available ? 'モデル取得不可' : '未接続', other.name + 'での自然文の依頼は今は送れません。' + (/claude_agent_not_enabled/.test(String(other.reason)) ? 'serverの起動時に自分のAPIキーのファイル（--claude-api-key-file）を指定すると使えます。' : ''), other.reason));
    }
    const cycle = profile(CANONICAL);
    rows.push(cycle && cycle.available === true
      ? row('cycle', '正規cycleでの検証', 'available', '利用可', 'Task専用laneで正規のDevelopmentCycleV1を実行します。候補を実行するgateは隔離laneだけで動き、liveが必要な変更は理由を記録して止まります。')
      : off('cycle', '正規cycleでの検証', '利用不可', '正規のDevelopmentCycleV1による検証はこのserverでは選べません。' + (cycle && /canonical_lanes_root_not_configured/.test(String(cycle.reason)) ? 'serverの起動時にTask laneの置き場所（--task-lanes-root）を指定すると選べます。' : ''), cycle && cycle.reason ? cycle.reason : cycle ? null : 'not_offered'));
    const cargo = profile(CARGO);
    rows.push(cargo && cargo.available === true
      ? row('cargo', 'cargo testでの検証', 'available', '利用可', '別の隔離コピーへ差分を適用し、networkなしで cargo test --offline --locked を実行します。')
      : off('cargo', 'cargo testでの検証', '利用不可', 'cargo testによる検証はこのserverでは選べません。', cargo && cargo.reason ? cargo.reason : null));
    rows.push(c.approval_available === true
      ? row('approval', '人の承認', 'available', '利用可', '承認はTask・記録番号・差分のsha256・基点commitの一致をserverが確かめてから記録します。')
      : off('approval', '人の承認', '利用不可', '承認を受け付けないため、レビュー待ちが終点です。'));
    rows.push(c.branch_reflection === 'create_only_local_ref'
      ? row('reflect', 'branchへの反映', 'limited', '新しいbranchのみ', '承認後に新しいローカルbranchだけを作成します。作業ツリー・HEAD・既存のbranchは変更しません。')
      : off('reflect', 'branchへの反映', '未接続', '承認後の反映はこのserverでは行いません。'));
    rows.push(c.external_write_available === true
      ? row('publish', 'push・PR', 'available', '利用可', 'repositoryの外へ変更を送れます。')
      : off('publish', 'push・PR', '未接続', 'push・draft PR・mergeは行いません。作成したbranchはこのhostのrepositoryにだけあります。'));
    rows.push(c.guest_actual === true
      ? row('guest', '実guestでの検証', 'available', '利用可', '固定guest profileの実行と同じrunの受領証を扱えます。')
      : off('guest', '実guestでの検証', '未接続', '固定guest profile（surface-capture / hello-hotload）はWebのTaskから開始できません。hostでの検証をguestでの成立とは扱いません。'));
    // The server has no capability for delivering a guest's display yet, so
    // this row cannot become available from any answer it gives today.
    rows.push(off('screen', 'Kagiroiの画面', '未接続', 'guestの画面と入力はWebに接続されていません。'));
    const budget = c.storage_budget;
    rows.push(budget && Number(budget.required_free_bytes_per_filesystem) > 0
      ? row('storage', '容量と回収', 'limited', '空き ' + gib(budget.required_free_bytes_per_filesystem) + ' で開始', '空き容量が足りる間だけTaskを開始し、終了時に作り直せる作業領域を回収します。容量の上限（quota）ではありません。lease・VM枠の操作は未接続です。')
      : off('storage', '容量と回収', '未確認', '容量の受付条件をserverが報告していません。'));
    rows.push(c.mcp_events_delivery === true
      ? row('events', 'eventの配送', 'available', '利用可', '外部eventの配送を受け取れます。')
      : off('events', 'eventの配送', '未接続', '画面はserverへ問い合わせて更新します（表示中のタブは0.5秒ごと。表示していないタブは問い合わせません）。外部eventの配送ではありません。'));
    return rows;
  }
  const capabilityOf = (ctx, id) => capabilityModel(ctx).find(r => r.id === id) || null;
  const capabilityUsable = (ctx, id) => { const r = capabilityOf(ctx, id); return !!r && r.state !== 'unavailable'; };

  // The bounds a user works within, from GET /context only: what a run is
  // admitted against, what a failed run may keep, and how large a request may
  // be. A bound the server did not report is left out, never guessed.
  const mib = bytes => (Number(bytes) / 1048576).toFixed(1) + ' MiB';
  function usageTerms(ctx) {
    const c = (ctx && ctx.capabilities) || {};
    const out = [];
    const b = c.storage_budget;
    if (b && Number(b.required_free_bytes_per_filesystem) > 0) {
      out.push({ id: 'admission', label: '開始の条件', text: '空き容量が ' + gib(b.required_free_bytes_per_filesystem) + ' 以上のときだけTaskを開始します（1件の作業領域の見込み ' + gib(b.slot_scratch_bytes) + '、残す空き ' + gib(b.min_free_bytes) + '）。足りない間は開始を待ち、空くと自動で始めます。容量の上限（quota）ではありません。' });
    }
    const r = c.failed_run_retention;
    if (r && Number(r.max_tasks) >= 0 && Number(r.max_bytes) > 0) {
      out.push({ id: 'retention', label: '作業領域の保持', text: '終了したTaskの作り直せる作業領域は回収します。失敗した実行の作業領域だけ、調査用に最大 ' + r.max_tasks + ' 件・' + gib(r.max_bytes) + '・' + Math.round(Number(r.max_age_secs) / 3600) + ' 時間まで残します。' });
    }
    const l = ctx && ctx.limits;
    if (l && Number(l.max_request_body_bytes) > 0) {
      out.push({ id: 'request', label: '依頼の大きさ', text: '依頼は1件 ' + mib(l.max_request_body_bytes) + ' まで、持ち込む差分は ' + mib(l.max_proposal_diff_bytes) + ' までです。' });
    }
    return out;
  }

  // A short name for a Task from its request text: the first sentence of the
  // first line, cut at a fixed length. The full text stays on the Task page.
  const TITLE_MAX = 56;
  function sentenceOf(intent) {
    const line = String(intent == null ? '' : intent).split(/\r?\n/).map(s => s.trim()).find(Boolean) || '';
    const stop = line.search(/[。．！？!?]/);
    return stop > 0 ? line.slice(0, stop) : line;
  }
  function titleOf(intent) {
    const sentence = sentenceOf(intent);
    const chars = Array.from(sentence);
    return chars.length > TITLE_MAX ? chars.slice(0, TITLE_MAX - 1).join('') + '…' : sentence;
  }

  // Where a Task stands, in the order a person needs it: what is happening
  // (or happened), what it means, and what to do next. Read from the record
  // only; `actions` are ids the page maps to its own controls, first one
  // primary. `kind` names the case so the page can pick its presentation.
  function reflectionOf(task) {
    return task && Array.isArray(task.evidence) ? [...task.evidence].reverse().find(e => e && e.schema === 'kagiroi.task.reflection.v1') || null : null;
  }
  function nowOf(task, steps, extra) {
    const o = extra || {};
    const list = steps || [];
    const running = list.find(s => s.status === 'running') || null;
    const reason = task.terminal_reason || '記録なし';
    // The first step that did not hold: where a failed or unsettled run stopped.
    const broke = list.find(s => s.status === 'fail' || s.status === 'warn' || s.status === 'stopped') || null;
    const where = broke ? '止まった工程: 「' + broke.label + '」' + (broke.note ? '（' + broke.note + '）' : '') + '。' : '';
    // State names alone do not say which side of the approval a run is on:
    // `applying` is also recorded while a patch is applied to the isolated
    // copy, the reflection steps run under `executing`, and `ready` /
    // `admitted` recur between steps. The approval and the steps do.
    const approved = Array.isArray(task.events) && task.events.some(e => e && e.payload && e.payload.type === 'approval_granted');
    const afterApproval = approved || list.some(s => /^reflect-/.test(s.id) && s.status !== 'pending');
    const started = list.some(s => s.status !== 'pending');
    const verified = list.some(s => s.id === 'source-final-status' && s.status === 'done');
    const reflectingText = '承認された差分から作ったtreeが検証済みのtreeと一致することを確かめ、原本repositoryに新しいbranchだけを作成しています。作業ツリーと既存のbranchは変更しません。';
    const runningText = isAgentTask(task) ? '隔離コピーの中で進めています。原本は変わりません。途中の出力は記録前の表示です。' : '隔離コピーで修正前後の検証を進めています。原本は変わりません。';
    if (o.lastConfirmedOnly) {
      return { kind: 'unverifiable', tone: 'orange', title: '現在の記録を検証できません', text: '表示しているのは最後に確認できた記録です。記録または成果物を検証できるまで、承認はできません。', actions: ['refresh', 'evidence'] };
    }
    // An external resident Task (#449): where it stands is its residents'
    // status from the record; the 外部AI tab holds the rest.
    if (isResidentTask(task) && !TERMINAL.has(task.state) && !stopPending(task)) {
      const s = residentState(task);
      return { kind: 'resident', tone: s.tone, title: s.title, text: s.text, actions: [] };
    }
    if (stopPending(task)) {
      return { kind: 'stopping', tone: 'amber', title: '停止を要求しました', text: '実行の終了と回収の記録を待っています。記録が届くまで、停止済みとは扱いません。すでに適用された作用は取り消されません。', actions: ['progress'] };
    }
    switch (task.state) {
      case 'submitted': case 'admitted': case 'ready': {
        // `ready` after the verification passed: the review record is being prepared.
        if (task.state === 'ready' && verified) {
          return { kind: 'closing', tone: 'blue', title: '検証が成立しました', text: '作り直せる作業領域を片付け、レビュー用の記録をまとめています。まもなくレビュー待ちになります。', actions: ['progress'] };
        }
        // Between the first steps the record returns to `admitted` / `ready`: the run has started.
        if (task.state !== 'submitted' && started) {
          return { kind: 'running', tone: 'blue', title: running ? running.label : '準備を進めています', text: runningText, actions: ['progress', 'stop'] };
        }
        const wait = storageWait(o.admission, task);
        return wait
          ? { kind: 'waiting_storage', tone: 'amber', title: '容量が空くのを待っています', text: wait.text + '。' + wait.title, actions: ['stop'] }
          : { kind: 'queued', tone: '', title: '受付済みです', text: '依頼は記録されました。実行の開始を待っています。', actions: ['stop'] };
      }
      case 'planning': case 'executing': case 'applying':
        // Only after an approval do the steps act on the source repository.
        return afterApproval
          ? { kind: 'applying', tone: 'blue', title: running ? running.label : '承認された変更を反映しています', text: reflectingText, actions: ['progress'] }
          : { kind: 'running', tone: 'blue', title: running ? running.label : '実行中です', text: runningText, actions: ['progress', 'stop'] };
      case 'awaiting_approval':
        return o.approvalAvailable === false
          ? { kind: 'review', tone: 'violet', title: '検証が成立した差分があります', text: 'このserverは承認を受け付けないため、ここが終点です。差分と検証の記録を確認できます。原本は変わりません。', actions: ['diff'] }
          : { kind: 'review', tone: 'violet', title: 'あなたの判断を待っています', text: '検証が成立した差分があります。差分を確認して承認すると、新しいbranchだけを作成します。承認しない場合は、このまま閉じても原本は変わりません。', actions: ['diff', 'approve'] };
      case 'completed': {
        const r = reflectionOf(task);
        return r
          ? { kind: 'reflected', tone: 'green', title: '新しいbranchへ反映しました', text: String(r.target_ref || '').replace(/^refs\/heads\//, '') + ' を作成しました。作業ツリーと既存のbranchは変更していません。pushとPRは行っていません。', actions: ['diff', 'rollback'], reflection: r }
          : { kind: 'completed', tone: 'green', title: '完了しました', text: 'Taskは完了として記録されています。', actions: ['evidence'] };
      }
      case 'cancelled':
        return { kind: 'cancelled', tone: '', title: '停止しました', text: '実行の停止と回収が記録されています（' + reason + '）。' + (afterApproval ? '承認の後に止まっています。branchが作成されたかどうかは証跡で確認してください。' : '原本は変わっていません。'), actions: afterApproval ? ['evidence', 'progress'] : ['progress'] };
      case 'rolled_back':
        return { kind: 'rolled_back', tone: '', title: '復元しました', text: '復元が記録されています（' + reason + '）。', actions: ['progress'] };
      case 'failed': {
        // A source that changed under the run is the reason itself: do not say it is unchanged.
        const drift = /drift/.test(reason);
        const source = drift ? '依頼の後に原本が変わったため、止めました。' : afterApproval ? '承認の後に失敗しています。branchが作成されたかどうかは証跡で確認してください。' : '原本は変わっていません。';
        return { kind: 'failed', tone: 'red', title: '失敗しました', text: '理由: ' + reason + '。' + where + '失敗の記録は残ります。' + source + '内容を直した新しい依頼として出し直せます。', actions: afterApproval ? ['evidence', 'logs'] : ['logs', 'progress'], step: broke ? broke.id : null };
      }
      case 'quarantined': {
        // What became of the work areas is the closeout's to say, when there is one.
        const kept = o.closeout && o.closeout.held ? '作業領域は消さずに残しています。' : '';
        const branch = afterApproval ? '承認の後に止まっています。branchが作成されている可能性があります。' : '';
        return { kind: 'quarantined', tone: 'orange', title: '結果を確定できません', text: '理由: ' + reason + '。' + where + '終了や作用を確かめられないため、自動では再実行しません。' + branch + kept + '保持した証跡を確認してください。', actions: ['evidence', 'progress'], step: broke ? broke.id : null };
      }
      default:
        return { kind: 'unknown', tone: 'orange', title: '未知の状態です（' + String(task.state) + '）', text: 'この画面が知らない状態です。記録を確認してください。', actions: ['evidence'] };
    }
  }

  // ---- External resident Tasks (kagiroi.task.create.v4, #449). The owner's
  // workbench reads everything from the Task record: the `external`
  // projection and the events. A resident's own words (interact messages) are
  // shown as its explanation 「AIの説明」 and never become a status; every
  // status and label comes from a recorded fact.
  const RESIDENT_SCHEMA = 'kagiroi.task.create.v4';
  const LOCAL_TEST_PROVIDER = 'local_test';
  const RESIDENT_LIFETIME_MAX_MS = 30 * 24 * 3600 * 1000;
  const RESIDENT_BUDGET = Object.freeze({ max_wall_time_ms: 3600000, max_output_bytes: 8388608, max_steps: 64, max_attempts: 1 });
  const isResidentTask = t => !!(t && t.external && typeof t.external === 'object');
  // A typed list, one entry per line (commas also separate); blanks dropped.
  const pathList = text => String(text == null ? '' : text).split(/[\n,]/).map(s => s.trim()).filter(Boolean);
  // The runtime's path rule (safe_relative_path): relative, no empty, '.',
  // '..' or '.git' part, no control character or backslash.
  const safeRelativePath = p => typeof p === 'string' && p.length > 0 && p.length <= 4096 && !p.startsWith('/')
    && !/[\u0000-\u001f\u007f\\]/.test(p) && p.split('/').every(x => x !== '' && x !== '.' && x !== '..' && x !== '.git');
  const covers = (scope, path) => scope.some(s => path === s || path.startsWith(s + '/'));
  // The create v4 request the owner's form describes, or the first rule it
  // breaks ({field, text}). The server checks the same rules again and its
  // typed refusal is shown as it came (residentCreateRefusal). Allowing a
  // run means the owner accepts that it sees the whole base tree, not only
  // the read scope (`base_tree_visible_to_execute`, true exactly then).
  // Only explicit Task references group work. A missing predecessor, a cycle
  // or a different repository has no trustworthy goal. Resolve each link once.
  function linkedGoals(tasks) {
    const known = new Map((tasks || []).map(t => [t.task_id, t]));
    const roots = new Map();
    for (const start of known.values()) {
      const path = new Set();
      let t = start, root = null;
      while (t && !path.has(t)) {
        if (roots.has(t)) { root = roots.get(t); break; }
        path.add(t);
        const w = t.request && t.request.work, prev = w && w.follows;
        if (!prev) { root = t; break; }
        const parent = known.get(prev.task_id);
        if (!parent || !parent.request || !parent.request.source || !t.request.source ||
            !t.request.source.repository || t.request.source.repository !== parent.request.source.repository) break;
        t = parent;
      }
      for (const p of path) roots.set(p, root);
    }
    return Array.from(known.values(), task => [task, roots.get(task)]);
  }
  function goalChoices(tasks, repository) {
    if (!repository) return [];
    return linkedGoals(tasks).filter(([t, root]) => root && t.request && t.request.source &&
      t.request.source.repository === repository).map(([t]) => t);
  }
  function goalGroups(tasks, label = t => t.state) {
    const groups = new Map();
    for (const [start, root] of linkedGoals(tasks)) {
      if (!root || start === root) continue;
      if (!groups.has(root)) groups.set(root, [root]);
      groups.get(root).push(start);
    }
    return [...groups.values()].map(list => ({
      root: list[0].task_id, completed: list.filter(t => t.state === 'completed').length,
      items: list.map(t => ({ id: t.task_id, title: titleOf(t.request.intent), state: label(t) }))
    }));
  }
  function residentCreate(form) {
    const f = form || {};
    const intent = String(f.intent || '').trim();
    if (!intent) return { error: { field: 'intent', text: '何をしてもらうかを書いてください。' } };
    if (intent.length > 16384) return { error: { field: 'intent', text: '依頼内容が長すぎます（16384文字まで）。' } };
    const pathScope = pathList(f.pathScope), readScope = pathList(f.readScope);
    for (const [field, list, max, name] of [['pathScope', pathScope, 32, '書き込み範囲'], ['readScope', readScope, 64, '読み取り範囲']]) {
      if (!list.length) return { error: { field, text: name + 'を1つ以上書いてください。' } };
      if (list.length > max) return { error: { field, text: name + 'は' + max + '件までです。' } };
      const bad = list.find(p => !safeRelativePath(p));
      if (bad) return { error: { field, text: name + 'の「' + bad + '」はrepository内の相対パスではありません（/で始めない、..・.gitを含めない）。' } };
      if (new Set(list).size !== list.length) return { error: { field, text: name + 'に同じパスが重なっています。' } };
    }
    const outside = pathScope.find(p => !covers(readScope, p));
    if (outside) return { error: { field: 'readScope', text: '読み取り範囲が書き込み範囲の「' + outside + '」を含んでいません。' } };
    const profile = f.profile === 'kagiroi_development_cycle' ? 'kagiroi_development_cycle' : f.profile === 'rust_cargo_test' ? 'rust_cargo_test' : null;
    if (!profile) return { error: { field: 'profile', text: '検証の方法を選んでください。' } };
    const max = Number(f.maxCandidates);
    if (!Number.isInteger(max) || max < 1 || max > 3) return { error: { field: 'maxCandidates', text: '検証に出せる候補は1〜3件です。' } };
    if (f.executeTests && f.baseVisible !== true) return { error: { field: 'baseVisible', text: '実行を許すには、実行では base commit のすべてのファイルが見えることを了承してください。' } };
    const now = Number(f.now), hours = Number(f.hours);
    if (!Number.isFinite(hours) || hours <= 0 || hours * 3600000 > RESIDENT_LIFETIME_MAX_MS) return { error: { field: 'hours', text: '期限は作成から30日以内です。' } };
    if (!f.repository || !/^[0-9a-f]{40}([0-9a-f]{24})?$/.test(String(f.commit || ''))) return { error: { field: 'source', text: 'repositoryとcommitを確認できていません。' } };
    if (f.follows && (typeof f.follows !== 'string' || !/^task-[0-9a-f]{64}$/.test(f.follows))) return { error: { field: 'follows', text: '先のTaskを選び直してください。' } };
    return { body: {
      schema: RESIDENT_SCHEMA, request_id: String(f.requestId), intent, service: String(f.service || 'external_resident'),
      source: { repository: f.repository, commit: f.commit },
      work: {
        kind: 'external_resident', profile, path_scope: pathScope, read_scope: readScope,
        execute_profiles: f.executeTests ? ['rust_cargo_test'] : [], base_tree_visible_to_execute: !!f.executeTests, max_candidates: max,
        expires_at_unix_ms: Math.floor(now + hours * 3600000), follows: f.follows ? { task_id: f.follows } : null,
      },
      budget: Object.assign({}, RESIDENT_BUDGET),
    } };
  }
  // A draft sent again (a lost answer, a retry) is the same request: the
  // same request_id and the same body, which the server, idempotent by
  // request_id, answers with the Task it already has. A changed draft is a
  // new request with a new ID (#449 review).
  function residentDraft(previous, form, newId) {
    const f = form || {};
    const key = JSON.stringify([f.intent, f.pathScope, f.readScope, f.profile, !!f.executeTests, !!f.baseVisible, f.maxCandidates, f.hours, f.repository, f.commit, f.service, f.follows || null]);
    if (previous && previous.key === key && previous.body) return previous;
    const made = residentCreate(Object.assign({}, f, { requestId: newId() }));
    return made.error ? { error: made.error } : { key, body: made.body };
  }
  // What waits for a generation with enough time (#446): each accepted run
  // the server holds, in words, never a failure.
  function startHoldsOf(holds) {
    const min = ms => Math.max(1, Math.ceil(Number(ms) / 60000)) + '分';
    return (holds || []).filter(x => x && x.reason === 'generation_lifetime_insufficient').map(x => ({
      operation_id: x.operation_id,
      text: '実行に使える時間（' + min(x.allowance_ms) + '）と余裕の60秒が、このサーバーの残り（' + (x.generation_remaining_ms == null ? '—' : min(x.generation_remaining_ms)) + '）に収まりません。始めずに、次の起動を待っています。失敗ではありません。',
    }));
  }
  // An allowed run outside the isolation that waits for the next server.
  function bootHoldText(hold) {
    if (!hold || hold.reason !== 'generation_lifetime_insufficient') return null;
    const min = ms => Math.max(1, Math.ceil(Number(ms) / 60000)) + '分';
    return '隔離の外での検査に使う時間（最長' + min(hold.allowance_ms) + '）が、このサーバーの残り（' + (hold.generation_remaining_ms == null ? '—' : min(hold.generation_remaining_ms)) + '）に収まりません。許可は残したまま、次の起動を待っています。';
  }
  // The server's typed refusal of a create v4 request, in words.
  const RESIDENT_CREATE_REASONS = {
    'invalid path scope': '書き込み範囲が正しくありません（相対パス、32件まで、重複なし）。',
    'invalid read scope': '読み取り範囲が正しくありません（相対パス、64件まで、重複なし）。',
    'read scope must cover the path scope': '読み取り範囲が書き込み範囲を含んでいません。',
    'execute profiles must be empty or rust_cargo_test': '実行できる検査は cargo test だけです。',
    'base tree visibility must be accepted exactly when execute profiles are given': '実行を許すときは、実行で base の全ファイルが見えることの了承が必要です（許さないときは不要）。',
    'candidate limit 1..3 and a deadline required': '候補の上限（1〜3）と期限が必要です。',
    'deadline must lie within 30 days': '期限は作成から30日以内です。',
  };
  function residentCreateRefusal(error) {
    const e = error || {};
    const known = RESIDENT_CREATE_REASONS[e.detail];
    return (known || '作成できませんでした') + '（' + (e.message || 'unknown') + (e.detail ? ': ' + e.detail : '') + '）';
  }
  const OPERATION_LABEL = { describe: '説明', observe: '観測', read: '読み取り', write: '書き込み', execute: '実行', interact: '発言', consult: 'MacのClaudeにビルド識別子を1回相談（ダイジェスト2件まで）', consult_codex: 'MacのCodexにビルド識別子を1回相談（ダイジェスト2件まで）', report_measurement: '相談後の測定報告', handoff: '引継ぎ', validate: '検証', cancel: '停止', leave: '退出' };
  // The assign_writer binding the server recomputes: the subject's admitted
  // operations, reader before and writer after, at the Task's writer epoch now.
  function writerBinding(task, subject) {
    const ext = (task && task.external) || {};
    const entry = (ext.residents || []).find(r => r.subject_id === subject);
    if (!entry) return null;
    const ops = (entry.operations || []).slice();
    return { task_id: task.task_id, subject_id: subject, writer_epoch: ext.writer_epoch,
      before: { role: 'reader', operations: ops }, after: { role: 'writer', operations: ops } };
  }
  const STOP_REASON = { server_shutdown: '作業サーバーの終了', cancel_requested: '作業を止める依頼', resident_left: '相手の退出', grant_revoked: '許可の取り消し', grant_expired: '許可の期限切れ', role_changed: '書き込み担当の変更', writer_changed: '書き込み担当の変更' };
  // Fixed codes in words; a code this page does not know stays in the
  // technical identifiers, and its line says only that a reason is recorded.
  const CLOSED_REASON = { cancelled_before_start: '始まる前に止められた', started_without_finish: '始まったあと、終わりの記録がない', task_ended: '作業が終わった', candidate_not_fixed: '検証する候補を固定できなかった',
    old_writer_not_confirmed_stopped: '前の担当の終了を確かめられなかった', grant_changed_before_start: '始まる前に許可が変わった', grant_revoked: '許可が取り消された', grant_expired: '許可の期限が切れた', resident_left: '相手が退出した',
    outcome_unknown: '結果を確かめられない', deadline_passed: '期限を過ぎた', expired: '期限を過ぎた' };
  const closedWord = code => CLOSED_REASON[code] || '理由の記録あり';
  const GRANT_REASON = { owner_revoked: 'あなたが取り消した', connection_revoked: 'あなたが鍵を無効にした', refresh_token_reused: '同じ鍵が2回使われた', authorization_code_reused: '同じ許可コードが2回使われた', resident_left: '相手が退出した', grant_expired: '期限切れ' };
  function runWord(r) {
    if (r.run_outcome === 'exited') return r.exit_code === 0 ? '成功（終了コード 0）' : '失敗（終了コード ' + r.exit_code + '）';
    return { timed_out: '時間切れ', cancelled: '止まった', output_budget_exceeded: '出力が上限を超えた', outcome_unknown: '結果不明', dependencies_unavailable: '依存を用意できなかった', toolchain_unavailable: '道具を用意できなかった', stopped_before_run: '始まる前に止まった' }[r.run_outcome] || '終わった（理由の記録あり）';
  }
  // Fixes are appended in submission order. Count them within a revision,
  // separately from the owner's runs of the boot check for one fix.
  function fixLabel(ext, f) {
    const same = (ext.fixed || []).filter(x => x.workspace_revision === f.workspace_revision);
    const n = same.findIndex(x => x.fix_id === f.fix_id) + 1;
    return '版' + f.workspace_revision + (same.length > 1 && n ? '・検証' + n + '回目' : '');
  }
  // A shared Task is a roster of grants, not proof of two distinct people
  // or providers. Number grants in admission order, never by display name.
  // The handover and progress panels keep the full operation audit trail.
  function residentCollaboration(task) {
    if (!isResidentTask(task)) return null;
    const ext = task.external, roster = new Map();
    for (const r of ext.residents || []) {
      if (!r || !r.subject_id || roster.has(r.subject_id)) continue;
      const role = r.state !== 'active' ? ({ revoked: '許可取消', left: '退出', expired: '期限切れ' }[r.state] || '状態不明')
        : taskEnded(task) ? '参加終了' : ext.writer === r.subject_id ? '書き込み担当' : r.role === 'writer' ? '書き込み候補' : '読み取り';
      roster.set(r.subject_id, { number: roster.size + 1, name: r.display_name || '名前なし', role, source: residentExecutor(r).label });
    }
    if (roster.size < 2) return null;
    const entries = [], operations = new Map(), fixed = new Map(), results = new Map();
    const member = id => roster.get(id)?.number;
    const revision = n => Number.isSafeInteger(n) && n > 0;
    const record = (sequence, kind, label, detail = {}) => {
      const row = { sequence, kind, label, ...detail };
      entries.push(row);
      return row;
    };
    function verdict(sequence, f, result, by) {
      const { outcome, passed } = result;
      const ok = outcome === 'completed' && passed === true;
      const failed = passed === false && ['failed', 'evaluator_changed'].includes(outcome);
      const label = ok ? '合格' : failed ? verificationText(result)
        : passed === false && outcome === 'boot_check_remaining' ? '残りの検査待ち'
        : passed === false && outcome === 'boot_inconclusive' ? '未判定（OSの起動を確認できず）'
        : passed === false && ['cancelled', 'cancelled_generation_end'].includes(outcome) ? verificationText(result) : '結果不明';
      const row = record(sequence, 'verified', fixLabel(ext, f) + ' · ' + label, { by, tone: ok ? 'green' : failed ? 'red' : '' });
      results.set(f.fix_id, { row, outcome, passed });
    }
    let last = 0;
    for (const e of task.events || []) {
      if (!Number.isSafeInteger(e.sequence) || e.sequence <= last) continue;
      const sequence = e.sequence, p = e.payload || {};
      last = sequence;
      if (p.type === 'resident_candidate_fixed' && p.fix_id && p.verification_id && revision(p.workspace_revision)) {
        if (fixed.has(p.fix_id)) continue;
        fixed.set(p.fix_id, p);
        record(sequence, 'fixed', fixLabel(ext, p) + ' · 検証に提出');
      } else if (p.type === 'resident_verification_finished' || p.type === 'resident_boot_check_progressed') {
        const f = fixed.get(p.fix_id);
        if (!f || f.verification_id !== p.verification_id) continue;
        // A later boot check can replace the verdict under the very same IDs.
        if (p.type === 'resident_verification_finished') verdict(sequence, f, p);
        else if (p.stage === 'started' || p.stage === 'stopped') {
          record(sequence, 'boot', fixLabel(ext, f) + ' · 起動検査' + p.run + '回目を' + (p.stage === 'started' ? '開始' : '停止'));
        }
      } else if (p.type === 'resident_operation_accepted' && p.operation_id && !operations.has(p.operation_id)) {
        operations.set(p.operation_id, p);
      } else if (p.type === 'resident_operation_finished') {
        const a = operations.get(p.operation_id);
        if (!a) continue;
        operations.set(p.operation_id, null);
        const by = member(a.subject_id), input = a.input || {}, r = p.result || {};
        if (!by || p.outcome !== 'succeeded') continue;
        if (a.operation === 'interact' && input.panel === 'progress' && input.action === 'message' &&
            r.kind === 'message_posted' && r.panel === 'progress' && typeof input.text === 'string' && input.text.trim()) {
          record(sequence, 'message', 'AIの発言', { by, text: input.text });
        } else if (a.operation === 'write' && r.kind === 'saved' && revision(r.revision)) {
          record(sequence, 'saved', '版' + r.revision + 'を保存', { by, path: typeof input.path === 'string' ? input.path : '' });
        } else if (a.operation === 'handoff' && r.kind === 'handed_off' && member(r.to_subject)) {
          record(sequence, 'handoff', '書き込み担当を交代', { by, to: member(r.to_subject) });
        } else if (a.operation === 'validate' && r.kind === 'validated' && r.fix_id && r.verification_id && revision(r.workspace_revision)) {
          // The operation reports the requester's identity and repeats the
          // verification result. Never count that as a second check.
          const f = fixed.get(r.fix_id), result = results.get(r.fix_id);
          if (f && (f.verification_id !== r.verification_id || f.workspace_revision !== r.workspace_revision)) continue;
          if (!result) verdict(sequence, r, r, by);
          else if (!result.row.by && result.outcome === r.outcome && result.passed === r.passed) result.row.by = by;
        }
      }
    }
    return { members: Array.from(roster.values()), entries: entries.reverse() };
  }
  // The record of a v4 Task, from its events: facts (accepted, started, saved,
  // stop requested, stop confirmed, unknown, refused, ...) and, apart from
  // them, the other side's own messages as 「AIの説明」. A message only ever
  // adds an `ai` entry. `at` is a time of this run (H8) or null; `codes` are
  // the raw codes, shown only in the expander.
  const TIMELINE_FILTERS = Object.freeze([['all', 'すべて'], ['change', '変えたこと'], ['stop', '止めたこと'], ['refuse', '断ったこと'], ['ai', 'AIの説明']].map(([id, label]) => Object.freeze({ id, label })));
  function residentTimeline(task, observed) {
    const ext = (task && task.external) || {};
    const names = new Map((ext.residents || []).map(r => [r.subject_id, r.display_name]));
    const executors = new Map((ext.residents || []).map(r => [r.subject_id, residentExecutor(r)]));
    const by = subject => { const x = executors.get(subject); return x ? { scope: x.id, scopeLabel: x.label } : {}; };
    const nameOf = subject => names.get(subject) || '名前の記録なし';
    const opOf = new Map();
    const labels = new Map((ext.fixed || []).map(f => [f.fix_id, fixLabel(ext, f)]));
    const bootRuns = new Map();
    const attempt = (id, run) => [labels.get(id), run && '起動検査' + run + '回目'].filter(Boolean).join('・');
    const out = [];
    const word = a => (a.operation === 'execute' ? 'テストの実行' : OPERATION_LABEL[a.operation] || '操作');
    const fact = (e, cat, label, extra) => out.push(Object.assign({ kind: 'fact', cat, sequence: e.sequence, at: observedAt(observed, e.sequence), label, codes: [] }, extra || {}));
    for (const e of (task && task.events) || []) {
      const p = e.payload || {};
      switch (p.type) {
        case 'resident_admitted': fact(e, 'change', '参加を許可: ' + p.display_name + '（' + (p.role === 'writer' ? '書き込みも任せられる' : '読むだけ') + '・パスキー）', { subject: p.subject_id }); break;
        case 'resident_grant_changed': fact(e, 'stop', ({ revoked: '許可を取り消した', left: '退出した', expired: '許可の期限切れ', role_changed: '書き込みを任せられる許可を外した' }[p.change] || '許可が変わった') + ': ' + nameOf(p.subject_id) + '（' + (GRANT_REASON[p.reason] || '理由の記録あり') + '）', { subject: p.subject_id, codes: [p.change, p.reason] }); break;
        case 'resident_writer_assigned': fact(e, p.subject_id ? 'change' : 'stop', p.subject_id ? '書き込み担当にした: ' + nameOf(p.subject_id) + '（パスキー）' : '書き込み担当を外した'); break;
        case 'resident_operation_accepted': {
          opOf.set(p.operation_id, p);
          const who = nameOf(p.subject_id);
          const seen = { operation_id: p.operation_id, subject: p.subject_id, who, request: p.request_id || null };
          if (p.operation === 'interact' && p.input && typeof p.input.text === 'string') {
            const next = p.input.panel === 'next_work' && Array.isArray(p.input.path_scope);
            out.push(Object.assign({ kind: 'ai', cat: 'ai', sequence: e.sequence, at: observedAt(observed, e.sequence), label: next ? '次の仕事の提案' : 'AIの説明', text: p.input.text, codes: [] }, next ? { proposal: { places: p.input.path_scope.map(String) } } : {}, seen, by(p.subject_id)));
          } else fact(e, 'other', '受け付けた: ' + word(p) + (p.operation === 'write' && p.input && p.input.path ? '（' + p.input.path + '）' : ''), Object.assign(seen, by(p.subject_id)));
          break;
        }
        case 'resident_operation_started': { const a = opOf.get(p.operation_id) || {}; fact(e, 'other', '始まった: ' + word(a), { operation_id: p.operation_id, codes: [p.run_id] }); break; }
        case 'resident_operation_finished': {
          const a = opOf.get(p.operation_id) || {};
          const what = word(a);
          const r = p.result || {};
          const codes = [p.outcome, p.effect, p.reclaim, r.kind, r.reason, r.run_outcome, r.cause, r.fix_id, r.stop && r.stop.requested_by].filter(Boolean);
          const id = { operation_id: p.operation_id };
          if (r.kind === 'validated') id.attempt = labels.get(r.fix_id);
          if (a.operation === 'interact' && r.kind === 'message_posted') break;
          if (r.kind === 'advice' && r.advice) {
            const advice = r.advice;
            const input = a.input || {};
            const who = r.local_fixture ? 'ローカル試験用アダプター' : a.operation === 'consult_codex' ? 'Codex（Mac）' : 'Claude（Mac）';
            fact(e, 'other', who + 'から返答を受領', { operation_id: p.operation_id });
            out.push({kind: 'ai', cat: 'ai', subject: a.subject_id, at: observedAt(observed, e.sequence), codes: [], who, sequence: e.sequence, label: '測定の提案',
              text: [advice.hypothesis, '次の測定 ' + advice.measurement, '予想 ' + advice.expected_result,
                '未確定 ' + advice.uncertainty, '回答セッション ' + advice.session_id,
                '依頼元 boot ' + input.boot_id + ' / 試行 ' + input.attempt_id,
                '依頼 ' + a.request_id + ' / 権限世代 ' + a.grant_epoch].join('\n'), operation_id: p.operation_id});
            break;
          }
          if (r.kind === 'measurement_reported' && a.input) {
            const input = a.input;
            out.push({kind: 'ai', cat: 'ai', subject: a.subject_id, at: observedAt(observed, e.sequence), codes: [], who: nameOf(a.subject_id), sequence: e.sequence,
              label: '担当者の測定報告', text: [input.reason, input.measurement + ' ' + input.observed_sha256,
                'boot ' + input.boot_id + ' / 試行 ' + input.attempt_id,
                '元の相談 ' + input.consult_operation_id].join('\n'), operation_id: p.operation_id});
            break;
          }
          if (r.kind === 'executed' && r.stop) {
            fact(e, 'stop', '止める依頼を記録した: ' + what + '（' + (STOP_REASON[r.stop.requested_by] || '理由の記録あり') + '）', id);
            fact(e, 'stop', r.stop.confirmation === 'stopped' ? '止まったことを確認した: ' + what + (r.stop.stop_ms != null ? '（' + (Number(r.stop.stop_ms) / 1000).toFixed(1) + '秒）' : '') : '止まったと確認できない: ' + what, Object.assign({ tone: r.stop.confirmation === 'stopped' ? '' : 'red' }, id));
          }
          // The owner's settling of an unknown result is the owner's record,
          // never the operation's own end.
          const label = r.kind === 'resolved' ? 'あなたが結果を記録した: ' + what + '（' + (OP_STATE[p.outcome] || '') + '・' + ({ none: '作用なし', partial: '一部だけ作用', committed: '作用あり' }[p.effect] || '作用の記録あり') + '）'
            : p.outcome === 'unknown' ? '結果不明: ' + what
            : r.kind === 'saved' ? '保存した: 版' + r.revision
            : p.outcome === 'expired' ? '期限切れ: ' + what + (r.kind === 'closed' ? '（' + closedWord(r.reason) + '）' : '')
            : r.kind === 'closed' ? '始めずに閉じた: ' + what + '（' + closedWord(r.reason) + '）'
            : p.outcome === 'cancelled' ? '止まった: ' + what
            : p.outcome === 'failed' ? '失敗: ' + what
            : r.kind === 'executed' ? 'テストの実行が終わった: ' + runWord(r)
            : r.kind === 'validated' ? '検証を終えた: ' + verificationText(r)
            : r.kind === 'handed_off' ? '書き込み担当を渡した: ' + nameOf(r.to_subject)
            : r.kind === 'left' ? '退出した: ' + nameOf(a.subject_id)
            : '終わった: ' + what;
          const cat = r.kind === 'saved' || r.kind === 'validated' || r.kind === 'handed_off' || r.kind === 'resolved' ? 'change' : r.kind === 'closed' || p.outcome === 'expired' ? 'refuse' : p.outcome === 'cancelled' || r.kind === 'left' ? 'stop' : 'other';
          fact(e, cat, label, Object.assign({ tone: r.kind === 'resolved' ? '' : p.outcome === 'unknown' || p.outcome === 'failed' ? 'red' : '', codes }, id));
          if (p.reclaim === 'failed') fact(e, 'stop', '後片付けができなかった: ' + what, Object.assign({ tone: 'orange' }, id));
          break;
        }
        case 'resident_candidate_fixed': fact(e, 'change', '検証に出した: ' + fixLabel(ext, p), { codes: [p.fix_id] }); break;
        case 'approval_requested':
          if (p.review && p.review.work_kind === 'external_resident') fact(e, 'change', 'レビューに出した: ' + fixLabel(ext, p.review), { codes: [p.review.fix_id] });
          break;
        case 'resident_review_withdrawn': fact(e, 'stop', 'レビューを取り下げた'); break;
        case 'approval_granted': fact(e, 'change', 'あなたが承認した' + (p.approval && p.approval.owner_presence ? '（パスキー）' : ''), { tone: 'green' }); break;
        case 'resident_verification_finished':
          fact(e, 'change', '検証の結果: ' + verificationText(p), { attempt: attempt(p.fix_id, bootRuns.get(p.fix_id)), tone: p.passed ? 'green' : verificationPending(p.outcome) ? '' : 'red', codes: [p.outcome] });
          bootRuns.delete(p.fix_id);
          break;
        case 'resident_boot_check_progressed':
          if (p.stage === 'started') bootRuns.set(p.fix_id, p.run);
          if (p.stage === 'stopped') bootRuns.delete(p.fix_id);
          fact(e, p.stage === 'stop_requested' || p.stage === 'stopped' ? 'stop' : 'change', BOOT_STAGE_FACT[p.stage] ? BOOT_STAGE_FACT[p.stage] + (p.stage === 'stopped' ? '（' + bootStopWord(p.reason) + '）' : '') : '隔離の外での検査: 段の記録あり', { attempt: attempt(p.fix_id, p.run), codes: [p.fix_id, p.reason] });
          break;
        case 'resident_handoff_progressed': fact(e, 'change', '引き継ぎ: ' + (HANDOFF_STAGE[p.stage] || { label: '段の記録あり' }).label, { codes: [p.stage] }); break;
        default: break;
      }
    }
    return out;
  }
  // The candidate as the record states it: its saved revision, whether a
  // write is open (accepted or started, not yet saved), the operations whose
  // result is unknown (they block writes, runs, verification and handoffs),
  // and the fixed candidates with their verification. A fixed candidate's
  // badge is current only while the head is still its revision.
  function candidateOf(task) {
    const ext = (task && task.external) || {};
    const rev = ext.workspace_revision || 0;
    const openWrite = (ext.operations || []).find(o => o.operation === 'write' && (o.state === 'accepted' || o.state === 'started'));
    const blocked = (ext.blocked_by_unknown || []).map(id => {
      const o = (ext.operations || []).find(x => x.operation_id === id) || {};
      return { operation_id: id, operation: o.operation || null, label: (OPERATION_LABEL[o.operation] || o.operation || '操作') + 'の結果が不明',
        resolvable: !!(task && !TERMINAL.has(task.state)) };
    });
    const busy = (ext.operations || []).some(o => o.state === 'accepted' || o.state === 'started') || !!(ext.handoff && !['activated', 'aborted'].includes(ext.handoff.stage));
    const reviewable = !!task && task.state === 'ready' && !task.cancel_requested && ext.expired !== true && !blocked.length && !busy;
    return {
      revision: rev, head: ext.candidate_head || null,
      savedLabel: rev ? '保存済み: 版 ' + rev : '変更なし（base のまま）',
      unsaved: openWrite ? { operation_id: openWrite.operation_id, label: '保存されていない書き込みがあります（' + (openWrite.state === 'started' ? '書き込み中' : '受付済み') + '）' } : null,
      blocked, blockedText: blocked.length ? '結果が分からない操作があるため、書き込み・実行・検証・引き継ぎを受け付けていません。実際の状態を確かめてから、あなたが結果を記録できます。' : null,
      fixed: (ext.fixed || []).map(f => {
        const current = f.workspace_revision === rev;
        const passed = !!(f.verification && f.verification.passed === true);
        const boot = bootCheckOf(task, f);
        return { fix_id: f.fix_id, revision: f.workspace_revision, label: fixLabel(ext, f), outcome: boot.open ? null : f.verification ? f.verification.outcome : null, passed, boot,
          failureReport: !boot.open && !passed && f.failure_report ? f.failure_report.name : null,
          canBoot: boot.due && current && !boot.anyOpen && !!task && task.state === 'ready' && !task.cancel_requested && ext.expired !== true,
          verification: boot.open ? boot.text : f.verification ? verificationText(f.verification) + (boot.text ? '。' + boot.text : '') : '検証中',
          tone: !f.verification || boot.open ? '' : passed ? 'green' : verificationPending(f.verification.outcome) ? 'amber' : 'red',
          current, note: current ? null : 'この結果は版 ' + f.workspace_revision + ' のもの（現在の版ではない）',
          canReview: passed && current && reviewable && !boot.anyOpen };
      }),
      lastExecute: lastExecuteOf(task),
    };
  }
  // The run outside the isolation the owner allows with a passkey: only for
  // a fix whose every check the server runs on its own passed. Where it
  // stands, in words; a run that ended without a result says why, and the
  // fix keeps the result it had.
  const verificationPending = outcome => ['cancelled_generation_end', 'boot_check_remaining', 'boot_inconclusive'].includes(outcome);
  const BOOT_STAGE_FACT = { granted: '隔離の外での検査を許可した（パスキー）', started: '隔離の外での検査を始めた', stop_requested: '隔離の外での検査を止めるよう頼んだ', stopped: '隔離の外での検査が、結果なしで終わった' };
  const BOOT_STOP_REASON = { owner_stopped: 'あなたが止めた', server_restarted: 'サーバーが起動し直した', server_stopped: 'サーバーが終わった', task_ended: '作業が終わった', boot_check_vm_busy: 'このMacの仮想マシンが、ほかの作業で使用中だった', timed_out: '時間切れ',
    supervisor_cleanup_unknown: '動かしたものが止まったか確かめられなかった', fixed_candidate_diff_changed: '検証した候補と差分が一致しなかった', candidate_unreadable: '候補を読めなかった' };
  const bootStopWord = code => BOOT_STOP_REASON[code] || '理由の記録あり';
  const bootOpen = x => !!x.boot_check && ['granted', 'started', 'stop_requested'].includes(x.boot_check.stage);
  function bootCheckOf(task, f) {
    const check = f.boot_check || null, v = f.verification || null;
    const due = !bootOpen(f) && !!v && (v.outcome === 'boot_check_remaining' || (['failed', 'boot_inconclusive'].includes(v.outcome) && !!check));
    let reason = null;
    for (const e of (task && task.events) || []) { const p = e.payload || {}; if (check && p.type === 'resident_boot_check_progressed' && p.fix_id === f.fix_id && p.run === check.run && p.stage === 'stopped') reason = p.reason; }
    const text = !check ? null : { granted: '隔離の外での検査を待っています', started: '隔離の外で検査しています（OSの起動を含みます）', stop_requested: '隔離の外での検査を止めています', stopped: '前の回は、結果なしで終わりました（' + bootStopWord(reason) + '）' }[check.stage] || null;
    return { open: bootOpen(f), anyOpen: ((task && task.external && task.external.fixed) || []).some(bootOpen), due, stage: check ? check.stage : null, run: check ? check.run : 0, text, canStop: bootOpen(f) && check.stage !== 'stop_requested' };
  }
  // The owner can run or review a fix other than the last one submitted
  // for this revision. Never use a sibling fix's verdict for that review.
  function currentFix(task) {
    const ext = (task && task.external) || {};
    const current = (ext.fixed || []).filter(f => f.workspace_revision === ext.workspace_revision);
    const review = task && ['awaiting_approval', 'applying', 'completed'].includes(task.state) && lastReview(task);
    if (review) {
      if (review.work_kind !== 'external_resident' || !review.fix_id || !review.verification_id) return null;
      return current.find(f => f.fix_id === review.fix_id && f.verification_id === review.verification_id && f.workspace_revision === review.workspace_revision);
    }
    return current.find(bootOpen) || current.pop();
  }
  // The run_boot_check binding the server recomputes: exactly the diff the
  // owner read, on the base commit, and which run of the check it is.
  function bootCheckBinding(task, fixId) {
    const f = (((task && task.external) || {}).fixed || []).find(x => x.fix_id === fixId);
    if (!f) return null;
    return { task_id: task.task_id, fix_id: f.fix_id, verification_id: f.verification_id, diff_sha256: f.diff_sha256,
      source_commit: task.request.source.commit, run: f.boot_check ? f.boot_check.run + 1 : 1 };
  }
  // The recorded diff of a fixed candidate, which the owner reads before
  // allowing that run: its last verification's own artifact, and only while
  // it is the diff the binding names.
  function fixedDiffOf(task, fixId) {
    const f = (((task && task.external) || {}).fixed || []).find(x => x.fix_id === fixId);
    let found = null;
    for (const e of (task && task.events) || []) {
      const p = e.payload || {};
      if (p.type !== 'resident_verification_finished' || p.fix_id !== fixId) continue;
      found = (p.evidence_refs || []).find(r => r && typeof r.name === 'string' && r.name.endsWith('-proposal.diff')) || found;
    }
    return f && found && found.sha256 === f.diff_sha256 ? { name: found.name, sha256: found.sha256 } : null;
  }
  // The last run of an execute as the record ends it (runbook 06A step 6:
  // the owner checks the execute and the verification results), with the
  // revision it ran and whether that is the candidate last fixed for
  // verification, or null.
  function lastExecuteOf(task) {
    const accepted = new Map();
    let last = null;
    for (const e of (task && task.events) || []) {
      const p = e.payload || {};
      if (p.type === 'resident_operation_accepted' && p.operation === 'execute') accepted.set(p.operation_id, p);
      if (p.type === 'resident_operation_finished' && accepted.has(p.operation_id)) last = { sequence: e.sequence, p };
    }
    if (!last) return null;
    const r = last.p.result || {};
    const fixedList = ((task && task.external) || {}).fixed || [];
    const fixed = fixedList.length ? fixedList[fixedList.length - 1] : null;
    const revision = r.kind === 'executed' && Number.isInteger(r.workspace_revision) ? r.workspace_revision : null;
    const sameAsFixed = revision == null || !fixed ? null : fixed.workspace_revision === revision;
    const where = revision == null ? ''
      : '（版' + revision + (!fixed ? '。検証に出した候補はまだありません' : sameAsFixed ? '。検証に出した候補と同じ版' : '。検証に出した候補は版' + fixed.workspace_revision) + '）';
    const text = last.p.outcome === 'unknown' ? '結果不明'
      : r.kind === 'executed'
        ? (r.stop ? (r.stop.confirmation === 'stopped' ? '止まった' : '止まったと確認できない') + '（' + (STOP_REASON[r.stop.requested_by] || '理由の記録あり') + '）' : runWord(r))
        : r.kind === 'closed' ? '始めずに閉じた' : r.kind === 'resolved' ? 'あなたが確かめて記録した' : OP_STATE[last.p.outcome] || '終わった';
    return { operation_id: last.p.operation_id, sequence: last.sequence, outcome: last.p.outcome,
      revision, fixedId: fixed ? fixed.fix_id : null, sameAsFixed, result: r.kind === 'executed' && r.stop && last.p.outcome !== 'unknown' ? '止まった' : text.replace(/（.*/, ''),
      text: '最後のテスト実行: ' + text + where, tone: last.p.outcome === 'succeeded' && r.exit_code === 0 ? 'green' : last.p.outcome === 'unknown' ? 'red' : '' };
  }
  // What a v4 Task shows where a v2 Task shows its steps (the hero's figures
  // and the side panel, #449 diagnostic): the saved candidate, the last
  // execute, the candidate fixed for verification at the current revision
  // with its result, and the review diff that fix's verification recorded.
  // Each fact has its words, its short value and its mark (`st`: ok, run,
  // warn, bad or no). From the record only; null for any other Task.
  function residentFacts(task) {
    if (!isResidentTask(task)) return null;
    const cand = candidateOf(task);
    const active = currentFix(task);
    const fix = active && cand.fixed.find(f => f.fix_id === active.fix_id);
    let reviewDiff = null;
    if (fix) {
      for (const e of task.events || []) {
        const p = e.payload || {};
        if (p.type !== 'resident_verification_finished' || p.fix_id !== fix.fix_id) continue;
        const ref = (p.evidence_refs || []).find(r => r && typeof r.name === 'string' && r.name.endsWith('-review.diff'));
        reviewDiff = ref ? { name: ref.name, sha256: typeof ref.sha256 === 'string' ? ref.sha256 : null } : null;
      }
    }
    const run = cand.lastExecute;
    const verdict = !fix ? null : fix.passed ? '合格' : fix.boot.open ? '隔離の外で検査中' : !fix.outcome ? '検証中' : fix.outcome === 'cancelled_generation_end' ? '未完了' : fix.outcome === 'boot_check_remaining' ? '残りの検査待ち' : fix.outcome === 'boot_inconclusive' ? '起動未確認' : '不合格';
    return {
      revision: cand.revision,
      candidate: { value: cand.revision ? '版 ' + cand.revision : 'base のまま', text: cand.savedLabel, st: cand.revision ? 'ok' : 'no' },
      execute: run
        ? { value: run.result + (run.revision != null ? '（版 ' + run.revision + '）' : ''), text: run.text, sequence: run.sequence,
          st: run.tone === 'green' ? 'ok' : run.tone === 'red' ? 'bad' : 'warn' }
        : { value: '未実行', text: '外部AIが個別に実行したテストの記録はありません。候補の検証結果は別に表示します。', sequence: null, st: 'no' },
      verification: fix
        ? { value: verdict + '（版 ' + fix.revision + '）', text: fix.label + ' · ' + fix.verification, fixId: fix.fix_id, revision: fix.revision,
          st: fix.passed ? 'ok' : !fix.outcome ? 'run' : verificationPending(fix.outcome) ? 'warn' : 'bad' }
        : { value: '未検証', fixId: null, revision: null, st: 'no',
          text: cand.fixed.length ? '現在の版（' + (cand.revision ? '版 ' + cand.revision : 'base') + '）を検証に出した候補はありません。' : '検証に出した候補はまだありません。' },
      reviewDiff,
    };
  }
  // A verification's result in words: a stop by the generation's end is
  // not a failure (it runs again), a changed evaluator never passes (A25),
  // and what is left for a run outside the isolation (the OS booted, a check
  // the isolation refuses) has not passed, nor failed a check.
  function failureLines(report) {
    if (!report || report.schema !== 'kagiroi.task.cycle_failure.v1' || report.role !== 'diagnostic_fallback'
        || report.acceptance_eligible !== false || report.release_proof !== false || !Array.isArray(report.failed_gates)) return [];
    const lines = [];
    if (report.target_reason === 'PERSISTENT_TARGET_ARTIFACT_STREAM_WINDOW_FAILED') {
      lines.push('OSが起動時に送る記録を確認できませんでした。', report.target_reason);
    } else if (report.target_reason) lines.push('OSの起動確認 · ' + report.target_reason);
    for (const gate of report.failed_gates) {
      lines.push([gate.gate_id, gate.reason].filter(Boolean).join(' · '));
      for (const name of gate.failed_tests || []) lines.push('失敗したテスト · ' + name);
    }
    if (!lines.length && report.reason) lines.push(report.reason);
    return lines;
  }
  const VERIFICATION_TEXT = { completed: '合格', failed: '不合格', cancelled: '取消', unknown: '結果不明',
    evaluator_changed: '不合格（検証の材料そのものが変わっています）', boot_inconclusive: '未判定（OSの起動を確認できず、変更の動作を検査できませんでした）', boot_check_remaining: 'まだ合格ではありません（隔離の中で走る検査はすべて合格。残りは、OSの起動など隔離の外で走らせる検査です）', cancelled_generation_end: '未完了（起動の終わりで止まりました。次の起動で同じ検証をやり直します）' };
  const verificationText = v => (v.passed === true ? '合格' : VERIFICATION_TEXT[v.outcome] || '不合格');
  // The record's last review request of a v4 Task (`approval_requested`).
  function lastReview(task) {
    let review = null;
    for (const e of (task && task.events) || []) if (e.payload && e.payload.type === 'approval_requested') review = e.payload.review || null;
    return review;
  }
  // The diff the approval names: the last review's own artifact, as the
  // server reads it (a v2 review's is review.diff).
  function reviewDiffName(task) {
    const r = lastReview(task);
    return (r && r.review_diff && typeof r.review_diff.name === 'string' && r.review_diff.name) || 'review.diff';
  }
  // The open review of a v4 Task while it awaits the owner's approval: its
  // fixed candidate, what it changed, its verification and the diff the
  // approval names. Approving takes the owner's passkey (contract 8).
  function reviewOf(task) {
    if (!isResidentTask(task) || task.state !== 'awaiting_approval') return null;
    const r = lastReview(task);
    if (!r || r.work_kind !== 'external_resident') return null;
    return { fixId: r.fix_id, revision: r.workspace_revision, label: fixLabel(task.external, r), verificationId: r.verification_id,
      changedPaths: Array.isArray(r.changed_paths) ? r.changed_paths : [], reviewDiff: r.review_diff || null,
      verifiedTree: r.verified_git_tree || null, evaluatorTouched: r.evaluator_inputs_touched === true,
      canWithdraw: !task.cancel_requested, canApprove: !task.cancel_requested };
  }
  // The handoff of the writer role (contract 11): where it stands, what it
  // waits for, and whether the owner may still abort it.
  const HANDOFF_STAGE = {
    closing: { label: '新しい操作を止めました', waiting: '前の担当の受付済みの操作を閉じ、動いている処理が止まるのを待っています。止まったと確かめられないまま期限を過ぎると、引き継がずに終わります。' },
    old_writer_stopped: { label: '前の担当の終了を確認しました', waiting: '候補・検証・未解決の事柄を記録しています。' },
    candidate_fixed: { label: '候補を残しました', waiting: '新しい担当を書き込み担当にしています。' },
    activated: { label: '担当を替えました', waiting: null },
    aborted: { label: '中止しました', waiting: '前の担当の書き込み担当も外れます。そのあとの書き込み担当は、あなたが パスキー で改めて決めます。' },
  };
  function handoffOf(task) {
    const ext = (task && task.external) || {};
    const h = ext.handoff;
    if (!h) return null;
    const names = new Map((ext.residents || []).map(r => [r.subject_id, r.display_name]));
    const stage = HANDOFF_STAGE[h.stage] || { label: String(h.stage), waiting: null };
    const final = h.stage === 'activated' || h.stage === 'aborted';
    return { id: h.handoff_id, stage: h.stage, label: stage.label, waiting: stage.waiting, final,
      from: names.get(h.from_subject) || h.from_subject, to: names.get(h.to_subject) || h.to_subject,
      canAbort: !final && !!task && !TERMINAL.has(task.state) };
  }
  // The owner settles an unknown result after checking the real state
  // (contract 7.3): what happened and what it changed, never unknown; a
  // write never becomes committed this way (only a saved one is).
  const RESOLVE_OUTCOMES = Object.freeze([{ id: 'succeeded', label: '成功していた' }, { id: 'failed', label: '失敗していた' },
    { id: 'cancelled', label: '止まっていた' }, { id: 'expired', label: '期限切れだった' }]);
  const RESOLVE_EFFECTS = Object.freeze([{ id: 'none', label: '作用はなかった' }, { id: 'partial', label: '一部だけ作用した' }, { id: 'committed', label: '作用した' }]);
  function resolutionRequest(blocked, form) {
    const f = form || {};
    if (f.checked !== true) return { error: { field: 'checked', text: '先に3つの確認をしてください。確かめた内容だけを記録します。' } };
    if (!RESOLVE_OUTCOMES.some(o => o.id === f.outcome)) return { error: { field: 'outcome', text: '何が起きていたかを選んでください。' } };
    if (!RESOLVE_EFFECTS.some(o => o.id === f.effect)) return { error: { field: 'effect', text: '候補への作用を選んでください。' } };
    if (blocked && blocked.operation === 'write' && f.effect === 'committed') return { error: { field: 'effect', text: '書き込みは、この方法では「作用した」にできません（保存されたのは記録に残った書き込みだけです）。' } };
    return { body: { outcome: f.outcome, effect: f.effect } };
  }
  // A v4 Task's state in the list and the header, from its recorded status:
  // `ready` there means the residents' Task is open, not a run waiting.
  const RESIDENT_STATUS = {
    awaiting_input: { label: '外部AIの操作待ち', tone: '', icon: 'clock', group: 'queued', title: '外部AIの操作を待っています', text: 'この作業で許可された操作だけを受け付けます。許可証・変更・記録は「外部AI」タブにあります。' },
    operating: { label: '操作を受け付けています', tone: 'blue', icon: 'activity', group: 'running', title: '外部AIの操作があります', text: '受付・開始・保存・停止は「外部AI」タブの記録で確かめられます。' },
    verifying: { label: '候補を検証中', tone: 'blue', icon: 'flask', group: 'running', title: '候補を検証しています', text: '検証の結果は記録から表示します。' },
    awaiting_review: { label: 'レビュー待ち', tone: 'violet', icon: 'eye', group: 'review', title: 'あなたの確認を待っています', text: '検証に合格した変更があります。差分を読んでから決めます。' },
    awaiting_handoff: { label: '交代中', tone: 'amber', icon: 'clock', group: 'running', title: '書き込み担当を交代しています', text: '前の担当が止まったと確認できるまで、次の担当には渡しません。' },
    closed: { label: '受付終了', tone: '', icon: 'lock', group: 'queued', title: '新しい操作の受付を終えました', text: '期限切れなどで、新しい操作を受け付けていません。' },
  };
  function residentState(task) {
    const ext = (task && task.external) || {};
    const s = RESIDENT_STATUS[ext.status] || { label: String(ext.status), tone: 'orange', icon: 'info', group: 'attention', title: '外部AIの作業', text: 'この状態を、この画面は知りません。記録を確かめてください。' };
    if ((ext.blocked_by_unknown || []).length) {
      return Object.assign({}, s, { label: '結果不明で停止', tone: 'red', icon: 'alert', group: 'attention', title: '結果が分からない操作があります',
        text: '成功とも失敗とも扱いません。書き込み・実行・検証・引き継ぎを止めています。「結果不明」で確かめてください。' });
    }
    return Object.assign({}, s);
  }
  // Who acted (A35), from the record only: the test client (provider
  // local_test) or the external AI itself. A delegation to a local AI is told
  // apart only once a record says so (no record does yet); the reachability
  // check (00A) runs outside Kagiroi and never becomes a Task's work. None of
  // these successes reads as another's.
  // The provider is the owner's choice at admission and Kagiroi verifies
  // none: only a record that says it was verified reads as the real AI's own
  // operation; any other is an external AI whose provider is unverified.
  const EXECUTOR = Object.freeze({
    local_test: Object.freeze({ id: 'local_test', label: '模擬クライアント' }),
    direct: Object.freeze({ id: 'direct', label: '実AIの直接操作' }),
    unverified: Object.freeze({ id: 'unverified', label: '外部AI（提供元未確認）' }),
  });
  const residentExecutor = entry => (!entry ? EXECUTOR.unverified : entry.provider === LOCAL_TEST_PROVIDER ? EXECUTOR.local_test
    : entry.provider_verified === true ? EXECUTOR.direct : EXECUTOR.unverified);
  const SCOPE_NOTE = '提供元はKagiroiが確かめていないため、確認の記録がない外部AIは「外部AI（提供元未確認）」と示します。ローカルAIへの委任は、記録がそう示すときだけ分けて示します。到達確認（00A）はKagiroiの外の試験用の受け口で行うもので、ここに作業や成功として示しません。';
  // The scope labels of a v4 Task: this implementation runs on the Mac only;
  // the test client and unverified providers are told apart from the real AI.
  function residentScope(task) {
    const kinds = new Set(((task && task.external && task.external.residents) || []).map(r => residentExecutor(r).id));
    return [{ id: 'mac', label: 'Mac側のみ' }].concat(['local_test', 'direct', 'unverified'].filter(k => kinds.has(k)).map(k => EXECUTOR[k])).map(x => ({ id: x.id, label: x.label }));
  }
  // Characters that reorder text around them or read as nothing (the
  // entrance's rule for names), and control characters other than a tab:
  // in a resident's file they are shown as marks, never as themselves
  // (Trojan Source, #449 review). Text only; the page renders the marks.
  // Blank letters, line and paragraph separators and variation selectors
  // too; the one that makes an emoji of the character before it is plain.
  const HIDDEN_CHAR = /[\u0000-\u0008\u000b-\u001f\u007f-\u009f\u00ad\u061c\u115f\u1160\u180e\u200b-\u200f\u2028-\u202e\u2060-\u2064\u2066-\u206f\u2800\u3164\ufe00-\ufe0e\ufeff\uffa0\ufff9-\ufffb\u{e0000}-\u{e007f}\u{e0100}-\u{e01ef}]|(?<!\p{Extended_Pictographic})(?!\ufe0f\u20e3)\ufe0f/gu;
  const codeOf = ch => 'U+' + ch.codePointAt(0).toString(16).toUpperCase().padStart(4, '0');
  // A line as plain text and marks ({mark: 'U+202E'}), or null when it has none.
  function hiddenMarks(text) {
    const s = String(text == null ? '' : text);
    HIDDEN_CHAR.lastIndex = 0;
    if (!HIDDEN_CHAR.test(s)) return null;
    const out = [];
    let last = 0, m;
    HIDDEN_CHAR.lastIndex = 0;
    while ((m = HIDDEN_CHAR.exec(s))) {
      if (m.index > last) out.push(s.slice(last, m.index));
      out.push({ mark: codeOf(m[0]) });
      last = HIDDEN_CHAR.lastIndex;
    }
    if (last < s.length) out.push(s.slice(last));
    return out;
  }
  const hiddenCount = text => (hiddenMarks(text) || []).filter(x => typeof x !== 'string').length;
  const hiddenWarning = n => (n ? 'このファイルには、見えない文字・表示の向きを変える文字が ' + n + ' 個あります（⟨U+202E⟩ のように示しています）。読み違いに注意してください。' : null);
  // What a diff section says of its file beside its lines: made, deleted, its
  // mode or name changed. An empty file has nothing else to show.
  function diffFacts(meta) {
    const of = head => { const line = (meta || []).find(x => x.startsWith(head)); return line == null ? null : line.slice(head.length); };
    const made = of('new file mode '), gone = of('deleted file mode '), mode = [of('old mode '), of('new mode ')], from = of('rename from ') ?? of('copy from ');
    return [made != null ? '新しいファイルです' + (made === '100755' ? '（実行できます）' : '') : null, gone != null ? 'ファイルを消します' : null,
      mode[0] != null || mode[1] != null ? '権限が ' + mode[0] + ' から ' + mode[1] + ' に変わります' : null, from != null ? '元の名前は ' + from + ' です' : null].filter(Boolean);
  }
  // The path of a diff section header the server wrote for one of `paths`
  // (`diff --git a/P b/P`, compared whole), or null: a path with spaces is
  // never split at the wrong place (#449 review).
  function diffHeaderPath(line, paths) {
    for (const p of paths || []) if (line === 'diff --git a/' + p + ' b/' + p) return p;
    return null;
  }
  // The owner's presence panel (#445/#449): registered or not, required for
  // every approval or not, the reflection holds with their recorded values,
  // and why registration is closed when the server said so.
  const PRESENCE_CLOSED_REASON = {
    loopback_ipv6_port_held_by_another_process: '別のプロセスが、このポートの [::1] を使っています',
    localhost_resolves_to_an_address_this_server_does_not_hold: 'localhost が、このサーバーの待ち受けていない住所にも向いています（/etc/hosts を確かめてください）',
    localhost_unresolved: 'localhost を引けません',
  };
  function presencePanel(status, tasks) {
    const s = status || {};
    const holds = (tasks || []).filter(t => t && t.reflection_hold).map(t => ({ task_id: t.task_id, reason: t.reflection_hold.reason, approval: t.reflection_hold.approval || null }));
    return {
      registered: (s.credentials || []).length,
      required: s.required_for_all_approvals === true,
      requiredLabel: s.required_for_all_approvals === true ? 'すべての承認で必須' : '必須にしていない（起動オプションで外している）',
      closed: s.registration_closed ? { code: s.registration_closed, text: PRESENCE_CLOSED_REASON[s.registration_closed] || s.registration_closed } : null,
      holds,
    };
  }

  // ---- External AI on the owner's screens (許可証と灯り). One permit is one
  // AI on one 作業 (v4 Task). Everything here is a projection of the Task
  // record, the server's roster (GET /owner/roster) and /context; a state
  // without its source reads 分かりません, never as the state before it. The
  // server decides; nothing here grants anything, and a presence binding is
  // never built here: it comes from the server and goes back as it is.
  //
  // Time left as the countdowns show it: m:ss, or hours and minutes.
  function timeLeft(ms) {
    const s = Math.ceil(Number(ms) / 1000);
    if (!Number.isFinite(s) || s <= 0) return '0:00';
    const hours = Math.floor(s / 3600), minutes = Math.floor((s % 3600) / 60);
    return hours ? hours + '時間' + String(minutes).padStart(2, '0') + '分' : minutes + ':' + String(s % 60).padStart(2, '0');
  }
  const two = n => String(n).padStart(2, '0');
  // The Mac's own clock, hours and minutes; a date too when it is another day.
  function clockOf(ms) { const d = new Date(Number(ms)); return Number.isNaN(d.getTime()) ? '—' : two(d.getHours()) + ':' + two(d.getMinutes()); }
  function whenOf(ms, now) {
    const d = new Date(Number(ms)), n = new Date(Number(now));
    if (Number.isNaN(d.getTime())) return '—';
    return d.toDateString() === n.toDateString() ? clockOf(ms) : (d.getMonth() + 1) + '月' + d.getDate() + '日 ' + clockOf(ms);
  }
  const minutesLeft = ms => Math.max(0, Math.floor(Number(ms) / 60000));
  const agoOf = ms => (ms < 1000 ? 'いま' : ms < 60000 ? Math.floor(ms / 1000) + '秒前' : ms < 3600000 ? Math.floor(ms / 60000) + '分前' : Math.floor(ms / 3600000) + '時間前');

  // 印: four characters and a 5x5 mirrored figure from the first 16 bits of
  // the server-made random subject ID. A mark to tell permits apart, never a
  // proof of who the other side is. Bits 15..1 fill three columns row by row,
  // and the left three columns are mirrored onto the right two; an empty
  // figure gets its centre dot. The Mac and Dawn draw the same one.
  function tagOf(subject) {
    const m = /^subj-([0-9a-f]{4})/.exec(String(subject || ''));
    return m ? m[1].toUpperCase() : null;
  }
  function stampDots(tag) {
    const n = /^[0-9A-Fa-f]{4}$/.test(String(tag)) ? parseInt(tag, 16) : 0;
    const rows = [];
    for (let r = 0; r < 5; r++) {
      const half = [0, 1, 2].map(c => ((n >> (15 - (r * 3 + c))) & 1) === 1);
      rows.push([half[0], half[1], half[2], half[1], half[0]]);
    }
    if (!rows.some(row => row.some(Boolean))) rows[2][2] = true;
    return rows;
  }

  // The providers an owner may name. Kagiroi verifies none of them.
  const RESIDENT_PROVIDERS = Object.freeze([
    Object.freeze({ id: 'openai_dots', label: 'OpenAI dots' }), Object.freeze({ id: 'meta_muse', label: 'Meta Muse' }),
    Object.freeze({ id: 'mac_muse', label: 'このMacのMuse', macClient: true }),
    Object.freeze({ id: 'mac_claude_code', label: 'このMacのClaude Code', macClient: true }),
    Object.freeze({ id: 'mac_codex', label: 'このMacのCodex', macClient: true }),
    Object.freeze({ id: 'local_test', label: '模擬クライアント' }), Object.freeze({ id: 'other', label: 'その他' }),
  ]);
  const providerName = id => (RESIDENT_PROVIDERS.find(p => p.id === id) || { label: String(id || '不明') }).label;
  // A direct application has no OAuth return. Only a loopback return
  // offers the owner's local client labels (enforced by the server).
  const loopbackHost = host => /^(127(\.\d{1,3}){3}|([^/]+\.)?localhost|\[?::1\]?)(:\d+)?$/i.test(String(host || ''));
  function providersFor(row) {
    if (!row) return [];
    const local = row.via === 'oauth' && loopbackHost(row.redirectHost);
    const remote = row.via === 'oauth' && row.redirectHost && !local;
    return RESIDENT_PROVIDERS.filter(p => p.macClient ? local
      : remote ? p.id !== LOCAL_TEST_PROVIDER : p.id === LOCAL_TEST_PROVIDER || p.id === 'other');
  }
  // The entrance's rule for a name a person reads: the runtime's label rule
  // (not blank, at most 128 bytes, no control character), no surrounding
  // space and nothing that reorders text or reads as nothing.
  const INVISIBLE = /[­؜᠎​-‏‪-‮⁠-⁤⁦-⁯﻿￹-￻]|\udb40[\udc00-\udc7f]/;
  const utf8Bytes = text => Array.from(text).reduce((n, ch) => { const c = ch.codePointAt(0); return n + (c < 0x80 ? 1 : c < 0x800 ? 2 : c < 0x10000 ? 3 : 4); }, 0);
  function admissionApproval(form) {
    const f = form || {};
    const name = String(f.displayName == null ? '' : f.displayName).trim();
    if (!name) return { error: { field: 'displayName', text: '名前を書いてください。' } };
    if (utf8Bytes(name) > 128) return { error: { field: 'displayName', text: '名前が長すぎます（128バイトまで、日本語ならおよそ42文字）。' } };
    if (/[\u0000-\u001f\u007f-\u009f]/.test(name) || INVISIBLE.test(name)) return { error: { field: 'displayName', text: '名前に、制御文字や向きを変える文字、幅のない文字は使えません。' } };
    const provider = RESIDENT_PROVIDERS.find(p => p.id === f.provider);
    if (!provider) return { error: { field: 'provider', text: '提供元を選んでください。Kagiroiは提供元を確かめず、未確認として記録します。' } };
    return { body: { display_name: name, provider: provider.id } };
  }
  // Equal names after NFKC, case and space folding are not told apart by eye.
  const foldName = name => String(name == null ? '' : name).normalize('NFKC').toLowerCase().replace(/[\s　]+/g, '');
  function nameClash(name, permits) {
    const key = foldName(name);
    const hit = key && (permits || []).find(p => p && !p.ended && foldName(p.name) === key);
    return hit ? { tag: hit.tag, text: 'この名前は、印 ' + (hit.tag || '—') + ' の許可証で使っています。見分けられる名前にしてください。' } : null;
  }

  // ---- The server's lifetime (#446, contract 10): its end, the residents'
  // remaining requests and whether it is closing. Nothing restarts it.
  const GENERATION_CLOSING_MS = 65000;
  const GENERATION_MIN_REQUESTS = 16;
  const START_MIN_MS = 600000;
  const START_MIN_REQUESTS = 200;
  function serverGeneration(view, now) {
    if (!view || typeof view.generation_id !== 'string') return null;
    const endsAt = Number(view.ends_at_unix_ms);
    const left = Number.isFinite(endsAt) ? Math.max(0, endsAt - now) : 0;
    const requests = view.requests_remaining == null ? NaN : Number(view.requests_remaining);
    const ended = left === 0;
    const closing = ended || view.closing === true || left < GENERATION_CLOSING_MS
      || (Number.isFinite(requests) && requests - 1 < GENERATION_MIN_REQUESTS);
    const m = /^gen-(\d+)-([0-9a-f]{16})$/.exec(view.generation_id);
    const state = ended ? 'ended' : closing ? 'closing' : left < START_MIN_MS ? 'late' : 'open';
    return {
      id: view.generation_id, short: m ? m[2].slice(0, 4).toUpperCase() : view.generation_id.slice(-4), startedAt: m ? Number(m[1]) : null,
      endsAt, leftMs: left, leftText: timeLeft(left), requests: Number.isFinite(requests) ? requests : null, state,
      label: { open: '受付中', late: '新しくつなぐのは次の起動で', closing: '新しい変更の受付を終えました', ended: '予定の時刻を過ぎました' }[state],
      strip: state === 'ended' ? '作業サーバー 予定の ' + clockOf(endsAt) + ' を過ぎました'
        : '作業サーバー あと' + (left < 60000 ? Math.ceil(left / 1000) + '秒' : minutesLeft(left) + '分'),
      text: state === 'open' ? null : state === 'late' ? 'あと' + minutesLeft(left) + '分です。新しくつなぐのは、次の起動で行ってください。'
        : state === 'closing' ? '新しい変更（書き込み・実行・発言など）は、もう受け付けません。次の起動で続けられます。待っている処理は失敗ではありません。'
        : '予定の ' + clockOf(endsAt) + ' を過ぎました。',
      tone: state === 'open' ? '' : 'amber',
    };
  }
  // Whether a connection may be started in this run: it takes about ten
  // minutes and a few hundred of the residents' requests.
  function startGate(view, now) {
    const g = serverGeneration(view, now);
    if (!g) return { open: false, reason: 'unknown', text: '作業サーバーの残り時間が分かりません。' };
    if (g.state === 'ended') return { open: false, reason: 'time', text: '予定の ' + clockOf(g.endsAt) + ' を過ぎました。サーバーを起動し直してください。' };
    if (g.leftMs < START_MIN_MS) return { open: false, reason: 'time', text: '残り' + minutesLeft(g.leftMs) + '分です。つなぐには10分ほどかかるので、先にサーバーを起動し直してください。' };
    if (g.requests != null && g.requests < START_MIN_REQUESTS) return { open: false, reason: 'requests', text: 'このサーバーが受けられる要求が、残り' + g.requests + '回です。つなぐ途中で足りなくなるので、先にサーバーを起動し直してください。' };
    if (g.state === 'closing') return { open: false, reason: 'closing', text: g.text };
    return { open: true, reason: null, text: null };
  }

  // ---- The entrance. What arrived at it in this run (counts and times only)
  // and how far it reaches. A tunnel, a relay and the other side are never
  // visible from here.
  const ACTIVITY = Object.freeze({
    description: '説明を読まれました', unauthorized_mcp: '鍵のない要求を断りました（つなぐ手順の一部です）', metadata: '許可の手順を読まれました',
    registered: '登録が届きました', registration_refused: '登録を断りました', authorize_opened: '許可の画面が開かれました',
    wrong_code: '違うコードが入力されました', limited: '混み合っていたため、あとにしてもらいました', token_issued: '鍵を渡しました',
    initialized: '相手が名乗りました（MCP）', first_call: 'はじめて連絡がありました',
  });
  const REFUSED_REASON = Object.freeze({ invalid_redirect_uri: '戻り先の形が使えないため', invalid_client_metadata: '登録の内容が使えないため', temporarily_unavailable: 'いまは受けられないため' });
  // How far one connection attempt has come, by the last stage that arrived.
  const REACHED = Object.freeze([['description', '説明まで'], ['metadata', '説明まで'], ['registered', '登録まで'], ['authorize_opened', '許可の画面まで'], ['token_issued', '鍵の受け取りまで'], ['first_call', '最初の連絡まで']]);
  function activityOf(roster, limit) {
    return ((roster && roster.activity) || []).filter(a => a && ACTIVITY[a.stage] && Number(a.count) > 0)
      .map(a => ({ stage: a.stage, count: Number(a.count), at: Number(a.last_unix_ms), firstAt: Number(a.first_unix_ms), viaRelay: a.via_relay_proof === true,
        host: a.stage === 'registered' && a.redirect_host ? String(a.redirect_host) : null,
        text: (a.stage === 'registration_refused' ? '登録を断りました（' + (REFUSED_REASON[a.reason] || '理由の記録あり') + '）' : ACTIVITY[a.stage])
          + (a.stage === 'registered' && a.redirect_host ? '（行き先 ' + a.redirect_host + '）' : '')
          + (a.stage === 'wrong_code' ? '（' + a.count + '回）' : a.stage === 'registration_refused' ? ' ' + a.count + '回' : '') + (a.via_relay_proof === true ? '・中継を通った要求' : '') }))
      .sort((a, b) => b.at - a.at).slice(0, limit || 8);
  }
  const arrived = (roster, stage, since) => ((roster && roster.activity) || []).some(a => a && a.stage === stage && Number(a.count) > 0 && (!since || Number(a.last_unix_ms) > since));
  function reachedStage(roster, since) {
    let last = null;
    for (const [stage, text] of REACHED) if (arrived(roster, stage, since)) last = { stage, text };
    return last;
  }
  function reachOf(roster, entrance, now) {
    const e = entrance || {}, r = (roster && roster.entrance) || {};
    if (e.available === false) return { id: 'unusable', open: false, label: '使えない', text: '外部AIの入口を使えません（' + (e.reason || '理由は分かりません') + '）。', mcpUrl: null, publicUrl: null };
    if (!e.listening && r.listening !== true) return { id: 'off', open: false, label: '入口なし', text: 'このサーバーは、外部AIの入口なしで動いています。', mcpUrl: null, publicUrl: null };
    const mcpUrl = r.mcp_url || e.mcp_url || null;
    const reach = (r.reach || e.reach) === 'declared_public' ? 'declared_public' : 'mac_only';
    const publicUrl = reach === 'declared_public' ? r.public_url || e.public_url || null : null;
    const listening = typeof e.listening === 'string' ? e.listening : null;
    const port = /:(\d+)$/.exec(String(listening || ''));
    const base = { mcpUrl, publicUrl, listening, port: port ? Number(port[1]) : null, reach };
    if (r.closed === true || e.closed === true) return Object.assign(base, { id: 'closed', open: false, label: '閉じている', text: '入口を閉じています。開くのは、次の起動です。' });
    const busy = ((roster && roster.activity) || []).find(a => a && a.stage === 'limited' && Number(a.last_unix_ms) > now - 60000);
    const relayed = ((roster && roster.activity) || []).filter(a => a && a.via_relay_proof === true && Number(a.count) > 0).sort((a, b) => b.last_unix_ms - a.last_unix_ms)[0] || null;
    const some = ((roster && roster.activity) || []).some(a => a && Number(a.count) > 0);
    if (busy) return Object.assign(base, { id: 'busy', open: true, label: '混み合っている', text: '混み合っています。1分ほどで続けられます。相手の誤りとは限りません。', relayedAt: relayed ? Number(relayed.last_unix_ms) : null });
    if (reach === 'mac_only') return Object.assign(base, { id: 'mac_only', open: true, label: 'このMacの中だけ', text: 'このMacの中だけで待ち受けています。', relayedAt: null });
    if (relayed) return Object.assign(base, { id: 'relayed', open: true, label: '中継を通った要求を受けた', text: '中継を通った要求を ' + clockOf(relayed.last_unix_ms) + ' に受けました（だれかは分かりません）。', relayedAt: Number(relayed.last_unix_ms) });
    return Object.assign(base, { id: 'declared', open: true, label: '公開の名前を名乗っている', relayedAt: null,
      text: (publicUrl || '公開の名前') + ' を名乗って待ち受けています。' + (some ? '中継を通った要求は、まだ届いていません。' : 'まだ何も届いていません。') });
  }

  // ---- Operations, grants and what they cannot do.
  // Both codes travel together to one local supervisor. Neither is a grant.
  function teamInvites(t, mode = 'mac') {
    const w = t && t.request && t.request.work, x = t && t.external;
    if (!x || !w || w.kind !== 'external_resident' || w.profile !== 'kagiroi_development_cycle' ||
        !Array.isArray(w.path_scope) || w.path_scope.length !== 1 || !Array.isArray(w.read_scope) ||
        w.read_scope.length !== 1 || w.path_scope[0] !== w.read_scope[0] || !safeRelativePath(w.path_scope[0]) ||
        x.writer || x.workspace_revision !== 0 || x.expired || x.handoff || t.cancel_requested || TERMINAL.has(t.state) ||
        (x.blocked_by_unknown || []).length || (x.residents || []).some(p => p.state === 'active')) return null;
    if (mode !== 'mac' && mode !== 'guest') return null;
    if (mode === 'guest' && (!Number.isInteger(w.max_candidates) || w.max_candidates < 2 ||
        !w.path_scope[0].endsWith('.rs'))) return null;
    const [writer, reader] = mode === 'guest' ? ['Sora', 'Nagi'] : ['Muse', 'Qwen'];
    const base = ['observe', 'read', 'interact'];
    return [{ task_id: t.task_id, role: 'writer', label: { display_name: writer, provider: 'other' }, operations: base.concat('write', 'validate') },
      { task_id: t.task_id, role: 'reader', label: { display_name: reader, provider: 'other' }, operations: base }];
  }
  const INVITABLE = Object.freeze(['observe', 'read', 'interact', 'cancel', 'write', 'execute', 'validate', 'handoff', 'consult', 'consult_codex', 'report_measurement']);
  const WRITER_ONLY = new Set(['write', 'execute', 'validate', 'handoff', 'consult', 'consult_codex', 'report_measurement']);
  const INVITATION_SECONDS_MAX = 300;
  // The operations a role may be given: each with its label, whether the role
  // and the Task allow it (and why not), and whether it starts chosen
  // (handing off never: it moves the writer role without the owner, contract 11).
  function invitationOptions(task, role) {
    const work = (task && task.request && task.request.work) || {};
    const canRun = (work.execute_profiles || []).length > 0;
    return INVITABLE.map(id => {
      const why = role !== 'writer' && WRITER_ONLY.has(id) ? '読むだけの許可では使えません'
        : id === 'execute' && !canRun ? 'この作業ではテストの実行を許していません' : null;
      return { id, label: CAN[id], allowed: !why, why, checked: !why && !['handoff', 'consult', 'consult_codex', 'report_measurement'].includes(id) && (id !== 'cancel' || role === 'writer') };
    });
  }
  const CAN = Object.freeze({ describe: '自分の役割を確かめる', observe: 'ようすを見る', read: '読む', interact: '発言する', write: '書く', execute: 'テストを動かす', validate: '検証に出す', consult: OPERATION_LABEL.consult, consult_codex: OPERATION_LABEL.consult_codex, report_measurement: OPERATION_LABEL.report_measurement,
    handoff: '書き込み担当を渡す', cancel: '自分の処理を止める', leave: '退出する' });
  const NOT_GRANTED = Object.freeze([['write', '書き込み'], ['execute', 'テストの実行'], ['validate', '検証に出すこと'], ['handoff', '書き込み担当を渡すこと'], ['consult', 'MacのClaudeにビルド識別子を1回相談すること'], ['consult_codex', 'MacのCodexにビルド識別子を1回相談すること'], ['report_measurement', '相談後の測定を報告すること']]);
  const NEVER = Object.freeze(['承認と、許可を増やすこと', 'push・PR・いまの作業ツリーの変更', 'ほかの作業と、このMacのほかのファイル']);
  const EXECUTE_NOTE = 'テストを走らせている間は、読んでよい場所の外も見えます（この版のファイルすべて）。';
  const HANDOFF_NOTE = 'この相手は、あなたの確認なしで、書き込み担当をほかの参加者に渡せます。';
  const OFFLINE_NOTE = '取り消すまで、鍵を自動で更新し続けます。';
  const listed = (paths, max) => { const p = paths || []; return p.length > max ? p.slice(0, max).join('、') + ' ほか' + (p.length - max) + '件' : p.join('、'); };
  function canOf(operations, work) {
    const w = work || {};
    const object = { read: listed(w.read_scope, 3), write: listed(w.path_scope, 3) };
    const warn = { execute: EXECUTE_NOTE, handoff: HANDOFF_NOTE };
    return INVITABLE.filter(op => (operations || []).includes(op)).map(op => ({ op, label: CAN[op], object: object[op] || null, warn: warn[op] || null }));
  }
  const cannotOf = operations => NOT_GRANTED.filter(([op]) => !(operations || []).includes(op)).map(([, text]) => text).concat(NEVER);
  // The sentence the owner reads back before anything is made.
  function grantSentence(role, operations, work, until, now) {
    const ops = operations || [], w = work || {};
    const verbs = [['read', '読むこと'], ['interact', '発言すること'], ['write', '書き込むこと'], ['validate', '検証に出すこと'], ['execute', 'テストを動かすこと'], ['handoff', '書き込み担当を渡すこと'], ['consult', 'MacのClaudeにビルド識別子を1回相談すること'], ['consult_codex', 'MacのCodexにビルド識別子を1回相談すること'], ['report_measurement', '相談後の測定を報告すること']]
      .filter(([op]) => ops.includes(op)).map(([, text]) => text);
    const what = verbs.length > 1 ? verbs.slice(0, -1).join('、') + 'と' + verbs[verbs.length - 1] : verbs[0] || '見ること';
    return (listed(w.read_scope, 3) || '読んでよい場所') + ' だけを、' + whenOf(until, now) + ' まで、' + what + 'だけ許します。'
      + (role === 'writer' && ops.includes('write') ? '書き込めるのは ' + (listed(w.path_scope, 3) || '決めた場所') + ' だけで、書き込み担当にしたあとです。' : '書き込みはできません。');
  }
  // The invitation for a permit as it was prepared, or the first rule it
  // breaks ({field, text}). The flow is always the authorization page's
  // (OAuth); the label and the expiry are initial values and grant nothing.
  function invitationRequest(task, form) {
    const f = form || {};
    const ext = (task && task.external) || {};
    if (!isResidentTask(task)) return { error: { field: 'task', text: '外部AIの作業ではありません。' } };
    if (TERMINAL.has(task.state) || task.cancel_requested || ext.expired === true) return { error: { field: 'task', text: '終わった作業には招待できません。' } };
    const role = f.role === 'writer' || f.role === 'reader' ? f.role : null;
    if (!role) return { error: { field: 'role', text: '許すことを選んでください。' } };
    const chosen = Array.from(f.operations || []);
    if (chosen.some(op => !INVITABLE.includes(op))) return { error: { field: 'operations', text: '招待では選べない操作があります。' } };
    const operations = INVITABLE.filter(op => chosen.includes(op));
    if (!operations.length) return { error: { field: 'operations', text: '許す操作を1つ以上選んでください。' } };
    if (role === 'reader' && operations.some(op => WRITER_ONLY.has(op))) return { error: { field: 'operations', text: '読むだけの許可では、書き込みと実行は許せません。' } };
    const work = (task.request && task.request.work) || {};
    if (operations.includes('execute') && !(work.execute_profiles || []).length) return { error: { field: 'operations', text: 'この作業では、テストの実行を許していません。' } };
    const seconds = f.seconds == null ? INVITATION_SECONDS_MAX : Number(f.seconds);
    if (!Number.isInteger(seconds) || seconds < 1 || seconds > INVITATION_SECONDS_MAX) return { error: { field: 'seconds', text: '招待の有効時間は1〜300秒です。' } };
    const body = { task_id: task.task_id, role, operations, expires_in_s: seconds, flow: 'oauth' };
    if (f.displayName != null || f.provider != null) {
      const label = admissionApproval({ displayName: f.displayName, provider: f.provider });
      if (label.error) return label;
      body.label = label.body;
    }
    if (f.grantExpiresAt != null) {
      const deadline = Number(work.expires_at_unix_ms);
      body.grant_expires_at_unix_ms = Number.isFinite(deadline) ? Math.min(Math.floor(Number(f.grantExpiresAt)), deadline) : Math.floor(Number(f.grantExpiresAt));
    }
    return { body };
  }
  const groupCode = code => (/^[A-Z0-9]{8}$/.test(String(code)) ? code.slice(0, 4) + '-' + code.slice(4) : String(code || ''));
  // An invitation of a Task as step 5 shows it. The code lives in this page's
  // memory only (`own`); one another page made is listed by the server without it.
  function invitationView(own, listedOnes, taskId, now, generationId) {
    const mine = own && own.task_id === taskId ? own : null;
    const open = (listedOnes || []).filter(i => i && i.task_id === taskId && i.state === 'open' && Number(i.expires_at_unix_ms) > now);
    if (!mine) {
      return open.length ? { state: 'elsewhere', id: open[0].invitation_id, code: null, expiresAt: Number(open[0].expires_at_unix_ms), text: '別の画面で作ったコードが有効です。ここには出せません。' }
        : { state: 'none', id: null, code: null, expiresAt: null, text: null };
    }
    const server = (listedOnes || []).find(i => i && i.invitation_id === mine.invitation_id) || null;
    const left = Math.max(0, Number(mine.expires_at_unix_ms) - now) || 0;
    const listed = server && server.state !== 'open' ? server.state : null;
    const state = mine.generation_id && generationId && mine.generation_id !== generationId ? 'stale'
      : mine.cancelled || listed === 'cancelled' ? 'cancelled' : mine.used || listed === 'used' ? 'used' : listed === 'exhausted' ? 'exhausted' : left > 0 && listed !== 'expired' ? 'live' : 'expired';
    return { state, id: mine.invitation_id, code: state === 'live' ? groupCode(mine.code) : null, expiresAt: Number(mine.expires_at_unix_ms), leftMs: left,
      wrong: server ? Number(server.wrong_codes) || 0 : 0,
      text: { live: null, used: 'コードは使われました。', expired: '時間が切れました。許可の画面は開いたままで、もう一度作れます。', cancelled: '取り消しました。このコードはもう使えません。',
        exhausted: '違うコードが続いたため、このコードは使えなくなりました。もう一度作れます。', stale: 'サーバーが起動し直されたため、招待は使えません。許可の画面からやり直せます。' }[state] };
  }

  // ---- Applications.
  function admissionsOf(list, task) {
    const ext = (task && task.external) || {};
    const ended = !task || TERMINAL.has(task.state) || task.cancel_requested || ext.expired === true;
    return (list || []).filter(a => a && task && a.task_id === task.task_id && a.state === 'pending').map(a => {
      const r = a.owner_presence_request;
      const request = r && r.purpose === 'admit_resident' && r.binding && typeof r.binding === 'object' ? r : null;
      const via = a.via === 'oauth' ? 'oauth' : a.via === 'attach' ? 'attach' : 'invitation';
      // The value the browser's waiting page shows ties a browser to an
      // application; the client's name, its ID and where it returns prove nothing.
      const confirmation = via === 'oauth' && typeof a.oauth_confirmation === 'string' && a.oauth_confirmation ? a.oauth_confirmation : null;
      const label = a.invitation_label && typeof a.invitation_label === 'object' ? a.invitation_label : {};
      return {
        id: a.admission_id, taskId: a.task_id, name: String(a.client_name_as_typed == null ? '' : a.client_name_as_typed), via, confirmation,
        clientId: via !== 'invitation' && a.oauth_client_id ? String(a.oauth_client_id) : null,
        redirectHost: via !== 'invitation' && a.redirect_host ? String(a.redirect_host) : null,
        offline: typeof a.oauth_offline === 'boolean' ? a.oauth_offline : null,
        label: { displayName: typeof label.display_name === 'string' ? label.display_name : null, provider: typeof label.provider === 'string' ? label.provider : null },
        role: a.role, operationIds: (a.operations || []).slice(),
        appliedAt: a.applied_at_unix_ms, expiresAt: a.expires_unix_ms == null ? null : Number(a.expires_unix_ms), grantExpiresAt: a.grant_expires_at_unix_ms,
        request, canApprove: !ended && !!request && (via !== 'oauth' || !!confirmation),
        approveNote: ended ? '終わった作業には許可できません。' : !request ? '許可する内容を、サーバーから受け取れていません。'
          : via === 'oauth' && !confirmation ? '6文字を、サーバーから受け取れていません。許可しないでください。' : null,
        ids: { admission_id: a.admission_id, invitation_id: a.invitation_id, connection_id: a.connection_id, subject_id: a.subject_id },
      };
    });
  }
  // The six characters the owner read on the waiting page, against the
  // server's. Full-width letters and separators are read as the same letters.
  const letters = text => String(text == null ? '' : text).normalize('NFKC').toUpperCase().replace(/[^0-9A-Z]/g, '');
  function confirmationMatches(typed, expected) {
    const want = letters(expected), have = letters(typed);
    if (!want) return 'missing';
    if (have.length < want.length) return 'incomplete';
    return have === want ? 'match' : 'mismatch';
  }
  // Whether the owner may go on to the signing sheet: the server's request is
  // there, all three questions are answered for this application, and for the
  // authorization page the typed value is the server's.
  function approveEnabled(row, answers) {
    if (!row || !row.canApprove) return false;
    if (row.via === 'attach') return true;
    const a = answers || {};
    if (a.started !== true) return false;
    if (row.via !== 'oauth') return true;
    return a.target === true && confirmationMatches(a.typed, row.confirmation) === 'match';
  }
  // Whether the destination may be approved for this path. Only OpenAI dots
  // has an expected value (the runbook's, 2026-11-25); for the others the
  // owner compares it with the other side's own page, and nothing is guessed.
  const EXPECTED_HOST = Object.freeze({ openai_dots: 'chatgpt.com' });
  function targetOf(row, provider) {
    const host = row && row.redirectHost ? row.redirectHost : null;
    if (!host) return { id: 'none', host: null, expected: null };
    if (loopbackHost(host)) return { id: 'mac', host, expected: null };
    const expected = EXPECTED_HOST[provider] || null;
    if (!expected) return { id: 'incomparable', host, expected: null };
    return { id: host.toLowerCase() === expected ? 'same' : 'different', host, expected };
  }
  // Whether the application the server lists now is the one the owner saw
  // (#449 review): the same flow, and the presence binding the server signs
  // names this application, its role and operations, and the client and
  // destination shown, with the same six characters. The page compares; it
  // never builds the binding.
  function admissionUnchanged(now, shown) {
    if (!now || !shown || now.id !== shown.id || now.via !== shown.via) return false;
    const b = now.request && now.request.binding;
    if (!b || b.admission_request_id !== shown.id || b.role !== shown.role) return false;
    const ops = Array.isArray(b.operations) ? b.operations : [];
    if (ops.length !== shown.operationIds.length || ops.some((op, i) => op !== shown.operationIds[i])) return false;
    if (shown.grantExpiresAt !== now.grantExpiresAt || shown.offline !== now.offline) return false;
    if (shown.via === 'invitation') return b.oauth_client_id == null && b.oauth_redirect_host == null;
    if ((b.oauth_client_id == null ? null : b.oauth_client_id) !== shown.clientId || (b.oauth_redirect_host == null ? null : b.oauth_redirect_host) !== shown.redirectHost) return false;
    if (now.clientId !== shown.clientId || now.redirectHost !== shown.redirectHost) return false;
    return shown.via === 'attach' || (!!shown.clientId && !!shown.redirectHost && !!shown.confirmation && now.confirmation === shown.confirmation);
  }

  // ---- Connections. A token's existence says nothing about use: the line
  // says what the server handled in this run, and never 接続中.
  const REVOKED_REASON = Object.freeze({ connection_revoked: 'あなたが取り消した', refresh_token_reused: '自動: 鍵の再使用', authorization_code_reused: '自動: 許可コードの再使用' });
  const AUTO_REVOKED = new Set(['refresh_token_reused', 'authorization_code_reused']);
  const revokedText = reason => REVOKED_REASON[reason] || '理由の記録あり';
  function connectionLine(c, now) {
    if (!c) return { id: 'none', text: '接続の記録を読めません', at: null, tone: 'unknown' };
    if (typeof c.revoked === 'string' && c.revoked) return { id: 'revoked', text: '取り消し済み（' + revokedText(c.revoked) + '）', at: null, tone: 'ended' };
    if (c.oauth && c.base_matches_current === false) return { id: 'moved', text: 'つなぎ直しが必要（入口の住所が変わった）', at: null, tone: 'amber' };
    if (c.oauth && c.awaiting_first_token === true) return { id: 'awaiting', text: '許可コードの受け取り待ち', at: null, tone: 'ring' };
    const live = Number(c.live_access_tokens) > 0;
    const refresh = c.refresh_expires_at_unix_ms != null && Number(c.refresh_expires_at_unix_ms) > now;
    if (!live && !refresh) return { id: 'expired', text: 'つなぎ直しが必要（鍵の期限切れ）', at: null, tone: 'amber' };
    const last = Number(c.last_contact_unix_ms) || null;
    if (last) return { id: 'contact', text: '最後の連絡は ' + clockOf(last), at: last, tone: '' };
    if (Number(c.first_token_unix_ms) || c.delivered === true) return { id: 'delivered', text: '鍵を受け取りました・まだ連絡はありません', at: Number(c.first_token_unix_ms) || null, tone: 'ring' };
    return { id: 'quiet', text: 'この起動では、まだ連絡がありません', at: null, tone: '' };
  }
  const keyDelivered = c => !!c && (c.oauth ? c.awaiting_first_token === false : c.delivered === true || c.refresh_used === true);
  const contacted = c => (c ? Number(c.first_contact_unix_ms) || Number(c.initialized_unix_ms) || null : null);

  // ---- The Task record, read once. The list answers a summary: its
  // `external.operations` is an object of counts and it has no events; only
  // the detail names operations, so what needs them reads null from a summary.
  const isDetail = t => !!(t && t.external && Array.isArray(t.external.operations) && Array.isArray(t.events));
  const taskEnded = t => !t || TERMINAL.has(t.state) || !!(t.external && t.external.expired === true);
  const recordUnreadable = t => !!(t && t.record_integrity && t.record_integrity.status === 'unverifiable');
  // Everything the record holds about one subject: its admission, the changes
  // of its grant and of the pen, and each operation with its last end.
  function subjectRecord(task, subject) {
    const out = { admitted: null, grant: null, penGiven: null, penTaken: null, ops: [], stops: [], firstOk: null, last: null };
    let pen = null;
    const byId = new Map();
    for (const e of (task && task.events) || []) {
      const p = e.payload || {};
      if (p.type === 'resident_admitted' && p.subject_id === subject) { out.admitted = { sequence: e.sequence, p }; out.grant = null; }
      else if (p.type === 'resident_grant_changed' && p.subject_id === subject) out.grant = { sequence: e.sequence, change: p.change, reason: p.reason };
      else if (p.type === 'resident_writer_assigned') {
        if (p.subject_id === subject) { out.penGiven = { sequence: e.sequence }; out.penTaken = null; }
        else if (pen === subject) out.penTaken = { sequence: e.sequence, to: p.subject_id || null };
        pen = p.subject_id || null;
      } else if (p.type === 'resident_operation_accepted' && p.subject_id === subject) {
        const op = { id: p.operation_id, operation: p.operation, input: p.input || null, accepted: e.sequence, started: null, finished: null, p: null, stop: null };
        byId.set(p.operation_id, op);
        out.ops.push(op);
        out.last = { sequence: e.sequence, operation: p.operation, state: 'accepted', op };
      } else if (p.type === 'resident_operation_started' && byId.has(p.operation_id)) {
        const op = byId.get(p.operation_id);
        op.started = e.sequence;
        out.last = { sequence: e.sequence, operation: op.operation, state: 'started', op };
      } else if (p.type === 'resident_operation_finished' && byId.has(p.operation_id)) {
        const op = byId.get(p.operation_id), r = p.result || {};
        op.finished = e.sequence; op.p = p;
        if (r.kind === 'executed' && r.stop) op.stop = { sequence: e.sequence, confirmed: r.stop.confirmation === 'stopped', ms: r.stop.stop_ms == null ? null : Number(r.stop.stop_ms), by: r.stop.requested_by };
        // The owner settled it after checking: that is the owner's record now.
        if (r.kind === 'resolved') op.stop = null;
        else if (p.outcome === 'succeeded' && !out.firstOk) out.firstOk = { sequence: e.sequence, operation: op.operation, accepted: op.accepted };
        out.last = { sequence: e.sequence, operation: op.operation, state: p.outcome, op };
      }
    }
    out.stops = out.ops.filter(o => o.stop).map(o => Object.assign({ operation_id: o.id, operation: o.operation }, o.stop));
    return out;
  }
  // What still runs or is not known to have stopped, for one subject. null
  // while only a summary is at hand: it names no operation.
  function runningOf(task, subject, afterSequence = 0) {
    if (!isDetail(task)) return null;
    const ops = task.external.operations.filter(o => o.subject_id === subject);
    const rec = subjectRecord(task, subject);
    return {
      open: ops.filter(o => o.state === 'accepted' || o.state === 'started').map(o => ({ id: o.operation_id, operation: o.operation, state: o.state })),
      unconfirmed: rec.stops.filter(s => !s.confirmed && (s.sequence > afterSequence ||
        (task.external.blocked_by_unknown || []).includes(s.operation_id) || ops.some(op => op.operation_id === s.operation_id && op.state === 'unknown'))),
      settled: rec.ops.filter(op => op.p && op.p.result && op.p.result.kind === 'resolved').length,
      unknown: ops.filter(o => o.state === 'unknown' || (task.external.blocked_by_unknown || []).includes(o.operation_id)).map(o => ({ id: o.operation_id, operation: o.operation })),
      confirmedMs: rec.stops.filter(s => s.sequence > afterSequence && s.confirmed && s.ms != null).reduce((m, s) => Math.max(m, s.ms), -1),
    };
  }
  // When this run accepted an operation (H8): times exist for what this run
  // handled, and for nothing else. Everything older shows its record number.
  const observedAt = (observed, sequence) => { const at = observed && typeof observed === 'object' ? Number(observed[String(sequence)]) : NaN; return Number.isFinite(at) && at > 0 ? at : null; };
  const operationWord = op => (op === 'execute' ? 'テストの実行' : OPERATION_LABEL[op] || '操作');
  const OP_STATE = { accepted: '受付', started: '開始', succeeded: '済み', failed: '失敗', cancelled: '停止', expired: '期限切れ', unknown: '結果不明' };

  // つながりの五段: how far a connection has come, and nothing else. A rung
  // is filled from its own record or server answer; a higher one fills a
  // lower one only where it implies it, and is then named as the source.
  // Read requests are never recorded, so they count as 最初の連絡 only.
  const LADDER = Object.freeze(['申請', '許可', '鍵', '最初の連絡', '最初の操作']);
  function ladderOf(o) {
    const { task, subject, connection, admission, startedAt, observed } = o || {};
    if (connection && task && connection.first_task_id && connection.first_task_id !== task.task_id) {
      return { attached: true, rungs: [], reached: 0, text: '同じ接続で参加' };
    }
    const entry = ((task && task.external && task.external.residents) || []).find(r => r.subject_id === subject) || null;
    const rec = isDetail(task) ? subjectRecord(task, subject) : null;
    const admitted = rec && rec.admitted ? rec.admitted.sequence : null;
    const first = rec && rec.firstOk ? rec.firstOk : null;
    const contact = contacted(connection);
    const earlier = !!connection && Number.isFinite(Number(startedAt)) && Number(connection.created_at_unix_ms) < Number(startedAt);
    const rungs = [
      admission ? { done: true, at: Number(admission.appliedAt) || null, text: '申請が届いています' }
        : entry ? { done: true, sequence: admitted, text: '許可の記録から' } : { done: false, text: 'まだ' },
      entry ? { done: true, sequence: admitted, text: admitted ? '記録 #' + admitted : '記録あり' } : { done: false, text: 'まだ' },
      keyDelivered(connection) ? { done: true, at: Number(connection.first_token_unix_ms) || null, text: '鍵を渡しました' }
        : contact ? { done: true, text: '連絡の記録から' } : first ? { done: true, sequence: first.accepted, text: '記録 #' + first.accepted + ' から' }
        : { done: false, text: entry ? '受け取り待ち' : 'まだ' },
      contact ? { done: true, at: contact, text: clockOf(contact) + ' に連絡' }
        : first ? { done: true, sequence: first.accepted, text: '記録 #' + first.accepted + ' から' }
        : { done: false, text: entry && earlier ? 'この起動ではまだ' : 'まだ' },
      first ? { done: true, sequence: first.sequence, at: observedAt(observed, first.accepted), text: operationWord(first.operation) + '（記録 #' + first.sequence + '）', ok: true }
        : { done: false, text: !entry ? 'まだ' : rec ? 'まだ' : '分かりません' },
    ];
    let reached = 0;
    rungs.forEach((r, i) => { r.label = LADDER[i]; r.n = i + 1; if (r.done) reached = i + 1; });
    rungs.forEach((r, i) => { r.state = r.done ? 'done' : i === rungs.findIndex(x => !x.done) && entry ? 'now' : 'todo'; });
    const text = first ? '最初の操作が記録されました'
      : contact ? clockOf(contact) + ' に連絡がありました。まだ操作の記録はありません。'
      : !entry ? (admission ? '申請が届いています。まだ何も許していません。' : 'まだ、だれにも何も許していません。')
      : earlier && keyDelivered(connection) ? 'この起動では、まだ連絡がありません。' : '許可しました。まだ来ていません。';
    return { attached: false, rungs, reached, text, first, contact,
      readOnlyNote: contact && !first ? '連絡は届いています。読み取りは記録に残さない決まりなので、5段目は空のままです。' : null };
  }

  // The path of a 作業: five stations in order. It shows order, never
  // duration; the record has no times.
  function verificationAt(task) {
    const ext = (task && task.external) || {};
    const rev = ext.workspace_revision || 0, fixed = ext.fixed || [];
    const current = currentFix(task);
    const older = fixed.filter(f => f.workspace_revision !== rev && f.verification && f.verification.passed === true).pop() || null;
    if (!current) return older ? { id: 'old', label: '古い版に合格', revision: older.workspace_revision } : { id: 'none', label: 'なし', revision: null };
    const v = current.verification;
    const boot = bootCheckOf({ external: ext }, current);
    const id = !v ? 'running' : boot.open ? 'booting' : v.passed === true ? 'passed' : { evaluator_changed: 'evaluator', boot_check_remaining: 'boot', boot_inconclusive: 'unavailable', cancelled_generation_end: 'interrupted', unknown: 'unknown', cancelled: 'cancelled' }[v.outcome] || 'failed';
    const label = { running: '実行中', booting: '隔離の外で検査中', passed: 'いまの版に合格', failed: 'いまの版に不合格', evaluator: '検証の材料が変わった', boot: '残りは隔離の外での検査', unavailable: '未判定（OSの起動を確認できず）', interrupted: '起動の終わりで取り消し', unknown: '結果不明', cancelled: '取り消し' }[id];
    return { id, label, revision: current.workspace_revision };
  }
  function pathOf(task) {
    const ext = (task && task.external) || {};
    const state = task ? task.state : null;
    const v = verificationAt(task);
    const unknown = (ext.blocked_by_unknown || []).length > 0;
    const approved = state === 'applying' || state === 'completed';
    const reviewing = state === 'awaiting_approval';
    const worked = (ext.workspace_revision || 0) > 0 || (ext.fixed || []).length > 0;
    const doneOps = Array.isArray(ext.operations) ? ext.operations.length : ext.operations ? Number(ext.operations.recorded) || 0 : 0;
    const open = taskEnded(task);
    const work = unknown ? 'unknown' : v.id !== 'none' && v.id !== 'old' ? 'done' : open ? (worked ? 'done' : 'todo') : worked || doneOps || (ext.residents || []).length ? 'now' : 'todo';
    const check = { running: 'now', booting: 'now', passed: 'done', failed: 'failed', evaluator: 'failed', boot: 'waiting', unavailable: 'waiting', interrupted: 'waiting', unknown: 'unknown', cancelled: 'todo', old: 'old', none: 'todo' }[v.id];
    const yours = approved ? 'done' : reviewing ? 'waiting' : 'todo';
    const reflect = state === 'completed' ? 'done' : state === 'applying' ? 'now' : task && task.reflection_hold ? 'waiting' : approved ? 'now' : 'todo';
    const word = { todo: 'まだ', now: 'いま', done: '済み', failed: '不合格', old: '古い版の合格', waiting: '待っている', unknown: '分かりません' };
    return [['request', '依頼', task ? (state === 'submitted' || state === 'admitted' ? 'now' : 'done') : 'todo'], ['work', '作業', work], ['verify', '検証', check], ['review', 'あなたの確認', yours], ['reflect', '反映', reflect]]
      .map(([id, label, st]) => ({ id, label, state: st, word: id === 'verify' && v.id !== 'none' ? v.label : id === 'review' && st === 'waiting' ? 'あなた待ち' : word[st] }));
  }
  // Who wrote each saved version, from the record.
  function writersByVersion(task) {
    const names = new Map((((task && task.external) || {}).residents || []).map(r => [r.subject_id, r.display_name]));
    const accepted = new Map(), out = [];
    for (const e of (task && task.events) || []) {
      const p = e.payload || {};
      if (p.type === 'resident_operation_accepted' && p.operation === 'write') accepted.set(p.operation_id, p);
      const r = p.type === 'resident_operation_finished' && accepted.has(p.operation_id) ? p.result || {} : null;
      if (r && r.kind === 'saved') {
        const a = accepted.get(p.operation_id);
        out.push({ revision: r.revision, subject: a.subject_id, name: names.get(a.subject_id) || '名前の記録なし', tag: tagOf(a.subject_id), path: a.input && typeof a.input.path === 'string' ? a.input.path : null, sequence: e.sequence });
      }
    }
    return out;
  }

  // 許可証: one AI on one 作業. The same seven answers in the same places:
  // だれ / どう確かめたか / どの作業 / できること・できないこと / いつまで /
  // 直近の記録 / 止める. Works on a list summary and on a detail; what only
  // the detail names is null until it is at hand, never guessed.
  const PRACTICE = '練習: ';
  const isPractice = t => !!(t && t.request && typeof t.request.intent === 'string' && t.request.intent.startsWith(PRACTICE));
  function redirectHostOf(connection, record) {
    const oauth = record && record.admitted && record.admitted.p.oauth;
    return (oauth && oauth.redirect_host) || (connection && connection.redirect_host) || null;
  }
  // Whether the program at that destination is on this Mac; null: not recorded.
  const onThisMac = host => (host ? loopbackHost(host) : null);
  function provenanceOf(o) {
    const { entry, connection, record } = o || {};
    if (!entry) return [];
    const host = redirectHostOf(connection, record);
    const typed = connection && connection.client_name_as_typed ? String(connection.client_name_as_typed) : null;
    const facts = [{ mark: 'confirmed', text: 'あなたが パスキー で許可' + (record && record.admitted ? '（記録 #' + record.admitted.sequence + '）' : '') }];
    facts.push(entry.provider_verified === true ? { mark: 'owner', text: '提供元を確認済み: ' + providerName(entry.provider) }
      : { mark: 'owner', text: entry.provider === LOCAL_TEST_PROVIDER ? '模擬クライアント（あなたの選択）' : '提供元は未確認（あなたの選択: ' + providerName(entry.provider) + '）' });
    if (host) facts.push({ mark: 'observed', text: '行き先 ' + host + (loopbackHost(host) ? '（このMac）' : '') });
    if (typed) facts.push({ mark: 'claimed', text: '名乗った名前 ' + typed });
    return facts;
  }
  const PROVENANCE = Object.freeze({
    confirmed: Object.freeze({ word: '確認', note: 'Kagiroiが確かめました' }), owner: Object.freeze({ word: 'あなた', note: 'あなたが決めました' }),
    observed: Object.freeze({ word: '観測', note: '通信で見えた値です。だれかの証明にはなりません' }), claimed: Object.freeze({ word: '申告', note: '相手が書きました' }),
  });
  // Shape and tone of each state: green only where a success is recorded.
  const PERMIT_STATE = Object.freeze({
    draft: ['下書き', 'ring', ''], applying: ['申請中', 'triangle', 'amber'], checking: ['記録を確かめている', 'dotted', ''],
    admitted: ['許可済み・まだ来ていない', 'ring', 'blue'], quiet: ['この起動ではまだ来ていない', 'ring', 'blue'], arrived: ['参加中', 'ring', 'blue'], active: ['参加中', 'disc', 'green'],
    accepted: ['受付済み', 'ring', 'blue'], waiting: ['次の起動を待つ', 'ring', 'blue'], working: ['作業中', 'ring', 'blue'], verifying: ['検証中', 'ring', 'blue'], review: ['レビュー待ち', 'triangle', 'amber'],
    handover: ['交代中', 'ring', 'blue'], stopping: ['止めています', 'ring', 'amber'], partial: ['一部が残っています', 'triangle', 'amber'], unconfirmed: ['止まったと確認できません', 'double', 'red'],
    unknown: ['結果不明で停止', 'hatched', 'red'], left: ['退出した', 'dash', ''], left_key: ['退出した（鍵は使える）', 'dash', 'amber'], removed: ['退出してもらった', 'dash', ''],
    revoked: ['取り消した（あなた）', 'dash', ''], revoked_refresh: ['取り消した（自動: 鍵の再使用）', 'hatched', 'red'], revoked_code: ['取り消した（自動: 許可コードの再使用）', 'hatched', 'red'],
    expired: ['期限切れ', 'dash', ''], ended: ['作業が終わった', 'dash', ''], unreadable: ['記録を確かめられない', 'hatched', 'red'], lost: ['不明（サーバーに届かない）', 'dotted', ''],
  });
  function permitState(o) {
    const { task, entry, connection, ladder, running, record, holds, stale, startedAt, rosterKnown } = o;
    const ext = (task && task.external) || {};
    const gone = entry.state !== 'active';
    const revoked = connection && typeof connection.revoked === 'string' && connection.revoked ? connection.revoked : null;
    const writer = ext.writer === entry.subject_id;
    const mineUnknown = running ? running.unknown.length > 0 : (ext.blocked_by_unknown || []).length > 0 && (writer || (ext.residents || []).length === 1);
    if (stale) return 'lost';
    if (recordUnreadable(task)) return 'unreadable';
    if (running && running.unconfirmed.length && !taskEnded(task)) return 'unconfirmed';
    if (mineUnknown && !TERMINAL.has(task.state)) return 'unknown';
    if (running && running.open.length && (gone || revoked)) return 'stopping';
    if (revoked) return gone || TERMINAL.has(task.state) ? ({ refresh_token_reused: 'revoked_refresh', authorization_code_reused: 'revoked_code' }[revoked] || 'revoked') : 'partial';
    if (entry.state === 'left') return connection ? 'left_key' : 'left';
    if (entry.state === 'revoked') return 'removed';
    if (TERMINAL.has(task.state)) return 'ended';
    if (entry.state === 'expired' || ext.expired === true) return 'expired';
    if (task.cancel_requested) return 'stopping';
    // The pen was taken back and what it was doing has not ended yet.
    if (running && !writer && record && record.penTaken && running.open.some(x => x.state === 'started' && x.operation !== 'validate')) return 'stopping';
    const h = ext.handoff;
    if (h && !['activated', 'aborted'].includes(h.stage) && (h.from_subject === entry.subject_id || h.to_subject === entry.subject_id)) return 'handover';
    if (running && running.open.length) {
      const started = running.open.filter(x => x.state === 'started');
      if (started.some(x => x.operation === 'validate')) return 'verifying';
      if (started.length) return 'working';
      const waits = new Set((holds || []).map(x => x && x.operation_id));
      return running.open.every(x => waits.has(x.id)) ? 'waiting' : 'accepted';
    }
    if (writer && ext.status === 'verifying') return 'verifying';
    if (writer && (task.state === 'awaiting_approval' || ext.status === 'awaiting_review')) return 'review';
    if (ladder.attached) return 'arrived';
    if (ladder.reached === 5) return 'active';
    if (ladder.contact) return 'arrived';
    // Without the roster nothing says whether it came: 確かめている, never まだ.
    if (!rosterKnown) return 'checking';
    return keyDelivered(connection) && Number.isFinite(Number(startedAt)) && Number(connection.created_at_unix_ms) < Number(startedAt) ? 'quiet' : 'admitted';
  }
  const ENDED_STATES = new Set(['left', 'left_key', 'removed', 'revoked', 'revoked_refresh', 'revoked_code', 'expired', 'ended']);
  function permitOf(task, subject, connection, o) {
    const opts = o || {};
    const ext = (task && task.external) || {};
    const entry = (ext.residents || []).find(r => r.subject_id === subject);
    if (!entry) return null;
    const detail = isDetail(task);
    const record = detail ? subjectRecord(task, subject) : null;
    const running = runningOf(task, subject);
    const ladder = ladderOf({ task, subject, connection, startedAt: opts.startedAt, observed: opts.observed });
    const state = permitState({ task, entry, connection, ladder, running, record, holds: opts.holds, stale: opts.stale, startedAt: opts.startedAt, rosterKnown: opts.rosterKnown !== false });
    const [label, shape, tone] = PERMIT_STATE[state];
    const work = (task.request && task.request.work) || {};
    const operations = entry.operations || null;
    const local = entry.provider === LOCAL_TEST_PROVIDER;
    const ended = ENDED_STATES.has(state);
    const writer = ext.writer === subject && !ended;
    const v = verificationAt(task);
    const lastText = record && record.last ? operationWord(record.last.operation) + '、' + OP_STATE[record.last.state] : null;
    const lastAt = record && record.last ? observedAt(opts.observed, record.last.op.accepted) : null;
    const line = !connection && opts.rosterKnown === false ? { id: 'unknown', text: '確認しています', at: null, tone: '' } : connectionLine(connection, opts.now);
    const live = !ended && state !== 'lost' && !!connection && !connection.revoked;
    return {
      key: task.task_id + ':' + subject, taskId: task.task_id, subject, connectionId: connection ? connection.connection_id : entry.connection_id || null,
      tag: tagOf(subject), name: String(entry.display_name || ''), provider: entry.provider, practice: local || isPractice(task), kind: residentExecutor(entry),
      onThisMac: onThisMac(redirectHostOf(connection, record)), role: entry.role, writer, penLabel: writer ? '書き込み担当' : '読むだけ', canWrite: entry.role === 'writer',
      state, stateLabel: label, shape, tone, ended,
      // A loss shows no state word of its own; only when it was last known.
      facts: provenanceOf({ entry, connection, record }),
      work: titleOf(task.request && task.request.intent), scope: 'Mac側のみ', detail,
      can: operations ? canOf(operations, work) : null, cannot: operations ? cannotOf(operations) : null, operations,
      expiresAt: entry.expires_at_unix_ms, deadline: work.expires_at_unix_ms, line, offline: !!(connection && connection.oauth && connection.oauth.offline === true),
      ladder, path: pathOf(task), verification: v,
      last: record && record.last ? { text: lastText, sequence: record.last.sequence, at: lastAt } : null,
      record, running, unknown: (ext.blocked_by_unknown || []).length > 0,
      admittedAt: record && record.admitted ? record.admitted.sequence : null,
      firstOk: ladder.first || null,
      sequence: task.sequence,
      actions: {
        stop: !ended && state !== 'unreadable',
        write: !ended && live && entry.role === 'writer' && !writer && !ext.writer && task.state === 'ready' && !task.cancel_requested && !(ext.blocked_by_unknown || []).length,
        handover: !ended && live && entry.role === 'writer' && !writer && !!ext.writer,
        attach: !ended && live, change: !ended && live,
        undo: !ended && live && !ladder.first && !ladder.attached,
        revokeKey: !!connection && !connection.revoked,
      },
      endedText: !ended ? null : state === 'left_key' ? (entry.display_name || '') + 'は退出しました。鍵はまだ使えます。使わせないときは、鍵を無効にしてください。'
        : state === 'revoked_refresh' ? '同じ鍵が2回使われたため、自動で取り消しました。送り直しのこともありますが、鍵が漏れたおそれもあります。それまでの記録を確かめてください。'
        : state === 'revoked_code' ? '同じ許可コードが2回使われたため、自動で取り消しました。送り直しのこともありますが、コードが漏れたおそれもあります。それまでの記録を確かめてください。'
        : state === 'revoked' ? 'あなたが鍵を無効にしました。' : state === 'removed' ? 'あなたが、この作業から退出してもらいました。' : state === 'left' ? 'この相手が、自分で退出しました。'
        : state === 'expired' ? '許可の期限が切れました。' : 'この作業は終わりました。',
      ids: { task_id: task.task_id, subject_id: subject, connection_id: connection ? connection.connection_id : entry.connection_id || null, resident_session_id: entry.resident_session_id || null },
    };
  }
  // Every permit of the listed v4 Tasks, the writer first. The roster's
  // connections are matched by subject: a summary names no connection.
  function permitsOf(tasks, roster, o) {
    const opts = o || {};
    const bySubject = new Map(((roster && roster.connections) || []).map(c => [c.subject_id, c]));
    const rank = p => (p.ended ? 4 : p.writer ? 0 : p.state === 'unconfirmed' || p.state === 'unknown' ? 1 : p.canWrite ? 2 : 3);
    const all = [];
    for (const t of tasks || []) {
      if (!isResidentTask(t)) continue;
      const info = opts.info ? opts.info(t.task_id) || {} : {};
      for (const r of t.external.residents || []) {
        const p = permitOf(t, r.subject_id, bySubject.get(r.subject_id) || null, Object.assign({ rosterKnown: !!roster }, opts, info));
        if (p) all.push(p);
      }
    }
    const order = all.map((p, i) => [p, i]).sort((a, b) => rank(a[0]) - rank(b[0]) || a[1] - b[1]).map(x => x[0]);
    return { living: order.filter(p => !p.ended), ended: order.filter(p => p.ended) };
  }

  // あなた待ち, in one fixed order: 停止の未確認 → 結果不明 → 参加の申請 →
  // 変更の確認 → 反映の保留 → 書き込み担当なし.
  const DECISIONS = Object.freeze({ unconfirmed: '停止の未確認', unknown: '結果不明', admission: '参加の申請', review: '変更の確認', hold: '反映の保留', nowriter: '書き込み担当なし' });
  const DECISION_ORDER = Object.keys(DECISIONS);
  function decisionsOf(tasks, roster, permits) {
    const out = [];
    const add = (kind, t, extra) => out.push(Object.assign({ kind, label: DECISIONS[kind], taskId: t ? t.task_id : null, work: t ? titleOf(t.request && t.request.intent) : null, id: kind + ':' + (t ? t.task_id : '') }, extra));
    const byId = new Map((tasks || []).map(t => [t.task_id, t]));
    for (const t of tasks || []) {
      if (!isResidentTask(t)) continue;
      const ext = t.external;
      const mine = ((permits && permits.living) || []).concat((permits && permits.ended) || []).filter(p => p.taskId === t.task_id);
      const loose = mine.filter(p => p.running && p.running.unconfirmed.length && !TERMINAL.has(t.state));
      for (const p of loose) add('unconfirmed', t, { id: 'unconfirmed:' + p.key, subject: p.subject, title: p.name + 'の処理が止まったと確認できません', text: '止める依頼は記録されていますが、終わったことを確かめられていません。' });
      if ((ext.blocked_by_unknown || []).length && !TERMINAL.has(t.state)) {
        const n = ext.blocked_by_unknown.length;
        if (!loose.length) add('unknown', t, { title: '結果が分からない操作が' + n + '件あります', text: '成功とも失敗とも扱いません。書き込みを止めています。' });
      }
      if (t.state === 'awaiting_approval' && !t.cancel_requested) {
        const w = mine.find(p => p.writer);
        add('review', t, { title: (w ? w.name + 'の変更' : '変更') + 'が、あなたの確認を待っています', text: '検証に合格した変更があります。差分を読んでから決めます。' });
      }
      if (t.reflection_hold) add('hold', t, { title: '反映を保留しています', text: '本人確認のない承認が記録されています。' });
      const busy = mine.some(p => p.state === 'stopping' || p.state === 'unconfirmed');
      const open = !busy && t.state === 'ready' && !t.cancel_requested && ext.expired !== true && !ext.writer && !(ext.blocked_by_unknown || []).length && !(ext.handoff && !['activated', 'aborted'].includes(ext.handoff.stage));
      const could = mine.filter(p => !p.ended && p.canWrite && (p.ladder.contact || p.ladder.first || p.ladder.attached));
      if (open && could.length) add('nowriter', t, { title: '書き込み担当がいません', text: could.map(p => p.name).join('、') + 'に任せられます（パスキー）。', subject: could[0].subject });
    }
    for (const a of (roster && roster.admissions) || []) {
      if (!a || a.state !== 'pending') continue;
      const t = byId.get(a.task_id) || null;
      const label = a.invitation_label && a.invitation_label.display_name ? a.invitation_label.display_name : null;
      add('admission', t, { id: 'admission:' + a.admission_id, admissionId: a.admission_id, taskId: a.task_id,
        title: a.via === 'attach' ? '別の作業も任せる申請が、あなたを待っています' : (label ? '「' + label + '」の招待に、' : '') + '参加の申請が届いています',
        text: a.via === 'attach' ? 'あなたが作った申請です。パスキー で決めるまで、何も変わりません。' : 'まだ何も許していません。あなたが始めた接続かどうかを確かめます。' });
    }
    return out.sort((a, b) => DECISION_ORDER.indexOf(a.kind) - DECISION_ORDER.indexOf(b.kind));
  }
  // The home strip's one sentence, and the bar's chip. Both read the same
  // order as あなた待ち, and neither says anything while nothing is known.
  function rosterSentence(o) {
    const { permits, decisions, reach, lost, lastAt, loading } = o || {};
    if (lost) return { tone: 'lost', text: 'いまの状態は分かりません。最後に確認できたのは ' + (lastAt ? clockOf(lastAt) : '—') + ' です。' };
    if (loading || !permits) return { tone: 'loading', text: '確認しています' };
    const living = permits.living, d = decisions || [];
    const count = kind => d.filter(x => x.kind === kind).length;
    const loose = living.concat(permits.ended).filter(p => p.state === 'unconfirmed')[0];
    if (loose) return { tone: 'red', text: loose.name + 'を止めています。まだ、止まったとは確認できていません。' };
    if (count('unknown')) return { tone: 'red', text: '結果が分からない操作が' + count('unknown') + '件あります。書き込みを止めています。' };
    if (reach && reach.id === 'closed') return { tone: 'amber', text: '入口を閉じています。次の起動まで、だれも操作できません。' };
    if (count('admission')) return { tone: 'amber', text: '参加の申請が' + count('admission') + '件あります。まだ何も許していません。' };
    const stopping = living.find(p => p.state === 'stopping');
    if (stopping) return { tone: 'amber', text: stopping.name + 'を止めています。まだ、止まったとは確認できていません。' };
    if (!living.length) return { tone: '', text: '外部AIはいません。' };
    const writers = living.filter(p => p.writer);
    const rest = living.length - writers.length;
    const names = [...new Set(writers.map(p => p.name))];
    if (writers.length) return { tone: '', text: names.join('と') + 'が書き込めます。' + (rest ? 'ほかに' + rest + '人が読めます。' : '') };
    return { tone: '', text: living.length + '人が読めます。書き込める相手はいません。' };
  }
  function rosterChip(o) {
    const { permits, decisions, lost } = o || {};
    const living = (permits && permits.living) || [];
    const wait = (decisions || [])[0] || null;
    const loose = living.concat((permits && permits.ended) || []).find(p => p.state === 'unconfirmed');
    if (!living.length && !wait && !loose) return null;
    const seen = new Set();
    const stamps = living.filter(p => p.tag && !seen.has(p.tag) && seen.add(p.tag)).slice(0, 3).map(p => p.tag);
    const unknown = living.some(p => p.state === 'unknown');
    const phrase = lost ? '不明' : loose ? '停止の未確認' : unknown ? '結果不明' : wait ? (wait.kind === 'nowriter' && living.length ? '書き込み担当なし' : '確認待ち')
      : living.length === 1 ? living[0].stateLabel : living.some(p => p.writer) ? living.length + '人・書き込み担当あり' : living.length + '人・読むだけ';
    const tone = lost ? '' : loose || unknown ? 'red' : wait && wait.kind !== 'nowriter' ? 'amber' : '';
    const only = living.length === 1 && !lost && !loose && !unknown && !(wait && wait.kind !== 'nowriter') ? living[0] : null;
    if (only && phrase === only.stateLabel) return { stamps, phrase, tone: '', shape: only.shape, mark: only.tone, count: (decisions || []).length, living, more: 0 };
    return { stamps, phrase, tone, shape: lost ? 'dotted' : loose ? 'double' : unknown ? 'hatched' : wait && wait.kind !== 'nowriter' ? 'triangle' : 'ring', count: (decisions || []).length, living: living.slice(0, 4), more: Math.max(0, living.length - 4) };
  }

  // ---- A lost answer is neither success nor failure (P10): a refusal the
  // server answered left the record as it was; no answer means the record
  // decides, and nothing is sent again meanwhile.
  function lostAnswer(error) {
    const e = error || {};
    if (e.kind === 'timeout' || e.kind === 'network') return { lost: true, refused: false, text: '返事がありません。記録を読み直しています。' };
    if (e.kind === 'presence') return { lost: false, refused: true, text: '指紋の確認をやめました。何も許可していません。' };
    return { lost: false, refused: true, text: '受け付けられませんでした。記録は変わっていません。', code: e.message || null, detail: e.detail || null };
  }
  const LOST_WAIT_MS = 8000;

  // ---- 迎える: a connection from nothing to its first recorded operation.
  // Every step is derived from /context, the roster, the Task record and the
  // passkey's state; nothing is ticked by hand, and a step on the other side
  // (a terminal, OpenAI, Meta) is never shown as done.
  // The local guides record an owner-selected application label. Neither
  // the return address nor the application's name establishes its identity.
  const GUIDES = Object.freeze({
    practice: Object.freeze({ id: 'practice', place: 'mac', route: 'command', title: 'このMacで練習する', name: '練習の相手', provider: 'local_test', card: '5分ほど。アカウントは要りません。許可から停止まで、本番と同じ画面で一度通します。' }),
    'mac-muse': Object.freeze({ id: 'mac-muse', place: 'mac', route: 'terminal', title: 'このMacのMuseを迎える', short: 'このMacのMuse', name: 'Muse', provider: 'mac_muse', card: 'Hermesで動くMuse。専用のプロファイルを作ってつなぎます。' }),
    'mac-claude': Object.freeze({ id: 'mac-claude', place: 'mac', route: 'terminal', title: 'このMacのClaude Codeを迎える', short: 'このMacのClaude Code', name: 'Claude Code', provider: 'mac_claude_code', card: '専用のフォルダを作り、ターミナルからつなぎます。' }),
    'mac-codex': Object.freeze({ id: 'mac-codex', place: 'mac', route: 'terminal', title: 'このMacのCodexを迎える', short: 'このMacのCodex', name: 'Codex', provider: 'mac_codex', card: '専用のフォルダを作り、ターミナルからつなぎます。' }),
    'mac-other': Object.freeze({ id: 'mac-other', place: 'mac', route: 'terminal', title: 'このMacのほかのAIを迎える', short: 'このMacのほかのAI', name: '', provider: 'other', card: 'MCP と OAuth に対応した、このMacで動くもの。' }),
    dots: Object.freeze({ id: 'dots', place: 'cloud', route: 'tunnel', title: 'アシスタント（OpenAI dots）を迎える', short: 'アシスタント（OpenAI dots）', name: 'アシスタント', provider: 'openai_dots', card: 'OpenAIのトンネルを使います。許可の画面まで届くかは、まだ試していません。' }),
    muse: Object.freeze({ id: 'muse', place: 'cloud', route: 'public', title: 'クラウドのMuse（Meta）を迎える', short: 'クラウドのMuse（Meta）', name: 'Muse', provider: 'meta_muse', card: '公開の入口が要ります。まだ決まっていないので、いまは準備と練習までです。' }),
    other: Object.freeze({ id: 'other', place: 'cloud', route: 'public', title: 'クラウドのほかのAIを迎える', short: 'クラウドのほかのAI', name: '', provider: 'other', card: 'MCP と OAuth に対応したもの。公開の入口が要ります。' }),
  });
  const GUIDE_PLACES = Object.freeze([
    Object.freeze({ id: 'mac', label: 'このMacで動くAI', note: '公開の入口は要りません' }),
    Object.freeze({ id: 'cloud', label: 'クラウドで動くAI', note: 'トンネルか、公開の入口が要ります' }),
  ]);
  // Older choices of その他 stay その他 even if the display name happens
  // to match a local application's name.
  function guideKindOf(o) {
    const x = o || {};
    if (x.provider === 'other') return x.onThisMac ? 'mac-other' : 'other';
    return Object.keys(GUIDES).find(k => GUIDES[k].provider === x.provider) || 'other';
  }
  function guideOwns(kind, o) {
    const g = GUIDES[kind], x = o || {};
    if (!g || x.provider !== g.provider) return false;
    if (x.provider === 'other') return guideKindOf(x) === kind;
    return typeof x.onThisMac !== 'boolean' || x.onThisMac === (g.place === 'mac');
  }
  // A name nobody uses now: Muse, then Muse 2.
  function nextName(name, permits) {
    if (!name) return '';
    for (let n = 1; ; n++) { const next = n === 1 ? name : name + ' ' + n; if (!nameClash(next, permits)) return next; }
  }
  // The lines the owner runs for one AI on this Mac, with this server's own
  // loopback address; null for any other address. The page neither runs them
  // nor knows whether they were run. The number at the end of the name keeps
  // two of the same AI apart: one connection each.
  const LOCAL_MCP = /^http:\/\/127\.0\.0\.1:\d{1,5}\/mcp$/;
  function localSteps(kind, o) {
    const x = o || {}, url = String(x.mcpUrl || '');
    if (!GUIDES[kind] || GUIDES[kind].route !== 'terminal' || !LOCAL_MCP.test(url)) return null;
    const n = /(\d{1,2})$/.exec(String(x.name || '')), tag = n ? '-' + n[1] : '', id = 'kagiroi' + tag;
    const step = (text, command) => ({ text, command });
    const folder = dir => step('このAIのための、空のフォルダへ移ります。', 'mkdir -p ~/kagiroi-ai/' + dir + tag + ' && cd ~/kagiroi-ai/' + dir + tag);
    if (kind === 'mac-muse') {
      const profile = 'kagiroi-muse' + tag, make = (x.setup || 'local_ai_setup.py') + ' hermes --url ' + url + ' --profile ' + profile;
      return { url, connect: [step('何を作るかを見ます。まだ何も変えません。', make), step('よければ、Kagiroi専用のプロファイルを作ります。いつものプロファイルは変えません。', make + ' --apply'),
        step('つなぎます。ブラウザに許可の画面が開きます。', 'hermes -p ' + profile + ' mcp login kagiroi')],
        start: step('専用のプロファイルで始めます。', 'hermes -p ' + profile + ' chat'),
        undo: [step('鍵を消します。', 'hermes -p ' + profile + ' mcp logout kagiroi'), step('専用のプロファイルを消します。', 'hermes profile delete ' + profile)] };
    }
    if (kind === 'mac-claude') return { url, connect: [folder('claude-code'), step('入口を登録します。このフォルダだけの設定です。', 'claude mcp add --transport http ' + id + ' ' + url), step('つなぎます。ブラウザに許可の画面が開きます。', 'claude mcp login ' + id)],
      start: step('同じフォルダで始めます。', 'claude'), undo: [step('鍵を消します。', 'claude mcp logout ' + id), step('登録を消します。', 'claude mcp remove ' + id)] };
    if (kind === 'mac-codex') return { url, connect: [folder('codex'), step('入口を登録します。Codexの設定に1件増えます。登録に続けて、許可の画面が開きます。', 'codex mcp add ' + id + ' --url ' + url), step('許可の画面が開かなかったときと、つなぎ直すときだけ使います。', 'codex mcp login ' + id + ' --scopes resident,offline_access')],
      start: step('同じフォルダで始めます。', 'codex'), undo: [step('鍵を消します。', 'codex mcp logout ' + id), step('登録を消します。', 'codex mcp remove ' + id)] };
    return { url, connect: [], start: null, undo: [] };
  }
  // What the owner sends once the AI may write. The request itself is not
  // repeated: the AI reads it where the entrance says it, so that both have
  // the same words.
  const WORK_ASK = 'Kagiroi の kagiroi_describe を呼んでください。participant.task.intent が、私からの依頼です。読んで、その変更をしてください。変えてよいのは path_scope の中だけです。できれば試験も足し、終わったら kagiroi_validate で検証を受け、kagiroi_observe で結果を確かめてください。使うかどうかは、私が変更を見て決めます。最後に、何を変え、検証がどうなったかを短く報告してください。できなかったことは、できなかったと書いてください。別の作業にしたほうがよいことを見つけたら、kagiroi_interact の panel を next_work、action を propose にして、内容と場所（path_scope）を1件だけ提案してください。';
  // A resident's proposal as a draft of the owner's form (create v4). It fills
  // the request and the places only: what may run, how long and who joins stay
  // the owner's, and nothing is sent until the owner sends the form.
  function proposalDraft(entry) {
    if (!entry || !entry.proposal || !entry.proposal.places.length) return null;
    const places = entry.proposal.places.join('\n');
    return { operation: entry.operation_id, intent: entry.text, pathScope: places, readScope: places, from: (entry.who || '参加したAI') + 'の提案（記録 #' + entry.sequence + '）から写しました。内容と場所を確かめて、直してから用意してください。' };
  }
  // The proposals of every listed Task that no Task came of yet and that this
  // tab did not put aside. `made` counts the ones a Task came of.
  function proposalsModel(tasks, aside) {
    const used = new Set((tasks || []).map(t => t.from_proposal).filter(Boolean)), hidden = new Set(aside || []);
    const all = (tasks || []).flatMap(t => (t.proposals || []).map(p => ({ operation_id: p.operation_id, sequence: p.sequence, who: p.display_name || '参加したAI', text: p.text, proposal: { places: p.path_scope || [] }, task: { id: t.task_id, title: titleOf(t.request.intent) } })));
    const open = all.filter(p => !used.has(p.operation_id));
    return { items: open.filter(p => !hidden.has(p.operation_id)), hidden: open.filter(p => hidden.has(p.operation_id)).length, made: all.length - open.length };
  }
  // A Task made from a proposal says so in its request ID, so the list can
  // tell a proposal that was taken up.
  const proposalRequestId = (operation, unique) => (/^rop-[0-9a-f]{64}$/.test(String(operation)) ? 'next-' + operation + '-u' : 'resident-') + unique;
  const INTENT_NOTE = '参加を許可したAIは、この文をそのまま読みます。見せたくないことは書かないでください。';
  const GUIDE_STEPS = Object.freeze({
    prep: 'このMacの準備', grant: '任せること', route: '通り道', register: '相手の側で登録', invite: '招待コード', match: '照らして許可', first: '最初の操作', write: '書き込みを任せる（あとでもよい）', stop: '止める練習',
  });
  const ROUTE_TITLE = Object.freeze({ command: '練習コマンド', terminal: 'ターミナルでつなぐ', tunnel: '通り道（トンネル）', public: '公開の入口' });
  const lastDecision = roster => ((roster && roster.decided) || []).reduce((at, d) => Math.max(at, Number(d && d.decided_unix_ms) || 0), 0);
  // Whether a request of this path's own attempt came: for an AI on this Mac,
  // one after the last decision or the permit's own contact, so that another
  // AI's requests are never drawn as this one's.
  function guideHeard(kind, roster, permit) {
    const g = GUIDES[kind];
    if (g && g.place === 'mac' && permit) return !!(permit.ladder && (permit.ladder.contact || permit.ladder.first));
    const since = g && g.place === 'mac' ? lastDecision(roster) : 0;
    return ((roster && roster.activity) || []).some(a => a && arrived(roster, a.stage, since));
  }
  function guideModel(kind, facts) {
    const g = GUIDES[kind], f = facts || {};
    if (!g) return null;
    const practice = kind === 'practice', terminal = g.route === 'terminal', needsPublic = g.route === 'public';
    const { pageOk, presence, gate, reach, roster, task, permit, admission, invitation, restarted } = f;
    const ended = !!task && (TERMINAL.has(task.state) || task.cancel_requested || (task.external && task.external.expired === true));
    const hasTask = !!task && !ended;
    const ready = !!pageOk && !!presence && presence.registered > 0 && !!reach && reach.open === true;
    const declared = !!reach && reach.reach === 'declared_public';
    const decided = !needsPublic || declared;
    // On this Mac each attempt opens its own page, so what came before the
    // last decision belongs to another AI, not to this one.
    const since = g.place === 'mac' ? lastDecision(roster) : 0;
    const stage = reachedStage(roster, since);
    const ids = ['prep', 'grant', 'route', 'register', 'invite', 'match', 'first', practice ? 'stop' : 'write'].filter(id => !(g.place === 'mac' && id === 'register'));
    const steps = new Map();
    const set = (id, state, result, lock) => steps.set(id, { id, state, result: result || null, lock: lock || null });
    set('prep', ready && gate && gate.open ? 'done' : 'yours', ready && gate && gate.open ? 'このMacで許可できます' : !pageOk ? 'この住所ではパスキーを使えません' : gate && !gate.open ? gate.text
      : presence && !presence.registered ? 'パスキーが未登録です' : reach && !reach.open ? reach.text : '確かめています');
    const lockPage = !pageOk ? 'localhostで開き直すと進めます。' : null;
    const lockGate = gate && !gate.open ? gate.text : null;
    if (lockPage) set('grant', 'locked', null, lockPage);
    else set('grant', permit || hasTask ? 'done' : steps.get('prep').state === 'done' ? 'yours' : 'todo', hasTask || permit ? titleOf(task.request && task.request.intent) : ended ? '前の作業は終わりました。もう一度用意します' : '何を見せて、何を許すかを決めます');
    const needTask = !hasTask && !permit ? '「任せること」を用意すると進めます。' : null;
    const lockAll = lockPage || lockGate || needTask;
    // Started under a public name, the entrance calls itself by that name only.
    const lockMac = terminal && declared ? 'この起動は公開の名前を名乗っています。このMacのAIは、--public-url を付けずに起動し直してからつなぎます。' : null;
    if ((lockAll || lockMac) && !permit) set('route', 'locked', null, lockAll || lockMac);
    else if (needsPublic && !decided) set('route', 'yours', '公開の入口は未決定');
    else set('route', 'outside', g.place === 'mac' ? (stage ? stage.text + '届きました' : permit && terminal ? 'つなぐ手順は終わりました' : practice ? 'ターミナルで1行を実行します' : kind === 'mac-other' ? '相手に、下のURLを登録します' : 'ターミナルで、上から順に実行します') : needsPublic ? reach.text : stage ? stage.text + '届きました' : 'トンネルの状態は、Kagiroiからは見えません');
    const lockPublic = needsPublic && !decided ? '公開の入口が決まるまで、ここから先は進みません。' : null;
    const lockNext = lockAll || lockMac || lockPublic || (reach && !reach.open ? reach.text : null);
    if (ids.includes('register')) set('register', permit ? 'outside' : lockNext ? 'locked' : 'outside', lockNext && !permit ? null : stage ? stage.text + '届きました' : 'まだ、入口には何も届いていません', permit ? null : lockNext);
    if (permit || admission) set('invite', 'done', 'コードは使われました');
    else if (lockNext) set('invite', 'locked', null, lockNext);
    else set('invite', invitation && invitation.state === 'live' ? 'yours' : arrived(roster, 'authorize_opened', since) || restarted ? 'yours' : 'todo',
      restarted && !(invitation && invitation.state === 'live') ? 'サーバーが起動し直されたため、招待は使えません。許可の画面からやり直せます' : invitation && invitation.state === 'live' ? 'コードは有効です' : invitation && invitation.state === 'elsewhere' ? invitation.text : '許可の画面が開いてから作ります');
    if (permit) set('match', 'done', '許可しました' + (permit.admittedAt ? '（記録 #' + permit.admittedAt + '）' : ''));
    else if (admission) set('match', 'yours', '申請が1件届いています');
    else set('match', 'locked', null, lockNext || 'コードが使われると、申請がここに届きます。');
    if (!permit) set('first', 'locked', null, lockNext || '許可したあとに進みます。');
    else if (permit.ladder.first) set('first', 'done', '最初の操作が記録されました（記録 #' + permit.ladder.first.sequence + '）');
    else set('first', permit.ended ? 'locked' : 'todo', permit.ended ? permit.stateLabel : permit.ladder.text, permit.ended ? permit.stateLabel : null);
    if (practice) {
      const revoked = permit && /^revoked/.test(permit.state);
      const cleaned = revoked && task && TERMINAL.has(task.state);
      if (cleaned) set('stop', 'done', '止めるところまで、ひととおり終わりました');
      else if (revoked) set('stop', 'yours', '鍵を無効にしました。片付けると終わりです');
      else if (permit && permit.ladder.first) set('stop', 'yours', '鍵を無効にして、断られるところを見ます');
      else set('stop', 'locked', null, '最初の操作のあとに進みます。');
    } else if (!permit) set('write', 'locked', null, lockNext || '許可したあとに進みます。');
    else if (permit.writer) set('write', 'done', permit.name + ' が書き込み担当です');
    else if (permit.ended) set('write', 'locked', permit.stateLabel, permit.stateLabel);
    else if (!permit.canWrite) set('write', 'todo', '読むだけの許可です。書き込みは任せていません');
    else set('write', permit.ladder.contact || permit.ladder.first ? 'yours' : 'todo', permit.ladder.contact || permit.ladder.first ? 'あとでもかまいません' : '最初の連絡のあとに決めます。いまでも任せられます');
    const list = ids.map((id, i) => Object.assign({ n: i + 1, title: id !== 'route' ? GUIDE_STEPS[id] : kind === 'mac-other' ? GUIDE_STEPS.register : ROUTE_TITLE[g.route] }, steps.get(id)));
    // The same reason is said once in the list; the opened step says it again.
    list.forEach((s, i) => { s.brief = s.lock && list.slice(0, i).some(x => x.lock === s.lock) ? '' : s.lock || s.result || ''; });
    const at = id => list.find(s => s.id === id);
    let current = null;
    const last = at(practice ? 'stop' : 'write');
    if (permit) current = last.state === 'yours' || (practice && last.state === 'done') ? last : at('first');
    else if (admission) current = at('match');
    else if (at('prep').state !== 'done') current = at('prep');
    else if (!hasTask) current = at('grant');
    else if (invitation && invitation.state === 'live') current = at('invite');
    else if (restarted) current = at('invite');
    else if (needsPublic && !decided) current = at('route');
    else if (arrived(roster, 'authorize_opened', since)) current = at('invite');
    else if (stage && at('register')) current = at('register');
    else current = at('route');
    const status = permit ? permit.ladder.text : admission ? '申請が届いています。まだ何も許していません。' : 'まだ、だれにも何も許していません。';
    return { kind, title: g.title, practice, steps: list, current: current.id, status, decided: !!decided };
  }

  // ---- 署名の紙: what the owner signs, as data. The system window only says
  // localhost, so the paper carries everything; パスキー widens, never stops.
  const SHEET_NOTE = 'パスキーの確認画面で接続先を確かめてください。許可するのは、この紙に書いた内容です。';
  function signingSheet(kind, o) {
    const d = o || {};
    if (kind === 'admit') {
      const ops = d.operations || [];
      const verbs = [['read', '読むこと'], ['interact', '発言すること']].filter(([op]) => ops.includes(op)).map(([, t]) => t);
      const later = [['write', '書き込み'], ['validate', '検証'], ['execute', 'テスト']].filter(([op]) => ops.includes(op)).map(([, t]) => t);
      const starts = verbs.length ? verbs.join('と、') : '見ること';
      const lifetime = d.offline ? OFFLINE_NOTE : d.via === 'oauth' && d.offline === false
        ? '相手は鍵の自動更新を求めていません。鍵の期限は発行から10分（600秒）です。その後も続けるには、もう一度つないでください。' : null;
      const not = ['書き込み', 'テスト', '反映'];
      return { kind, title: (d.name || '相手') + 'を、この作業に参加させます', begins: starts, notBegins: not.join('、'),
        more: later.length ? later.join('・') + 'は、書き込み担当にしたあとに始まります（もう一度 パスキー）。' : null,
        warnings: [ops.includes('handoff') ? HANDOFF_NOTE : null, lifetime].filter(Boolean), confirm: '許可する（パスキー）', note: SHEET_NOTE, lost: ['許可されていました', '許可されていません', 'まだ分かりません'] };
    }
    if (kind === 'attach') {
      const made = signingSheet('admit', d);
      return Object.assign(made, { kind, title: (d.name || '相手') + 'に、この作業も任せます', more: '同じ接続のまま参加します。相手の側で登録し直す必要はありません。' + (made.more || '') });
    }
    if (kind === 'write') {
      const ops = d.operations || [];
      const verbs = [['write', '書き込み'], ['validate', '検証'], ['execute', 'テスト']].filter(([op]) => ops.includes(op)).map(([, t]) => t);
      return { kind, title: '書き込み担当を、' + (d.name || '相手') + 'にします（いま: ' + (d.holder || 'だれもいません') + '）', begins: (d.name || '相手') + 'の' + (verbs.join('・') || '書き込み'), notBegins: '反映（別のパスキーが要ります）',
        more: '同時に任せられるのは1人です。', warnings: [ops.includes('execute') ? EXECUTE_NOTE : null, ops.includes('handoff') ? HANDOFF_NOTE : null].filter(Boolean),
        before: d.holder || 'だれもいません', after: d.name || '相手', confirm: '任せる（パスキー）', note: SHEET_NOTE, lost: ['任せてありました', '任せていません', 'まだ分かりません'] };
    }
    if (kind === 'boot') {
      return { kind, title: 'この変更を、このMacで動かして検査します', begins: 'AIが書いたこの変更を、隔離なしでビルドして動かし、OSを起動する検査（1回だけ）', notBegins: '反映（別のパスキーが要ります）',
        more: '合格すると、レビューに出せます。不合格なら、そのことがAIにも伝わります。途中で止められます。合否を決める道具も、この変更を入れたソースから作ります。合格は、差分を読んだあなたの判断とあわせて使ってください。',
        warnings: ['隔離の外では、この変更のコードが、あなたと同じ権限で動きます。差分を最後まで読んでから決めてください。'],
        confirm: '検査を走らせる（パスキー）', note: SHEET_NOTE, lost: ['受け付けていました', '始まっていません', 'まだ分かりません'] };
    }
    return { kind: 'reflect', title: 'この変更を、新しいブランチに反映します', begins: '新しいブランチを1つ作ること', notBegins: 'push、PR、いまの作業ツリーの変更', more: null,
      warnings: d.evaluatorTouched ? ['この検証は、検証の材料そのものが変わっています。'] : [], confirm: d.presence === false ? '反映する' : '反映する（パスキー）', note: d.presence === false ? null : SHEET_NOTE, lost: ['反映を受け付けていました', '反映していません', 'まだ分かりません'] };
  }
  // Whether making a writer still means what the paper says.
  const writerUnchanged = (task, shown) => !!task && !!task.external && !!shown && task.external.writer_epoch === shown.epoch && (task.external.writer || null) === (shown.holder || null) && task.state === shown.state && !task.cancel_requested;

  // ---- 止める and its receipt. 止まりました needs everything of its level at
  // once (P11): what the level takes away is gone from the record, no
  // operation of that AI is accepted or started on its works, and every
  // requested stop is confirmed. Anything else keeps a weaker word.
  const STOP_LEVELS = Object.freeze([
    Object.freeze({ id: 'pen', title: '書き込みを止める', text: '読むことはできます。', back: '戻すには パスキー 1回' }),
    Object.freeze({ id: 'task', title: 'この作業から退出してもらう', text: 'この作業では何もできません。', back: '戻すには、もう一度任せる（パスキー）' }),
    Object.freeze({ id: 'key', title: '鍵を無効にする', text: 'どこでも何もできません。', back: '戻すには、招待からやり直し' }),
  ]);
  const stopLevelsOf = permit => STOP_LEVELS.filter(l => (l.id === 'pen' ? permit.writer : l.id === 'key' ? permit.actions.revokeKey : !permit.ended));
  const stopDefault = permit => (permit.writer ? 'pen' : permit.actions.revokeKey ? 'key' : 'task');
  // `o`: level, subject, name, tasks (every Task the level reaches, details),
  // connection (as the roster lists it now), answer (the POST's own answer or
  // null), sent/lost/refused, at (when it was asked), now.
  function stopReceipt(o) {
    const { level, subject, name, connection, answer, lost, refused, notRecorded, provider } = o || {};
    const tasks = (o && o.tasks) || [];
    const mine = t => ((t.external && t.external.residents) || []).find(r => r.subject_id === subject) || null;
    const runs = tasks.map(t => ({ t, run: runningOf(t, subject, o.afterSequence?.[t.task_id] || 0), entry: mine(t), rec: isDetail(t) ? subjectRecord(t, subject) : null }));
    const unread = runs.filter(x => !x.run);
    const gone = level === 'pen' ? runs.length > 0 && runs.every(x => x.t.external.writer !== subject)
      : level === 'task' ? runs.length > 0 && runs.every(x => x.entry && x.entry.state !== 'active')
      : !!connection && typeof connection.revoked === 'string' && connection.revoked !== '' && runs.every(x => !x.entry || x.entry.state !== 'active' || TERMINAL.has(x.t.state));
    // A verification already started belongs to the Task and continues
    // (contract 6.1.2): it does not keep the pen's own stop open.
    const belongs = op => level === 'pen' && op.operation === 'validate' && op.state === 'started';
    const open = runs.flatMap(x => (x.run ? x.run.open : [])).filter(op => !belongs(op));
    const checks = runs.flatMap(x => (x.run ? x.run.open.filter(op => op.operation === 'validate' && op.state === 'started') : []));
    const loose = runs.flatMap(x => (x.run && !TERMINAL.has(x.t.state) ? x.run.unconfirmed : []));
    const unknown = runs.flatMap(x => (x.run && !TERMINAL.has(x.t.state) ? x.run.unknown : []));
    const outcomes = (answer && Array.isArray(answer.tasks) ? answer.tasks : []).map(x => ({ taskId: x.task_id, outcome: x.outcome, ok: ['revoked', 'not_active', 'task_terminal'].includes(x.outcome) }));
    const failed = outcomes.filter(x => !x.ok && !(mine(tasks.find(t => t.task_id === x.taskId) || {}) || { state: 'x' }).state.match(/left|revoked|expired/));
    const ms = Math.max(-1, ...runs.map(x => (x.run ? x.run.confirmedMs : -1)));
    const seq = runs.map(x => (!x.rec ? null : level === 'pen' ? x.rec.penTaken && x.rec.penTaken.sequence : x.rec.grant && x.rec.grant.sequence)).find(Boolean) || null;
    const seconds = ms >= 0 ? '（' + (ms / 1000).toFixed(1) + '秒）' : '';
    const done = gone && !open.length && !loose.length && !unknown.length && !unread.length && !failed.length;
    const id = (refused || notRecorded) && !gone ? 'refused' : lost && !gone ? 'lost' : loose.length || (gone && unknown.length) ? 'unconfirmed' : done ? (level === 'pen' ? 'pen' : 'stopped') : failed.length ? 'partial' : 'stopping';
    const verdict = { refused: notRecorded ? '止める依頼は、記録されていません' : '受け付けられませんでした。記録は変わっていません', lost: '返事がありません。記録を確かめています', unconfirmed: '止まったと確認できません',
      pen: '書き込みは止まりました' + seconds, stopped: '止まりました' + seconds, partial: '一部が残っています', stopping: '止めています' }[id];
    const tone = { refused: 'red', lost: '', unconfirmed: 'red', pen: '', stopped: '', partial: 'amber', stopping: '' }[id];
    const saved = Math.max(0, ...runs.map(x => Number(x.t.external && x.t.external.workspace_revision) || 0));
    const remain = [];
    const settled = runs.reduce((count, x) => count + (x.run?.settled || 0), 0);
    if (settled) remain.push('以前の結果不明 ' + settled + '件（あなたが記録済み）');
    if (saved) remain.push('保存済みの変更 版' + saved + '（反映していません）');
    if (checks.length) remain.push('検証' + checks.length + '件（Kagiroiの処理なので続いています）');
    for (const x of failed) remain.push('「' + titleOf(((tasks.find(t => t.task_id === x.taskId) || {}).request || {}).intent || '作業') + '」の許可');
    if (level !== 'key' && connection && !connection.revoked) remain.push(level === 'pen' ? '許可と鍵（読むことはできます）' : '鍵（ほかの作業で使えます）');
    const running = open.length ? open.map(op => operationWord(op.operation)).join('・') + 'が、まだ終わっていません' : loose.length ? 'テストの実行が止まったと確認できません。結果は不明として残します'
      : unread.length ? '記録を確かめています' : ms >= 0 ? '終わったことを確認しました' + seconds : 'いまは何も動いていません';
    const dead = level === 'key' && !!connection && typeof connection.revoked === 'string' && connection.revoked !== '';
    const grant = !gone && dead ? '鍵は無効にしました。許可が残っている作業があります' : gone ? (level === 'pen' ? '書き込み担当を外しました' : level === 'task' ? 'この作業の許可を終わらせました' : '鍵を無効にし、許可を終わらせました') + (seq ? '（記録 #' + seq + '）' : '')
      : lost ? 'まだ分かりません' : refused || notRecorded ? '変わっていません' : '依頼を送りました。記録を確かめています';
    const who = provider === LOCAL_TEST_PROVIDER ? (name || '相手') + 'は、このMacの模擬クライアントです。'
      : (name || '相手') + (/[!-~]$/.test(name || '') ? ' ' : '') + 'そのものは' + (connection && onThisMac(connection.redirect_host) ? '止めていません（このMacで動くプログラムです）。'
        : ({ openai_dots: 'OpenAI', meta_muse: 'Meta' }[provider] || '提供元') + 'のサーバーで動いています。');
    return { id, verdict, tone, final: ['refused', 'unconfirmed', 'pen', 'stopped', 'partial'].includes(id), done, nothing: done && level === 'pen' && ms < 0,
      failed, checks: checks.length, taskIds: tasks.map(t => t.task_id),
      lines: [
        { label: '新しい操作', text: !gone && dead ? '断ります' : gone ? (level === 'pen' ? '書き込みは断ります。読むことはできます' : '断ります') : lost ? 'まだ分かりません' : refused || notRecorded ? '変わっていません' : '確かめています' },
        { label: '動いていた処理', text: running }, { label: '許可', text: grant },
        { label: '残っているもの', text: remain.length ? remain.join('、') : 'ありません' },
        { label: '取り戻せないもの', text: 'すでに読んだ内容と、相手の会話に残ったもの' },
      ],
      footnote: who + 'Kagiroiが止めたのは、' + (level === 'key' ? 'このKagiroiへの操作です。' : 'この作業への操作です。') };
  }

  // ---- 交代: one pen, two permits, never two writers. The owner's way takes
  // the pen back, waits until the old one has stopped, then gives it with
  // パスキー; an AI's own handoff shows the contract's recorded stages.
  const RAIL = Object.freeze(['書き込みを止める', '終わったことを確かめる', '候補を残す', '任せる', '最初の操作']);
  function handoverOf(task, permits, o) {
    const opts = o || {};
    const ext = (task && task.external) || {};
    const here = ((permits && permits.living) || []).concat((permits && permits.ended) || []).filter(p => p.taskId === (task && task.task_id));
    const of = subject => here.find(p => p.subject === subject) || null;
    const h = ext.handoff;
    const aiOpen = !!h && !['activated', 'aborted'].includes(h.stage);
    const rec = subjectPen(task);
    const ai = aiOpen ? { from: of(h.from_subject), to: of(h.to_subject), stage: h.stage } : null;
    const holder = ext.writer || null;
    const to = ai ? ai.to : opts.to ? of(opts.to) : holder && rec.before && rec.before !== holder ? of(holder) : here.find(p => !p.ended && p.canWrite && p.subject !== (holder || rec.before)) || null;
    const from = ai ? ai.from : to && to.subject === holder ? of(rec.before) : of(holder || rec.before);
    const run = from ? from.running : { open: [], unconfirmed: [], unknown: [] };
    const taken = !from || holder !== from.subject;
    const quiet = !!run && !run.open.length && !run.unconfirmed.length && !run.unknown.length;
    const given = !!to && holder === to.subject && (!from || from.subject !== to.subject);
    const givenAt = given && to.record && to.record.penGiven ? to.record.penGiven.sequence : null;
    const firstAfter = given && to.record ? to.record.ops.some(op => op.accepted > (givenAt || 0)) : false;
    let at;
    if (ai) at = { closing: 1, old_writer_stopped: 2, candidate_fixed: 3 }[h.stage] || 0;
    else at = !taken ? 0 : !quiet ? 1 : given ? (firstAfter ? 5 : 4) : 3;
    const name = p => (p ? p.name : '相手');
    const blocked = taken && !quiet && run && (run.unconfirmed.length || run.unknown.length);
    const text = ai ? name(ai.from) + 'が、あなたの確認なしで渡せる許可を使って、' + name(ai.to) + 'に渡そうとしています。'
      : !from && !to ? '交代できる相手がいません。' : given ? name(to) + 'に任せました。' + (firstAfter ? '' : 'まだ操作の記録はありません。')
      : blocked ? name(from) + 'の処理が止まったと確認できません。確認できるまで渡しません。'
      : !taken ? '書き込み担当は1人です。' + name(from) + 'の処理が止まったと確認できるまで、' + name(to) + 'には渡しません。'
      : !quiet ? name(from) + 'の処理が終わるのを確かめています。' : to ? name(from) + 'の書き込みは止まっています。' + name(to) + 'に任せられます。' : '任せる相手を、まだ迎えていません。';
    return { ai: !!ai, stage: ai ? ai.stage : null, from, to, at, text, tone: ai || blocked ? 'amber' : '', blocked: !!blocked,
      rail: RAIL.map((label, i) => ({ label, state: i < at ? 'done' : i === at ? (blocked ? 'failed' : 'now') : 'todo' })),
      canTake: !ai && !taken && !!from, canGive: !ai && taken && quiet && !given && !!to && to.actions.write, canAbort: !!ai && !TERMINAL.has(task.state),
      revision: ext.workspace_revision || 0, others: here.filter(p => !p.ended && p.canWrite && p.subject !== (from && from.subject)),
      keeps: ['依頼', '保存済みの変更' + (ext.workspace_revision ? '（版' + ext.workspace_revision + '）' : ''), '検証の記録', '引き継ぎの記録'], drops: ['会話', '鍵', '相手の記憶', 'このMacのほかのファイル'] };
  }
  function subjectPen(task) {
    let now = null, before = null;
    for (const e of (task && task.events) || []) {
      const p = e.payload || {};
      if (p.type !== 'resident_writer_assigned') continue;
      const next = p.subject_id || null;
      if (next !== now && now) before = now;
      now = next;
    }
    return { now, before };
  }

  // ---- Do the accepted changes fit together, and may open Tasks collide?
  // GET /integration checks; this puts its answer into words. What was not
  // checked never reads as fitting, and no code of the answer is shown.
  const UNREACHED = '時間内に調べきれませんでした。', UNREADABLE_HEAD = '原本の状態を読めませんでした。';
  const UNCHECKED = {
    record_invalid: '記録の中身が正しくないため、調べられません。', commit_missing: '承認した変更のcommitが、原本に見つかりません。',
    no_common_history: '原本と共通の履歴がないため、合わせられません。', being_checked: 'いま調べています。',
    not_reached: UNREACHED, deadline_passed: UNREACHED, output_limit: '変更が大きく、調べきれませんでした。',
    head_unreadable: UNREADABLE_HEAD, refs_unreadable: UNREADABLE_HEAD, git_unavailable: 'gitを使えませんでした。',
  };
  const uncheckedText = reason => UNCHECKED[reason] || '調べられませんでした。';
  // The places an open Task may write, by the server's rule (integration.rs
  // OpenScope): not ended, not being cancelled, its record verified.
  function openScope(task) {
    const w = (task && task.request && task.request.work) || {}, seal = task && task.record_integrity;
    if (!w.kind || TERMINAL.has(task.state) || task.cancel_requested || (seal && seal.status !== 'verified')) return null;
    return w.kind === 'explicit_patch' ? w.allowed_paths || [] : w.kind === 'agent' || w.kind === 'external_resident' ? w.path_scope || [] : null;
  }
  // Where two scopes meet: the same path, or one inside the other. The place
  // is the inner one and counts once.
  function scopesMeet(a, b) {
    const met = new Set();
    for (const x of a) for (const y of b) if (x === y || x.startsWith(y + '/')) met.add(x); else if (y.startsWith(x + '/')) met.add(y);
    return [...met].sort();
  }
  const placesOf = (paths, total) => { const shown = (paths || []).slice(0, 3); return { paths: shown, more: Math.max(0, (Number(total) || (paths || []).length) - shown.length) }; };
  // A scope is permission to change files, not a diff. Show restrictions
  // only where this server's evaluator rules intersect the requested paths.
  // The Task alone selects gates and can ask an owner to run what remains.
  function scopePreview(paths, profile, resident, ctx) {
    const mine = [...new Set((paths || []).map(p => String(p).trim().replace(/\/+$/, '')).filter(Boolean))];
    if (!mine.length || (profile !== CANONICAL && profile !== CARGO)) return null;
    const cycle = profile === CANONICAL;
    const note = text => ({ text, warnings: [] });
    if (mine.length > 32 || !mine.every(safeRelativePath)) return note('変更範囲をリポジトリ内の相対パスで32件以内に絞ると、検査の見通しが分かります。');
    if (cycle && !canonicalAvailable(ctx)) return note('このサーバーでは、現在、開発サイクルを選べません。');
    const r = ctx && ctx.capabilities && ctx.capabilities.verification_scope;
    if (!r || !Array.isArray(r.planner_prefixes) || !Array.isArray(r.manifests)
        || ![...r.planner_prefixes, ...r.manifests, r.impact_manifest, r.scripts_prefix, r.cycle_script, r.build_script,
          r.cargo_config_dir, r.toolchain_prefix].every(p => typeof p === 'string' && p)) {
      return note('サーバーから検査の対象範囲を取得できません。');
    }
    const dirs = cycle ? r.planner_prefixes.map(p => p.replace(/\/$/, '')) : [];
    const files = cycle ? [r.impact_manifest] : [];
    if (resident && cycle) {
      files.push(r.cycle_script, ...r.manifests);
      dirs.push(r.cargo_config_dir);
    }
    // A directory in the form may cover only a few restricted paths.
    // Name those paths rather than declaring the entire directory blocked.
    const inputs = new Set([...scopesMeet(mine, dirs), ...files.filter(f => covers(mine, f))]);
    if (resident) {
      for (const path of mine) {
        const parts = path.split('/'), name = parts[parts.length - 1];
        const restricted = cycle ? path.startsWith(r.toolchain_prefix)
          : r.manifests.includes(name) || name === r.build_script || parts.includes(r.cargo_config_dir) || name.startsWith(r.toolchain_prefix);
        if (restricted) inputs.add(path);
      }
    }
    const scripts = resident && cycle ? scopesMeet(mine, [r.scripts_prefix.replace(/\/$/, '')]).filter(p => !inputs.has(p)) : [];
    const warnings = [];
    if (inputs.size) warnings.push({ paths: [...inputs].sort(), text: 'は検査の仕組みに関わります。変更する場合は手動での検査が必要です。' });
    if (scripts.length) warnings.push({ paths: scripts, text: 'を変えると、この画面からは起動検査を実行できません。必要なときは手動で確認してください。' });
    // A resident cannot amend the evaluator's inventory. Explain the
    // owner's separate review even when a parent scope also covers tests.
    const ledger = resident && cycle && [r.kernel_source, r.kernel_build].every(p => typeof p === 'string' && p)
      ? [...new Set([...scopesMeet(mine, [r.kernel_source]), ...(covers(mine, r.kernel_build) ? [r.kernel_build] : [])])]
        .filter(p => !inputs.has(p) && !scripts.includes(p)) : [];
    if (ledger.length) warnings.push({ paths: ledger, text: 'を変えると、カーネルの台帳も確認が必要です。台帳を更新する場合は、所有者が手元で差分全体を確認して再検査します。' });
    const other = mine.some(p => !inputs.has(p) && !scripts.includes(p) && !ledger.includes(p));
    let text = '';
    if (other) {
      const intro = warnings.length ? '上記の場所を変えない場合の見通しです。' : '';
      if (!cycle) text = intro + '隔離した環境で cargo test を実行します。OSの起動は確認しません。';
      else if (!resident) text = intro + '必要な検査は差分で決まります。OSの起動など、隔離の外で行う検査が必要なら、この依頼の検証はそこで止まります。';
      else text = intro + '必要な検査は差分で決まります。隔離内の検査が1件以上あり、すべて通ると、残った起動検査などは所有者が1回ずつ許可できます。';
    }
    return { text, warnings };
  }
  function forecastQuery(paths, profile, resident, ctx) {
    if (!resident || profile !== CANONICAL || !canonicalAvailable(ctx)
        || !ctx.capabilities || ctx.capabilities.verification_preview !== true) return null;
    return Array.isArray(paths) && paths.length && paths.length <= 32 && paths.every(safeRelativePath)
      && new Set(paths).size === paths.length ? paths.slice() : null;
  }
  const ROUTES = ['isolated_only', 'outside', 'manual', 'unknown'];
  const ROUTE_LABELS = ['隔離内のみ', '隔離外も必要', '手動で確認', '未判定'];
  const WHY = new Map([
    ['isolated', ['isolated_only', '隔離内の検査だけを予定しています。']],
    ['os', ['outside', '隔離内の検査の後に、OS上での確認が必要です。']],
    ['host', ['outside', 'このMacでの検査も必要です。実行時に確認を求めます。']],
    ['evaluator', ['manual', '検査の仕組み自体が変わるため、別の場所で検査してください。']],
    ['scripts', ['manual', 'scripts/ の変更では、隔離外の検査をこの画面から実行できません。']],
    ['no_isolated_gate', ['manual', '隔離内で実行できる検査がないため、別の場所で検査してください。']],
    ['unplanned', ['unknown', '必要な検査をまだ決められません。']],
  ]);
  function forecastGatesValid(row) {
    const ids = new Set();
    for (const g of row.gates) {
      if (!g || typeof g.id !== 'string' || !/^[a-zA-Z0-9_.-]{1,128}$/.test(g.id) || ids.has(g.id)
          || typeof g.isolated !== 'boolean'
          || !(g.package === null || (typeof g.package === 'string' && /^[a-zA-Z0-9_-]{1,64}$/.test(g.package)))) return false;
      ids.add(g.id);
    }
    const inside = row.gates.some(g => g.isolated), host = row.gates.some(g => !g.isolated);
    if ((row.route === 'isolated_only' && (host || row.live)) || (row.route === 'unknown' && row.live)
        || (row.route === 'outside' && (!inside || row.live !== (row.reason === 'os') || (!host && !row.live)))
        || (row.reason === 'no_isolated_gate' && inside)) return false;
    return true;
  }
  function combinedForecast(raw, items) {
    if (!raw || items.length < 2 || items.length > 32 || items.some(i => i.route === 'unknown')
        || !WHY.has(raw.reason) || WHY.get(raw.reason)[0] !== raw.route || raw.route === 'unknown'
        || raw.live !== items.some(i => i.live) || !Array.isArray(raw.gates) || !raw.gates.length
        || raw.gates.length > 8192 || !forecastGatesValid(raw)) return null;
    const seen = new Map();
    let individual = 0;
    for (const item of items) for (const g of item.gates) {
      individual++;
      const old = seen.get(g.id);
      if (old && (old.isolated !== g.isolated || old.package !== g.package)) return null;
      seen.set(g.id, g);
    }
    for (const g of raw.gates) {
      const old = seen.get(g.id);
      if (old && (old.isolated !== g.isolated || old.package !== g.package)) return null;
    }
    return { label: ROUTE_LABELS[ROUTES.indexOf(raw.route)], why: WHY.get(raw.reason)[1],
      live: raw.live, individual, inside: raw.gates.filter(g => g.isolated).length,
      added: raw.gates.filter(g => !seen.has(g.id)).map(g => g.id), gates: raw.gates };
  }
  // A list can narrow a draft. Require every row and the aggregate to agree
  // with the exact request. A name must round-trip through this form's parser.
  function forecastItems(p, query) {
    if (!Array.isArray(p.items) || p.items.length !== p.files || p.files > 512
        || !Array.isArray(query) || !query.length || query.length > 32 || !query.every(safeRelativePath)) return null;
    const named = new Set(), items = [];
    let total = 0;
    for (const row of p.items) {
      if (!row || !safeRelativePath(row.path) || named.has(row.path) || !covers(query, row.path)
          || typeof row.live !== 'boolean' || !WHY.has(row.reason) || WHY.get(row.reason)[0] !== row.route
          || !Array.isArray(row.gates) || (row.gates.length === 0) !== (row.route === 'unknown')) return null;
      named.add(row.path);
      if ((total += row.gates.length) > 8192) return null;
      if (!forecastGatesValid(row)) return null;
      const parsed = pathList(row.path);
      items.push({ path: row.path, route: row.route, live: row.live, gates: row.gates,
        label: ROUTE_LABELS[ROUTES.indexOf(row.route)], why: WHY.get(row.reason)[1],
        selectable: parsed.length === 1 && parsed[0] === row.path });
    }
    return ROUTES.every(k => p[k] === items.filter(i => i.route === k).length)
      && p.live === items.filter(i => i.live).length
      && query.every(q => items.some(i => covers([q], i.path))) ? items : null;
  }

  function forecastSubset(items, chosen) {
    if (!Array.isArray(items) || !Array.isArray(chosen) || !chosen.length || chosen.length > 32) return null;
    const wanted = new Set(chosen);
    if (wanted.size !== chosen.length) return null;
    const picked = items.filter(i => i.selectable && wanted.has(i.path)).map(i => i.path);
    return picked.length === wanted.size && new Set(picked).size === picked.length ? picked : null;
  }
  function forecastView(reply, query) {
    const p = reply && reply.preview;
    const failed = { message: '今は見積もれません。範囲を確かめてから、もう一度お試しください。' };
    if (!p) {
      if (reply && reply.reason === 'planner_unavailable') return { message: 'この版には検査計画を作るためのファイルがそろっていません。' };
      if (reply && reply.reason === 'source_not_admitted') return { message: 'この版のファイル構成では、依頼用のコピーを作れません。' };
      if (reply && reply.reason === 'narrow_scope') return { message: '対象を512ファイル以内、検査の合計が8,192項目以内になるように絞ってください。' };
      if (reply && reply.reason === 'no_tracked_match') return { message: '原本にまだない場所が含まれています。既存のファイルやフォルダだけを指定してください。' };
      if (reply && reply.reason === 'base_changed') return { message: '調べている間に原本が変わりました。もう一度見積もってください。' };
      return failed;
    }
    const rows = ROUTES.map((k, i) => [ROUTE_LABELS[i], p[k], k]);
    if (p.schema !== 'kagiroi.task.verification_preview.v1' || p.role !== 'diagnostic_candidate'
        || p.acceptance_eligible !== false || p.release_proof !== false
        || typeof p.base !== 'string' || !/^(?:[a-f0-9]{40}|[a-f0-9]{64})$/.test(p.base)
        || ![p.files, p.live, ...rows.map(r => r[1])].every(n => Number.isSafeInteger(n) && n >= 0)
        || p.files === 0 || rows.reduce((s, r) => s + r[1], 0) !== p.files || p.live > p.outside + p.manual) return failed;
    const items = query ? forecastItems(p, query) : null;
    if (query && !items) return failed;
    const combined = items && combinedForecast(p.combined, items);
    if (items && p.combined != null && !combined) return failed;
    return { base: p.base, items, combined, title: '原本 ' + p.base.slice(0, 9) + ' の' + p.files + 'ファイルを個別に見積もりました。', rows,
      note: (p.live ? 'このうち' + p.live + '件はOS上の検査も必要です。' : '')
        + '検査はまだ実行していません。複数の変更をまとめると、必要な検査が変わる場合があります。' };
  }

  // The warning beside the scope of a new Task that an open one may write
  // too, or null. It decides nothing and blocks nothing.
  function scopeWarning(paths, tasks) {
    const mine = (paths || []).map(p => String(p).trim().replace(/\/+$/, '')).filter(Boolean);
    const met = (tasks || []).map(t => ({ task: t, places: scopesMeet(mine, openScope(t) || []) })).filter(x => x.places.length);
    if (!met.length) return null;
    return { items: met.slice(0, 3).map(x => Object.assign({ id: x.task.task_id, title: titleOf(x.task.request.intent) }, placesOf(x.places))), more: Math.max(0, met.length - 3),
      text: '同じところを両方が変えると、あとから終わる方が合わなくなることがあります。このまま頼むこともできます。' };
  }
  // Whether the list holds anything the answer could be about.
  const integrationWanted = tasks => (tasks || []).some(t => t.state === 'completed') || (tasks || []).filter(openScope).length > 1;
  // When to ask: only while the part is on screen, for a list that changed
  // since the last answer or an answer that was not finished. The server
  // keeps an unfinished check for 60 s, so asking sooner brings nothing.
  const INTEGRATION_AGAIN = { checking: 3000, incomplete: 61000, failed: 61000 }, INTEGRATION_APART_MS = 5000;
  function integrationDue(o) {
    if (!o.visible || o.busy || !o.wanted) return false;
    if (!o.last) return true;
    const wait = o.last.generation !== o.generation ? INTEGRATION_APART_MS : INTEGRATION_AGAIN[o.last.status];
    return wait !== undefined && o.now - o.last.at >= wait;
  }
  // The part as the page draws it, or null when there is nothing to say: no
  // accepted branch waits and no two open Tasks meet. `o`: now, renewing (a
  // newer answer is on its way), failed (the last request brought none).
  function integrationModel(view, tasks, o) {
    const opt = o || {};
    if (!view) return opt.failed || opt.renewing ? { mark: ['dotted', 'amber'], text: '承認した変更どうしが合うかを、' + (opt.failed ? '読めませんでした。' : 'いま調べています。'), names: [], more: 0, when: null, note: null, groups: [], hand: null, foot: null } : null;
    const together = view.together || null, accepted = view.accepted || {}, over = view.overlaps || {};
    const waiting = (view.branches || []).filter(b => b.state !== 'in_head');
    // Those beyond the limit: without a check, any of them may be waiting.
    const beyond = Number(together ? accepted.not_shown_not_in_head : accepted.not_shown) || 0, all = waiting.length + beyond;
    const pairs = over.pairs || [], pairsTotal = Number(over.pairs_total) || pairs.length;
    if (!all && !pairsTotal) return null;
    const left = new Map(((together && together.left_out) || []).map(x => [x.task_id, x])), taken = new Set((together && together.tasks) || []);
    // Two Tasks with one title are told apart by the end of their IDs.
    const byId = new Map((tasks || []).map(t => [t.task_id, titleOf(t.request && t.request.intent)])), seen = new Map();
    for (const id of new Set(waiting.map(b => b.task_id).concat(...pairs.map(p => p.tasks)))) { const t = byId.get(id); seen.set(t, (seen.get(t) || 0) + 1); }
    const name = id => { const t = byId.get(id); return { id, title: !t ? '一覧にない作業（…' + id.slice(-6) + '）' : seen.get(t) > 1 ? t + '（…' + id.slice(-6) + '）' : t }; };
    const row = (id, say, x) => Object.assign({ tasks: [name(id)], say }, placesOf(x && x.paths, x && x.paths_total));
    const apart = [], moved = [], unsure = [];
    let fits = 0;
    for (const b of waiting) {
      const id = b.task_id, x = left.get(id);
      if (b.state === 'conflicts_with_head') apart.push(row(id, ['いまの原本とぶつかります'], b));
      else if (b.state === 'ref_missing') moved.push(row(id, ['branchがなくなっています。合うかは分かりません']));
      else if (b.state === 'ref_moved') moved.push(row(id, ['branchの先が、承認した変更と違います。合うかは分かりません']));
      else if (b.state === 'fits_head' && x && x.reason === 'conflict') apart.push(row(id, x.collides_with ? [name(x.collides_with.task_id), 'とぶつかります'] : ['一緒に入れる変更のどれかとぶつかります。相手は調べきれていません'], x));
      else if (b.state === 'fits_head' && taken.has(id)) fits++;
      else unsure.push(row(id, [b.state === 'fits_head' ? '原本には入ります。ほかの変更と一緒に入るかは、まだ分かりません' : uncheckedText(b.reason).replace(/。$/, '')]));
    }
    const groups = [], group = (id, label, unit, count, rows, notes) => { if (count) groups.push({ id, label, unit, count: count + unit, rows, notes: notes.filter(Boolean) }); };
    group('apart', '合わない', '件', apart.length, apart, [[...left.values()].some(x => x.collides_with) ? 'ぶつかる相手は1つだけ出しています。ほかにもあるかもしれません。' : null]);
    group('moved', 'branchが変わった', '件', moved.length, moved, []);
    // Where nothing was checked, the first line says so for all of them.
    if (together) group('unsure', 'まだ分からない', '件', unsure.length + beyond, unsure, [beyond ? (unsure.length ? 'ほかに' : '') + beyond + '件は、一度に調べる数を超えたため、調べていません。' : null]);
    group('overlap', '進行中の重なり', '組', pairsTotal, pairs.map(p => Object.assign({ tasks: p.tasks.map(name), say: ['どちらも変えられる場所'] }, placesOf(p.places, p.places_total))),
      ['止めてはいません。あとから終わる方が、合わなくなることがあります。', pairsTotal > pairs.length ? 'ほかに' + (pairsTotal - pairs.length) + '組あります。' : null]);
    const of = fits < all ? '承認した変更 ' + all + '件のうち、' : '承認した変更 ', again = '1分ほどあとに調べ直します。';
    const text = !all ? null
      : view.status === 'checking' ? '承認した変更 ' + all + '件が合うかを、いま調べています。まだ分かりません。'
      : !together ? '承認した変更 ' + all + '件が合うかは、まだ分かりません。' + uncheckedText((waiting[0] || {}).reason) + again
      : (fits > 1 ? of + fits + '件は、ぶつからずに原本へまとめて入れられます。' : fits ? of + '1件は、ぶつからずに原本へ入れられます。' : '承認した変更 ' + all + '件のうち、ぶつからずに原本へ入れられると分かったものは、まだありません。')
        + (view.status === 'checked' ? '' : '調べ残しがあります。' + again);
    const mark = view.status !== 'checked' || !together ? ['dotted', 'amber'] : fits === all ? ['solid', 'green'] : ['triangle', 'amber'];
    const ready = [...taken].map(name), when = view.checked_at_unix_ms ? whenOf(view.checked_at_unix_ms, opt.now) + ' に調べた結果' : null;
    const c = view.candidate, before = when ? '下は ' + when + 'です。' : '下は前の答えです。';
    return { mark, text, names: ready.slice(0, 3), more: Math.max(0, ready.length - 3), when, groups,
      note: opt.failed ? '新しい答えを読めませんでした。' + before : opt.renewing ? 'いまの状態で調べ直しています。' + before : null,
      hand: c && ready.length ? { names: ready, commands: c.commands.join('\n'), verify: c.verify, tree: c.tree,
        text: 'あなたがターミナルで実行します。原本の隣に新しいフォルダとbranchを作り、この' + ready.length + '件を順に入れます。この画面は何も実行せず、pushもしません。入れたあとに動くかは調べていないので、次に内容を照合します。',
        check: 'この1行を実行し、結果と下の値が一致することを確認してください。',
        next: '一致したら、同じコミットを検査用の独立した作業場所で開き、統合検査を通してください。ブランチを作った段階では、稼働中のOSは変わりません。更新を届けた後も、OSの「更新」画面で適用を確認してください。' } : null,
      foot: Number(view.unverifiable_records) ? '読めない記録 ' + view.unverifiable_records + '件は、ここに入れていません。' : null };
  }

  // ---- What waits behind an unknown result, in words for the owner's record.
  function resolutionSentence(operation, outcome, effect) {
    const o = RESOLVE_OUTCOMES.find(x => x.id === outcome), e = RESOLVE_EFFECTS.find(x => x.id === effect);
    if (!o || !e) return null;
    const what = operationWord(operation);
    return '『' + what + '』は' + { succeeded: '成功していて', failed: '失敗していて', cancelled: '止まっていて', expired: '期限切れで' }[outcome] + '、' + { none: 'ファイルへの作用はなかった', partial: '一部だけ作用した', committed: 'ファイルへ作用した' }[effect] + '、とあなたが記録します。あとから変えられません。';
  }
  // Whether a review names the version that is saved now, and what must be
  // said beside it before the owner decides.
  function reviewCheck(task) {
    const r = reviewOf(task), ext = (task && task.external) || {};
    if (!r) return { ok: false, text: null };
    const v = verificationAt(task);
    if (Number.isInteger(ext.workspace_revision) && r.revision !== ext.workspace_revision) return { ok: false, text: '検証に合格したのは版' + r.revision + 'です。いまは版' + ext.workspace_revision + 'です。' };
    if (v.id !== 'passed') return { ok: false, text: 'いまの版の検証は「' + v.label + '」です。' };
    return { ok: true, text: r.evaluatorTouched ? 'この検証は、検証の材料そのものが変わっています。' : null };
  }

  window.KagiroiTaskView = Object.freeze({
    goalChoices, goalGroups, capabilityModel, capabilityOf, capabilityUsable, agentContract, startMode, startSteps, usageTerms,
    SCOPE_TEXT_MAX, DRAFT_TEXT_MAX, sessionKeep, sessionRestore, scopePaths, createPoller, POLL_MS, composingKey, sentenceOf, titleOf, TITLE_MAX, nowOf, reflectionOf,
    TERMINAL, stopPending, isCanonical, STEPS, AGENT_STEPS, CANONICAL_LANE_STEPS, CANONICAL_TAIL, canonicalSteps, isAgentTask,
    OUTCOMES, REFLECT_LABELS, expectedExit, RECORDED_OUTCOME, judge, recordedSteps, analyze,
    STEP_RESULT, verificationOf, evaluationOf, approvalVerificationText, cycleSentence,
    CANONICAL, CARGO, canonicalAvailable, shownProfile, profileOptions, profileRefusal,
    shownModel, modelChoices, modelRefusal, modelOf, MODEL_COMPARISON, acceptedSentence, storageWait, closeoutOf,
    CODEX, CLAUDE, adapterName, adapterList, selectedAdapter, adapterContext, adapterOfContext, adapterOfTask, agentLive, pinRequest, pinnedWork,
    unreadableRecord,
    RESIDENT_SCHEMA, LOCAL_TEST_PROVIDER, isResidentTask, pathList, safeRelativePath, residentCreate, residentCreateRefusal,
    writerBinding, residentCollaboration, residentTimeline, TIMELINE_FILTERS, candidateOf, failureLines, residentScope, presencePanel, residentState,
    residentExecutor, SCOPE_NOTE, timeLeft, INVITABLE, teamInvites, invitationOptions, invitationRequest, invitationView, admissionsOf,
    hiddenMarks, hiddenCount, hiddenWarning, diffHeaderPath, residentDraft, startHoldsOf,
    scopeWarning, scopePreview, forecastQuery, forecastView, forecastSubset, integrationWanted, integrationDue, integrationModel,
    reviewOf, reviewDiffName, handoffOf, RESOLVE_OUTCOMES, RESOLVE_EFFECTS, resolutionRequest, resolutionSentence, reviewCheck,
    lastExecuteOf, approveEnabled, admissionUnchanged, residentFacts,
    RESIDENT_PROVIDERS, providersFor, admissionApproval, GENERATION_CLOSING_MS, START_MIN_MS, serverGeneration,
    clockOf, whenOf, agoOf, tagOf, stampDots, provenanceOf, PROVENANCE, permitOf, permitsOf, permitState, rosterSentence, rosterChip, decisionsOf, DECISIONS,
    ladderOf, LADDER, connectionLine, pathOf, guideModel, GUIDES, GUIDE_PLACES, guideKindOf, guideOwns, guideHeard, nextName, localSteps, WORK_ASK, INTENT_NOTE, proposalDraft, proposalsModel, proposalRequestId, startGate, reachOf, reachedStage, activityOf, confirmationMatches, targetOf, loopbackHost, nameClash, signingSheet, bootCheckBinding, fixedDiffOf, bootHoldText, diffFacts, writerUnchanged,
    stopReceipt, stopLevelsOf, stopDefault, STOP_LEVELS, handoverOf, writersByVersion, lostAnswer, LOST_WAIT_MS, isDetail, isPractice, PRACTICE, canOf, cannotOf, grantSentence, observedAt, operationWord,
  });
})();
