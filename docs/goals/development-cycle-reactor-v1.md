---
doc_id: GOAL-KAGIROI-DEVELOPMENT-CYCLE-REACTOR-V1
type: goal
status: active
title: Kagiroi Development Cycle Reactor V1
owner:
  - architecture
  - autogenesis
  - devex
  - proof
  - xtask
version: 2026-07-11
source_of_truth: docs/goals/development-cycle-reactor-v1.md
applies_to:
  - tools/kagiroi_broker/**
  - crates/autogenesis_core/src/schema.rs
  - xtask/src/env/build_env.rs
  - xtask/src/cmd/build.rs
  - xtask/src/cmd/autogenesis/**
  - xtask/src/main.rs
  - tools/mcp_bridge/src/lib.rs
  - docs/goal.md
  - docs/README.md
  - docs/ops/runbooks/workflow-gates.md
related_tests:
  - scripts/tests/**
  - crates/autogenesis_core/src/schema.rs
  - xtask/src/env/build_env.rs
  - xtask/src/cmd/autogenesis/development_cycle.rs
  - xtask/src/cmd/autogenesis/development_cycle_failed_archive.rs
  - xtask/src/cmd/autogenesis/tests.rs
  - xtask/src/cmd/autogenesis/gate_plan.rs
  - xtask/src/cmd/doc_governance.rs
  - tools/mcp_bridge/src/lib.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: local-canonical-development-cycle-v1
  artifact_root: out/reactor/development-cycle-v1
replaced_by: null
generated_from: null
v1_closeout_requires_p2: false
release_proof: false
acceptance_eligible: false
---

# Kagiroi Development Cycle Reactor V1

## Objective

Kagiroi の変更を、毎回別々の手動 command へ分岐させず、同じ source
generation と goal digest に束ねた一つの local development cycle として実行する。
高速化は検証省略ではなく、不要な再ビルド、固定待機、重複実行、stale result、
壊れた artifact の再利用をなくすことで達成する。

標準入口は次とする。

```bash
out/broker/bin/kagiroi-broker --scope dev-cycle --execution-class authority-free-local-diagnostic --timeout-secs <n> -- \
  cargo run --package xtask -- dev --changed \
  --artifact-dir out/reactor/development-cycle-v1
```

clean checkout の初回だけは、cold compile と warm interactive loop を混同しない。
test profile の prewarm だけでは dev/check profile は温まらないため、最初の interactive
cycle 前に次を一度だけ実行する。これは bootstrap であり30秒SLOの成功sampleには数えない。

```bash
out/broker/bin/kagiroi-broker --scope dev-cycle-bootstrap-build --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- \
  cargo build --package xtask
out/broker/bin/kagiroi-broker --scope dev-cycle-bootstrap-check --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- \
  cargo check --workspace
```

以後は canonical `xtask dev --changed` だけを反復し、cold bootstrap が必要な状態を
通常sampleとしてpassさせない。

この cycle は GitHub Actions に依存しない。CI の有無や結果を、手元の受入の条件にしない。
workflow の構成は `docs/ops/runbooks/github-actions-posture.md` を参照する。

## Non-Goals And Proof Boundary

- development speed artifact を release proof にしない。
- diagnostic fallback、stdout、serial text、screenshot、process exit 0 を acceptance にしない。
- governed release input や approval を自動生成しない。
- Kernel に build、goal、queue、retry、cache policy を入れない。
- raw secret、token、credential、nonce を argv、receipt、cache keyへ保存しない。
- NetworkOS の stateful hot-swap を V1 の完了条件にしない。

すべての V1 artifact は `release_proof=false` を保持する。

## Root-Cause Contracts

### 1. BuildInputContractV1

環境変数を次へ分類する。

```text
compile_time_public
runtime_config
diagnostic
secret_ref
```

global `RUSTFLAGS` と build cache key に入れてよいのは明示 allowlist 済み
`compile_time_public` だけとする。RemoteOps port、token、session、nonce、
credential は runtime input とし、変更しても rustc invocation を発生させない。
RemoteOps 認証は `KAGIROI_REMOTE_OPS_TOKEN_FILE` の内容を machine-local keyed
HMACでflight identityへbindし、raw token、個別digest、file pathをreceiptへ
保存しない。external reference は `${HOME}/.config/kagiroi/remote_ops/token.hex` または
明示した別の absolute secure path に限定し、regular、current-user-owned、
non-symlink、permission exactly `0600`、exact 32 ASCII hexadecimal payload を
broker が rooted descriptor で検証する。authority-free build と source fence の後、
allowlist 済み exact runtime consumer への一時投影直前にも file identity を再確認する。
singleflight と compiler-side process は authority FD を継承せず、serial、depfile、
target/session JSON、run artifact、defaultから復元しない。

### 2. ExecutionDeadlineV1

各 command は wall、active/awake、suspended durationを区別する。host sleep、
watchdog loss、deadline超過は pass ではなく typed blocked で閉じる。

```text
Running -> Completed
Running -> DeadlineExceeded -> CleanupStarted -> CleanupComplete -> Blocked
Running -> HostSuspended -> CleanupStarted -> CleanupComplete -> Blocked
```

### 3. EvidenceVerdictV1

`acceptance_eligible` 単独で判定しない。最低限、evidence class、verdict scope、
role、verdict、lane、source generation、artifact digestを同時に検証する。
`role=diagnostic_fallback` は常に acceptance 不可とする。

### 4. ChildExecutionVerdictV1

親 process は exit status だけを信頼しない。typed status、blocked、blocking
reason、artifact digest、source generation、lane、strictnessを読み、stale、
missing、schema mismatchをfail-closedにする。

### 5. GoalCurrentV1

巨大な human Markdown の固定見出しparseを実行時制御に使わない。
`docs/goal.md` とこのgoalから、digest-boundなcurrent goal projectionを生成する。
product/release blockerとdevelopment-cycle blockerは別fieldで保持する。

### 6. DevelopmentCycleV1

一つのcycleは次を同じidentityに束ねる。

```text
goal_current
source_snapshot
impact
preflight
gate_plan
build_or_cache
test
target_or_typed_blocked
guest_verdict_or_not_required
review_decision
cleanup
```

各phaseはstarted/finished/duration/status/artifact/blockerを持つ。

### 7. BuildFlightBrokerV1

- 同じaction keyかつ同じsource generationは既存flightへjoinする。
- 異なるmutating resourceはqueueする。
- leaseはresourceごとのmonotonic epochでfenceする。
- result publish前にsource generationを再照合する。
- stale resultはcache、queue、target ledgerへ反映しない。
- artifact publishはtmp、fsync、rename、directory fsyncの順で行う。

### 8. ArtifactLifecycleV1

成功、失敗、timeout、interruptの全経路でcleanup receiptを生成する。
RAM backing、temporary image、ephemeral secret projection、port leaseはowner generationへbindし、
終了後に残存させない。削除applyは明示authorizationを要し、dry-runを既定とする。

## Implementation Order

### P0 Truth And Safety

- [x] runtime-only envをcompiler fingerprintから分離する。
- [x] receipt argvをredactし、secret refだけを記録する。
- [x] sleep-aware deadlineとpostconditionを実装する。
- [x] `EvidenceVerdictV1`と`ChildExecutionVerdictV1`を実装する。
- [x] diagnostic fallbackのacceptance昇格経路を閉じる。
- [x] `GoalCurrentV1`を生成し、旧固定見出しparseを廃止する。

### P1 Canonical Fast Cycle

- [x] `xtask dev --changed`を実装する。
- [x] `DevelopmentCycleV1` phase ledgerを生成する。
- [x] impact-selected gateだけを実行する。
- [x] service-local変更はprepare once、`--no-build` liveを既定にする。
- [x] 通常diagnostic laneをstructured terminal eventで終了する。
- [x] strict/endurance laneの観測windowを別contractにする。

### P1 Coordination And Durability

- [x] identical flight join、resource queue、source-generation cancellationを実装する。
- [x] work queueへlease epoch、heartbeat、intent/result journalを追加する。
- [x] closeout verdict検証前にcompletedを書かない。
- [x] build/action cacheをcontent digestとtoolchain digestへbindする。
- [x] cleanup/retention/GC dry-runをcycle closeoutへ接続する。

### Post-V1 Nonblocking Follow-up

- [ ] real XChan2 frontier collectorを接続する。
- [ ] NetworkOSはshadow replay、新規connection routing、drainの順で拡張する。
- [ ] Cargo timings、linker/codegen、sccache、nextestは同一baselineでA/B判定する。

## Acceptance SLO

| SLO | V1 threshold |
| --- | ---: |
| receipt / phase coverage | 100% |
| host sleepまたはdeadline超過がpassになる件数 | 0 |
| runtime port/tokenだけを変えたときのrustc invocation | 0 |
| diagnostic roleかつacceptance eligible | 0 |
| stale source result adoption | 0 |
| 通常liveのstructured terminal eventからprocess exit | current sample 5秒以内、20 bound samples後p95も5秒以内 |
| successful service-local live loopの`--no-build`率 | 適用current cycleは100%、20 successful samples後の累積率90%以上 |
| 全invalidated gate/live後のcleanup安定windowで新規orphan RAM backing/unclassified resource | 0 |
| gate executorの最初のgate開始からfirst impacted verification terminal（first feedback after gate start） | current sample 30秒以内、この区間を記録した20 bound samples後p95も30秒以内 |
| broker requestから最初のgate開始（preparation） | current sample 60秒以内（暫定の運用予算） |

2026-11-13に条件を変えた。旧条件はpreparation +
first feedback ≦ 30秒、新条件はpreparation ≦ 60秒かつfirst feedback after gate start ≦ 30秒で、
broker受理から最初のfeedbackまで最大90秒を許す緩和である。60秒は暫定値で、
[preparation reference corpus](../plans/evidence/issue195/runs/cycle-timing/preparation-reference-corpus-20261113.json)
（91 cycle、p95 55,790ms、最大70,369ms）は参考データとして残す。controllerのcold build目標
（D4b、15秒）はpreparationの内訳として別に管理する。broker requestからfirst impacted
verification terminalまでと、broker requestからそのattemptのSLO評価までの時間は
`timing_split`に記録し、判定の開始点を動かして待ち時間を隠さない。機能gateが全てpassし、
timing SLOだけが未達のcycleは、同じsource generationのperformance-only re-evaluation
（同じcycleの新しいattempt）で測り直せる。手順と拒否条件は
[workflow-gates.md](../ops/runbooks/workflow-gates.md#common-baseline)に従う。

通常のdirty development cycleは開始前から存在したresourceを勝手に削除しないが、
このexecution goalの`complete_local_development_cycle` closeoutに使うclean snapshotは
`preexisting_unclassified=0`、`final_unclassified=0`、`global_cleanup_acceptance_eligible=true`
も必須とする。

## Verification

2026年7月に、変更のないcheckoutで`--changed`を付けずに全体を一度通した。ローカルの検査8件に
すべて合格し、broker requestからfirst impacted verification terminalまで5,654ms、
structured terminalからprocess exitまで367msだった。そのときのcycleの記録は公開していない。
上の表のp95と累積率は、当時まだsampleがなく、満たしたとは確かめていない。
同じ時期に、cacheのない状態から始めた回はfeedbackに142,981msかかり、
`IMPACTED_TEST_FEEDBACK_SLO_NOT_MET`になった。

`current.json` は受け入れたlocal cycle専用である。native host の
`same_posix_session` closeout は acceptance authority を持たないため、同じ path / schema を
再利用せず、`broker-process-exit-current.json` の
`kagiroi.build_flight_broker.development_cycle_diagnostic_pointer.v1` にだけ terminal-bound
diagnostic frontier を発行する。両 pointer の dual-read、暗黙 migration、相互上書きは禁止する。

最低限、次をBuildFlightBroker越しに実行する。broker ownerだけが内部で
singleflight guardを取得する。

```bash
out/broker/bin/kagiroi-broker --scope fmt --execution-class authority-free-local-diagnostic -- cargo fmt --check
out/broker/bin/kagiroi-broker --scope test-build-env --execution-class authority-free-local-diagnostic -- cargo test --package xtask build_env -- --nocapture
out/broker/bin/kagiroi-broker --scope test-development-cycle --execution-class authority-free-local-diagnostic -- cargo test --package xtask development_cycle -- --nocapture
out/broker/bin/kagiroi-broker --scope test-gate-plan --execution-class authority-free-local-diagnostic -- cargo test --package xtask gate_plan -- --nocapture
out/broker/bin/kagiroi-broker --scope test-goal-current --execution-class authority-free-local-diagnostic --timeout-secs 600 -- cargo test --package xtask goal_current -- --nocapture
out/broker/bin/kagiroi-broker --scope doc-index --execution-class authority-free-local-diagnostic -- cargo run --package xtask -- docgen doc-index
out/broker/bin/kagiroi-broker --scope doc-lint --execution-class authority-free-local-diagnostic -- cargo run --package xtask -- check doc-lint
out/broker/bin/kagiroi-broker --scope boundary-policy --execution-class descendant-contained -- cargo run --package xtask -- check boundary-policy
git diff --check
```

live targetが利用できない場合は、non-strict cycleがtyped blocked artifactを生成し、
strict cycleがfail-closedすることを確認する。typed blockedは実装完了を意味しない。

## Rollback

- code rollback anchorはreviewed git diffまたはcommitとする。
- cache、queue、target mutationはcycle id、source generation、lease epochを記録する。
- new canonical入口に問題がある場合も旧pathをacceptanceへ昇格せず、diagnostic
  compatibility pathとしてのみ残す。
