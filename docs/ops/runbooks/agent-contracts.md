---
doc_id: OPS-RUNBOOK-AGENT-CONTRACTS
type: runbook
status: active
owner:
  - xtask
  - docs
version: 2026-09-progressive-instructions-v1
source_of_truth: docs
applies_to:
  - AGENTS.md
  - docs/ops/runbooks/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
  - xtask/src/cmd/boundary_policy.rs
supersedes: []
validated_at:
  commit: pending
  ci_job: pending-local-instruction-verification
replaced_by: null
generated_from: null
---
# Agent Contracts

この runbook は AGENTS.md から必要時に参照する詳細である。下の trigger に該当する操作の前に、その節を読む。全節を毎回読む必要はない。実行 command と変更種別の必須 gate は [workflow-gates.md](workflow-gates.md) を使う。

## Execution custody
Trigger: cargo / xtask / QEMU の build-test-run、execution class の実装・選択・変更。まず以下の共通制約を読み、auth / guest workload / retirement がある場合はその節も操作前に読む。

- `BuildProcessCustodianV1` の `containment_scope=same_posix_session` は、macOS / Linux とも current caller `BuildFlightBrokerV1.BuildSingleflightV1` の authority-free local diagnostic 専用である。`terminal_clean` は同一 POSIX session が空であることだけを示し、全 descendant の終了、OS containment、local acceptance、release proof を示さない。
- broker の実行 class は `--execution-class authority-free-local-diagnostic|descendant-contained|qemu-guest-contained|containerization-guest-contained` を必須とし、既定値、推測、ambient fallback を持たせない。class は action identity と semantic flight に bind し、異なる class の join を禁止する。missing / unknown / duplicate / unsupported class は child、custodian、singleflight、authority projection を起動する前に blocked とする。
- generic native host execution が実装するのは `authority-free-local-diagnostic` だけである。成功時も `BuildFlightBrokerTerminalV2` は `status=done`、`blocked=false`、`exit_code=0` と `acceptance_eligible=false` を両立させ、exact sibling `NativeSamePosixSessionDiagnosticV1` を digest-bind する。TerminalV2 を後から acceptance authority に再昇格しない。`qemu-guest-contained` は generic native execution や host descendant containment の例外ではなく、下記の direct QEMU guest workload 専用 class とする。
- 候補を差分としてデータ適用した checkout で正規 DevelopmentCycleV1 を回す経路は、`out/cargo/debug/xtask dev --isolated-candidate-execution seatbelt-cargo` だけとする。broker がこの prebuilt xtask を cycle owner として認めるのは、その checkout の封印済み `PrebuiltXtaskMaterialization` が current で、生産時の source generation が commit 済み HEAD の clean generation と一致する場合（`PrebuiltIsolatedCycleOwnerV1`）に限る。認めない場合は、子を1つも起動する前に flight を `custody_initialization_failed`（blocked、exit 78）で止め、理由を stderr の `development_prebuilt_owner_not_admitted=` に出す。broker context は所有する子のすべてに渡るため、cycle custody を与えないだけでは止まらない。候補コードを実行する gate は、index tree の `.git` なし私有コピー上で Rust/Cargo Seatbelt の分離 lane だけで実行する。分離できない gate は `CANDIDATE_EXECUTION_NOT_ISOLATABLE` で blocked にし、host 実行へ fallback しない。class は `authority-free-local-diagnostic` のままで、acceptance / release proof を与えない。
- release / strict / governed conversion、RemoteOps token/internal authority、または host descendant containment を要求する caller は `descendant-contained` を指定し、対応する OS-backed execution domain が active でない限り、最初の child / exec / authority projection より前に blocked とする。`qemu-guest-contained` は、認証情報を渡さない固定の GPU 試験だけに使う。診断の class へ黙って切り替えることは禁止する。

### Direct QEMU custody
Trigger: `qemu-guest-contained` の実行、class の rollback / 削除。

この class で起動できるのは、[固定の GPU 試験](workflow-gates.md#fixed-mac-graphics-guest-workload)の `dawn-virgl-shared capture` だけとする。Cargo、shell、呼び出し側が渡す QEMU の引数、TCG は使えない。
人が画面で操作する `xtask run --desktop` はこの class の対象外で、`authority-free-local-diagnostic` の開発診断として実行する。同じ provider の QEMU を使うが、その画面や成功を graphics の合格根拠にしない。

- `qemu-guest-contained` の rollback は、この class を pre-exec blocked に戻すだけとし、ほかの class の意味を変えない。

### Containerization custody
Trigger: `descendant-contained` の固定 VM 入口、または `containerization-guest-contained` の変更、rollback。

- Apple Containerization の VM で動かすのは、[境界検査の固定入口](workflow-gates.md#contained-boundary-policy)だけとする。class は `descendant-contained`、`containment_scope=containerization_guest_workload_only`、`host_descendant_containment_claim=false` に固定する。署名した host controller は VM の外の control plane であり、containment の対象に含めない。
- `containerization-guest-contained` で実行できる workload は、今はない。指定した command は VM を起動する前に拒否し、ほかの class へ切り替えない。
- rollback は、固定入口を VM の起動前の blocked に戻すだけとし、ほかの class の意味や fallback を変えない。

### Native retirement
Trigger: native host mutable execution の cutover / 削除、replacement domain の admission。

- Linux は `LinuxCgroupExecutionDomainV1` の P0、negative corpus、atomic cutover、caller-zero、rollback floor が成立するまで診断専用とする。macOS の試作 `MacVzExecutionDomainV1` は 2026-12-24 に退役した。置き換える隔離ができるまで、macOS も診断専用のままとする。cutover 後は native host mutable execution を削除し、unavailable / degraded 時も legacy fallback を復活させない。

### RemoteOps authority handoff
Trigger: RemoteOps token / internal authority を扱う command または handoff の変更。

- brokerへraw secret/tokenをargvまたはambient envで渡さない。RemoteOps の唯一の外部入口はmode `0600`の`KAGIROI_REMOTE_OPS_TOKEN_FILE`であり、brokerだけが検証しkeyed-HMAC identityへbindする。unlink済みread-only FDの投影は、authority-free buildとsource fenceの後に検証済み`xtask` / `mcp-kagiroi-bridge` runtime consumerだけに行う。singleflight、cargo、rustc、linker、build script、joinerに元path/raw env/authority FDを渡さず、typed consumerは検証開始時に`FD_CLOEXEC`を設定する。これは任意のsame-euid processから外部`0600` pathを隔離する主張ではない。

## Development loop
Trigger: Autogenesis / DisplayOS / OrchestratorOS / hello_world / RemoteOps / QEMU の開発。docs-only / release-strict は [workflow gate matrix](workflow-gates.md#gate-matrix) で該当 gate を選ぶ。

- `docs/goal.md` は agent が読む・照合する対象ではない。ただし canonical cycle の goal_current phase、`check`、doc-index / doc-lint、boundary-policy が機械的に読むため、file を消す・改名するとこれらが止まる。
- scope、evidence root、execution window、停止条件を最初に共有した後は、許可済みで可逆な gate / input / build / seal / preflight / 必要な live / 回収を依存順に自律継続する。小変更ごとの統合担当承認や同じ説明の packet を追加しない。失敗、typed block、未知の effect / outcome、scope / window の変更では停止し、一次 artifact と理由を短く共有する。source / input / identity / authorization の再検証は維持する。
- 途中報告は今回の TerminalV2 / result / typed artifact へ直接リンクする。必要な検証が通ったら許可済み live と回収を先に行い、詳細比較・文書整備・長い closeout の作成を実行前の待ちにしない。broker 外の編集・準備・照合と、省ける段階間待ちは区別する。
- 最初に [開発中の検査](workflow-gates.md#development-checks) の `check` を使う。該当する検査が無いときや検査が止まったときに、開発サイクルや統合の合格と扱わない。
- canonical DevelopmentCycleV1 は、source generation が同一の pass に限り、同じ lane で前の cycle が記録した receipt を照合して、入力を監査した allowlist の gate（host 入力は、試験と同じ規則で解決した tool の実体と受入条件に効く属性を key に入れる）を再利用する（[Same-lane gate pass reuse](workflow-gates.md#same-lane-gate-pass-reuse)）。照合できない記録、別 generation・別 lane の receipt、fail / timeout / blocked は使わず、gate を実行する。同じ key の gate を実行するときは、起動前にその key の旧 pass を耐久的に失効させ（同期の完了まで）、新しい完全な pass でだけ記録し直す。入力は照合の直前と記録の直前に観測し、実行の前後で変わった pass は記録しない。gate の子の環境変数の名前と Cargo 設定の key は allowlist で閉じ、表に無いものがあれば再利用しない。全 gate を流し直すときは `--no-gate-reuse` を付ける。
- local closeout は次の canonical DevelopmentCycleV1 またはタスク固有のより厳しい gate で別に閉じる。DevelopmentCycleV1 が `goal-current -> impact -> preflight(if required) -> minimal gate plan -> live/hotload(if required) -> cleanup -> review` を typed artifact 付きで選択する。通常は manual preflight や単発 QEMU よりこの入口を先に使い、impact が live 不要なら persistent target / QEMU を起動しない。

```bash
out/broker/bin/kagiroi-broker --scope dev-cycle --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- dev --changed --artifact-dir out/reactor/development-cycle-v1
```

- DisplayOS / OrchestratorOS / hello_world の service-local 変更では、通常 rebuild より先に `autogenesis dev-loop --hotload changed` または `dev-hotload build --changed` を試す。DevelopmentCycleV1 が persistent target、`dawn-ready` baseline、`--no-build` hotload を選択する dev-service hotload 優先導線である。
- fast path / hotload artifact は開発速度証跡であり、release acceptance / strict presentable-surface acceptance の代替にしない。release closeout / strict acceptance は release-strict path として別に閉じ、closeout conversion と strict verifier を通す。
- 次の場合は fast path を blocked / degraded とし、typed artifact と fallback reason を残して通常 build または release-strict path に切り替える。暗黙に legacy path を pass にしない。
  - kernel / ABI / boot image / shared runtime / xtask の変更。
  - service が dev-hotload 非対応。
  - release acceptance / strict presentable-surface acceptance。
  - hotload preflight の stale / missing capsule / missing guest receipt。
  - persistent target / baseline / RemoteOps / mailbox が unavailable。
- 旧 `xtask run --dev-service-hotload` は Autogenesis dev-loop / target / RemoteOps が unavailable な場合の compatibility diagnostic fallback だけに使う。low-level hotload fallback は次の broker command を使う。

```bash
out/broker/bin/kagiroi-broker --scope dev-hotload --execution-class authority-free-local-diagnostic --timeout-secs 1800 -- cargo run --package xtask -- dev-hotload build --arch aarch64 --changed
```

- host capsule build、screenshot、serial grep、host stdout、Codex self-report は guest acceptance proof ではない。報告には fast path / hotload の利用状況、未使用時の typed reason、generated artifact を記す。

## Runtime and proof
Trigger: runtime / proof failure の調査、contract / transport / scheduling の変更、live closure の判断。この節の該当制約を、runtime scheduling / transport code を変える前に満たす。

### Evidence selection
- Wayland / DisplayOS / RemoteOps / QEMU triage は fast path artifact の後も、KLog2 binary trace / episode、Contract VM audit JSON、presentable-surface runtime stop report / structured runtime artifact、Autogenesis dev-loop / target / hotload / candidate structured artifact、run-meta.json / manifest JSON の順で確認する。
- serial.log を読むのは KLog2 欠落・破損・未生成、boot 前 crash / panic / page fault、service 起動前の boot failure、serial-only marker / legacy-serial compatibility migration、または user 明示要求の場合だけとする。
- 通常は [Runtime Evidence Checks](workflow-gates.md#runtime-evidence-checks) の `logs audit` を使う。低レベル KLog2 調査だけ `logs explain` / `logs render` / `logs query` を使う。
- 次を acceptance path に追加しない: serial.log text、legacy B7 markers、presentable-surface terminal としての WindowReady、timeout survival、screen / frame / screenshot-only success、Wayland lifecycle proof としての DBus progress、artifact completeness proof としての RemoteOps response 単体、local grep / substring match。
- text log 由来の観測は structured event / typed receipt / digest-bound artifact / Contract VM verdict / KLog2 episode に昇格されるまで acceptance eligible ではない。例外の互換診断にも `role=diagnostic_fallback`、`acceptance_eligible=false`、`release_proof=false` を付ける。
- live boot / login / resident runtime の完了には schema 検証済み structured witness、run identity、artifact digest、same-run binding、fail-closed verifier が必要。text marker は diagnostic hint に留め、missing contract / state transition / structured event / artifact transport / completeness condition を先に定義する。

### Contract and architecture
- 同じ系統の runtime blocker が再発したら、文字列 match、scheduler nudge、serial grep、timeout、fallback marker、単発 blocker 変換で直そうとしない。contract / state machine / transport boundary の欠落として扱う。
- 修正前に failure owner の contract、current state / missing transition、transition を示す structured event、その transport / artifact path、completeness / loss / invalidation 条件、acceptance から除外する legacy / fallback path を特定する。答えられない場合は workaround を追加せず、contract を先に作るか拡張する。
- 次は architecture change として、先に plan を書き、contract / state-machine boundary を実装してから局所修正する: 同じ blocker shape が2回、新しい string prefix / marker / grep、transition なしの scheduler nudge、serial.log 依存の acceptance、RemoteOps JSON / UDP bulk evidence、causal evidence なしに timing だけを変更、missing evidence を隠して pass にする変更。
- 新しい `contains(...)` / `starts_with(...)` / substring blocker match、serial marker、scheduler nudge / ready_hint / handoff / yield / cooperate、timeout / retry / reset、fallback path、RemoteOps JSON / UDP bulk evidence、artifact loss の diagnostic log のみへの記録、`acceptance_eligible` のない fallback artifact を含む場合は、contract / state transition / structured event / completeness 条件を先に定義し、Done Report に architecture escalation の要否を記す。
- scheduler nudge / ready_hint / handoff / yield / cooperate を追加する場合は、同じ commit に nudge 前 state、期待する transition、structured event、効かなかった場合の fail-closed / invalidation、test または live artifact を含める。これがない nudge は追加しない。
- 一時 workaround を入れる場合は、同じ commit の `docs/plans/` replacement plan に削除条件、replacement contract、replacement artifact path、acceptance migration step、tests を含める。

### Transport completeness
- RemoteOps JSON / UDP dump を bulk evidence の primary transport にしない。RemoteOps は control plane として artifact stream の open / close / query / ack を担当する。
- KLog2 / presentable-surface bulk evidence は dedicated artifact transport で運ぶ。既定は digest-bound host ACK を持つ XChan2 ArtifactStream。
- primary transport は stream descriptor、chunk sequence、payload digest、host ACK、host ACK 後の guest ACK / consumer cursor advance、loss / invalidation event、completeness report を提供する。これらがない bulk evidence artifact は acceptance eligible にしない。
- RemoteOps `klog2_trace_dump` は明示的に別指定がない限り diagnostic fallback とし、release / strict presentable-surface acceptance の primary artifact transport にしない。
- RemoteOps / NetworkOS stall は、transport state-machine transition と structured evidence event に結びつかない nudge / yield / handoff / probe / reset で直さない。transport FSM、credit / backpressure accounting、structured loss event、artifact stream ACK / digest validation、control / bulk plane 分離で扱う。
- extra serial prints、extra bootstrapping nudges、unbounded retry、`ArtifactStreamInvalidated` なしの reset、structured invalidation なしの queued artifact data drop を追加しない。

### Verification and closure
- contract / transport 変更ではリスクに応じて次を検討する: Positive path、Missing transition、Synthetic edge rejection、Legacy fallback rejection、Loss / invalidation、Reordering / sequence gap、Duplicate event / ACK、Wrong digest / lane、Timeout without serial dependency、Diagnostic fallback cannot change acceptance verdict。
- 同じ lane・同じ source generation の pass の再利用は、診断の重複実行を省くだけである。verdict、acceptance、release proof の扱いを変えず、diagnostic を acceptance / release proof に昇格しない。別 generation の receipt は流用しない。
- runtime / contract / proof の非自明な根本修正の Done Report には以下を含める。該当しない項目はその理由を示し、証跡を埋めるための架空値は作らない。

```text
Contract:
State before:
Missing transition:
Structured event added or consumed:
Artifact path:
Completeness condition:
Invalidation condition:
Legacy/fallback excluded:
Tests added:
Live artifact expected:
Resident session:
Evidence root:
Effect class:
Authorization mode:
Rollback anchor:
Preference/trust/memory mutation:
Negative corpus:
```

## Delegation
Trigger: 独立した有用な調査・実装・レビューを subagent へ委譲する前。単独実行も選択でき、固定の role 数・Dispatch Matrix・spawn-first itinerary は要求しない。

- 分担する場合は scope、allowed_paths、deliverable、verification、stop condition、artifact root を先に明示する。SSOT / active goal / acceptance target は担当する slice に必要なものを共有する。
- 観点は変更に応じて選ぶ: Exokernel / contract / state-machine / transport completeness / rollback、proof-boundary overclaim / diagnostic promotion / hidden fallback、performance / boot / rendering / input / hotload、docs / related_tests / reference matrix。観点ごとの agent 作成を強制しない。
- 同じファイルへの並行書込みを避ける。委譲より直接実装が適切なら、統合担当は allowed paths 内で直接実装してよい。既存変更保護、検証、証跡、rollback anchor、proof boundary は同じ基準で扱う。
- 必要な独立 lane は source-only 開始を優先し、compat rootfs が不要なら `scripts/kagiroi_parallel_workspace.py create` の `--skip-compat-rootfs` を使う。`create` には自 session の `--owner` と有限の `--ttl-hours` を渡し、統合後は `release --owner` で lease を解放する。不要な rootfs / target / Cargo cache を複製しない。
- Rust compile が独立検証に必要なら実施する。検証済みと同内容の統合 gate は、結果の有効範囲と必須 gate 契約を確認し、根拠なく重複実行しない。source / input / execution class の変更で失効する検証は実施する。
- 統合済み・idle の再生成可能な Cargo cache は、exact owner / path、lease / process 不在、KEEP、retained source を照合したうえで、既存の削除権限内の closeout 回収を既定とする。保持するなら次の具体的 consumer と理由を記録する。この規則は source / `.git` / 失敗証跡 / KEEP / active cache の削除権限を拡張せず、stale age や `du` のサイズだけを削除根拠にしない。
- 並行度は独立性と資源に合わせ、user 明示なしに4を超えない。返った slice を順次 review し、schema、allowed_paths、証跡、意味を確認して accept / revise / reject を決める。
- 未完了 subagent を能動的に kill しない。user 明示キャンセル時だけ例外とする。
- substantial な未コミット multi-agent worktree は OS cleanup 対象の `/private/tmp` や一時ディレクトリに置かず、ignored workspace-local `.agents/worktrees/<task>` を使う。開始直後に branch / base HEAD / rollback anchor を記録する。一時 worktree が不可避なら長時間 gate 前に patch または commit の復旧 anchor を作る。

### Subagent result contract
委譲結果は次の短縮 schema で review 可能にする。これは role / output の引継ぎ契約であり、agent self-report は system truth や acceptance proof ではない。

```json
{
  "role": "implementer|verifier|adversarial_reviewer|architecture_reviewer|performance_reviewer|docs_reviewer",
  "status": "done|awaiting_review",
  "blocked": false,
  "blocking_reason": "not_applicable",
  "scope": ["path-or-glob"],
  "changed_files": [],
  "self_check": {
    "commands": [],
    "artifacts": []
  },
  "proof_boundary_check": {
    "release_proof": false,
    "screenshot_only_success": false,
    "serial_grep_only_success": false,
    "host_only_success": false,
    "codex_self_report_only_success": false,
    "diagnostic_promoted_to_acceptance": false
  },
  "rollback_anchor": "git diff / commit / candidate bundle / typed revert plan",
  "recommendation": "accept|revise|reject"
}
```

`blocked=false` の場合、`blocking_reason` は `not_applicable` 固定。
`blocked=true` の場合、`status="awaiting_review"` かつ
`blocking_reason!="not_applicable"` とする。

### Integration review
統合担当は受け入れ前に次を確認する。

- allowed_paths 内であり、user-owned changes を revert していない。
- 証跡と tests または typed blocked artifacts がある。
- proof boundary を越えず、governed strict release input がない限り `release_proof=false` を維持する。
- fallback artifact に `acceptance_eligible=false` があり、screenshot、serial text、host-only smoke、QEMU transport readiness、Codex self-report を acceptance proof に昇格していない。
- mutating path に rollback / restore anchor がある。
- Autogenesis の実装 slice には該当する work item / checklist row / fast path artifact / release-strict artifact が deliverable として明示されている。

## Project memory
Trigger: 現在の source だけで解決しない継続状況・過去の判断・証跡所在が必要なとき。memory の閲覧や更新で作業 scope / authorization を拡張しない。

- `git status --short` の後、ignored `.agents/obsidian-project-memory.md` があれば packet directory を確認する。resolved path はこの checkout の `.agents/project_packets/` 配下に限定し、cloud-backed / network path を拒否する。machine-local config と packet path は commit しない。
- packet 内は目的に応じて `PROJECT_PACKET.md`、`CURRENT_STATE.md`、`OPEN_THREADS.md`、`EVIDENCE_INDEX.md`、`DECISIONS.md`、`DEVLOG.md` の必要な部分を読む。すべてを毎回読む導線にはしない。
- Obsidian は continuity context だけであり、repo AGENTS.md、code、tests、artifacts、commits、strict verifiers が優先する。notes は scope、authorization、acceptance eligibility、governed approval、direct merge、release proof を与えない。
- screenshot、serial logs、host-only artifacts、Codex self-report、Obsidian notes を release proof にしない。
- packet の更新は現在の許可範囲内で、objective / milestone / blocker / proof boundary / durable decision / verification gate / artifact location / reusable failure lesson が変わった substantial work のときだけ検討する。best-effort local memory であり、repo changes / acceptance evidence / release proof ではない。
- review-only/read-only 作業、user が external writes を禁止した場合は更新しない。要約と参照だけを書き、full logs / full diffs / secrets / `.env` / DB dumps / large artifacts を貼らない。
- packet が unavailable / 境界外 / 検証不能なら external fallback を使わず、Kagiroi 作業を止めない。memory update を skip した旨を報告する。

## Reference map
仕様の確認が必要なときだけ、担当する subsystem の文書を読む。

- docs index: `docs/README.md`
- architecture: `docs/architecture/as-is/architecture.md`
- runtime: `docs/architecture/as-is/runtime.md`
- network/ipc: `docs/architecture/as-is/network_ipc.md`
- observability: `docs/architecture/as-is/observability.md`
- remote ops: `docs/architecture/as-is/remote_ops.md`
- UI / DisplayOS: `docs/architecture/as-is/ui_display.md`
- ABI: `docs/specs/abi.md`
- spawn/KEX: `docs/specs/spawn_kex.md`
- dev service hotload: `docs/ops/runbooks/dev-hotload.md`
- roadmap: `docs/plans/roadmap.md`
