---
doc_id: ARCH-TARGET-FUTURE-OS-V1
type: design
status: draft
owner:
  - architecture
  - orchestrator
version: 2026-03
source_of_truth: docs
applies_to:
  - docs/architecture/target/**
  - docs/specs/**
  - docs/ops/runbooks/**
  - docs/reference/samples/**
  - docs/plans/roadmap.md
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes: []
validated_at:
  commit: 5e05d45adac8968f1b57f1d7ca59e70fdc6240aa
  ci_job: manual-docs-governance-2026-03-15
replaced_by: null
generated_from: null
---
# Kagiroi Future OS Line

最終更新: 2026-03-15 (JST)
ステータス: Draft（`1.x` / `2.0` に向けた target appendix）

## 1. 本書の位置づけ

本書は `docs/plans/roadmap.md` に続く構想として、`1.1.0` から `2.0.0` までの target をまとめる proposal である。ここで示す service 名、spec 名、runbook 名、`xtask` verb は将来 contract の叩き台であり、現行実装の存在や CLI 提供を主張しない。

前提は次の 3 点である。

1. Exokernel 原則は維持する。
2. 高水準 policy は kernel に戻さない。
3. Codex/Codex 型 agent を単なる Linux workload ではなく、長時間・多エージェント・証跡付きの engineering actor として扱う。

## 2. Future OS の定義

future OS の本質は、process を管理する OS から agentic work を契約と証跡付きで運ぶ OS へ主語を上げることにある。

### 2.1 旧来の第一級対象

- process
- file
- socket
- window
- user session
- syscall

### 2.2 Kagiroi が first-class に上げる対象

- `workspace`: repo / worktree / cache / secret / network policy / evidence root の束
- `episode`: 指示、実行、検証、修復、承認、rollback の 1 サイクル
- `evidence bundle`: diff、logs、traces、perf、replay、screenshots、receipts の束
- `capability graph`: agent / service / workspace / artifact / namespace / reviewer の権限関係
- `policy token`: 実行条件を固定する署名可能な契約
- `simulation lane`: dry-run / shadow / replay で先に世界を進める経路
- `agent memory`: repo-local / task-local / release-local の長期記憶

## 3. Codex-on-Kagiroi の段階

### 3.1 Level A: Codex-compatible workstation

Kagiroi 上で Codex の CLI / IDE / app 的な workflow が不自由なく動く段階。

必要条件:

- Linux personality primary lane
- PTY / shell / editor / git / worktree の安定
- Wayland session / desktop contract
- terminal / build / test / screenshot / log tail の artifact 化

### 3.2 Level B: Codex-native remote workspace substrate

Codex が Kagiroi の workspace contract に対して直接仕事できる段階。

- worktree isolation
- namespace-aware secrets
- replayable logs
- typed receipts
- policy-gated mutation

### 3.3 Level C: Kagiroi-native agent OS

Codex ないし Codex 型 agent が Kagiroi の標準 actor になる段階。

- workspace allocator
- verifier
- release drafter
- RCA operator
- policy proposer

到達順序は `A -> B -> C` とする。いきなり `C` を狙わない。

## 4. Roadmap との接続

`1.0.0` までの条件は `docs/plans/roadmap.md` に定め、本書はその後を扱う。次の番号は当時の計画での区切りを示し、製品版ではない。特に次の条件を前提とする。

- `0.3.0` の boundary freeze と ForwardOnly 既定化
- `0.8.0` の Wayland session contract
- `0.14.0` の RemoteOps / MCP / improvementd の governance 化
- `0.20.0` の product envelope freeze と `1.0 RC` gate

## 5. Release Line (`1.1.0`-`2.0.0`)

| Version | Milestone | 主な飛躍 | 主な受け入れ条件 |
| --- | --- | --- | --- |
| `1.1.0` | Agent Workspace ABI | process / namespace 起点から workspace 起点へ主語を上げる | `1 task = 1 workspace = 1 evidence root`、並列 agent が同一 repo で衝突しない |
| `1.2.0` | PTY / Shell / Terminal Truth | terminal を一次観測面として first-class 化する | build failure / server ready / dev loop state が typed event になる |
| `1.3.0` | Repo-local Skills / AGENTS Runtime | skills と `AGENTS.md` を正式 runtime として扱う | repo-local skill 実行が workspace / trace / approval と連携する |
| `1.4.0` | Evidence-Carrying Mutation | diff だけでなく evidence 付き変更だけを成立させる | validation / replay / trace receipt を伴わない変更を昇格させない |
| `1.5.0` | Multi-Agent Branch Orchestra | 役割分担された multi-agent 協調を正式化する | planner / implementer / verifier / reviewer の causal chain が残る |
| `1.6.0` | Browser / Computer-Use Surface | GUI / browser / input を computer-use plane に上げる | Wayland / browser / input artifact が同一 episode に収束する |
| `1.7.0` | Sim2Real Policy Loop | shadow / replay / dry-run を mainline の policy loop に入れる | replay と本番差分が定量化され、policy token なしの adaptive change を拒否する |
| `1.8.0` | MCP OS Gated Self-Improvement | self-improvement を監査可能な上位 libOS にする | 観測、提案、テスト、承認、適用、rollback が routine 化する |
| `1.9.0` | Memory / Knowledge / Causal Retrieval Plane | episode memory を causal retrieval として扱う | RCA / release / regression を memory query で再利用できる |
| `2.0.0` | Future OS Foundation | Kagiroi を agentic civilization substrate として成立させる | `1.1`-`1.9` の主要 surface が routine 化し、strict governance を維持する |

## 6. service taxonomy（proposal）

### 6.1 AgentWorkspaceOS

- repo clone / worktree / branch / cache / secret / network policy を束ねる
- `workspace_id` を artifact の主キーにする

### 6.2 PTYOS

- PTY / shell / command receipt / terminal truth
- build / test / devserver / interactive REPL を typed event 化する

### 6.3 SkillOS

- `AGENTS.md` と `.agents/skills/` の repo-local 実行器
- scripts / references / assets / team config を namespace-aware に扱う

### 6.4 ReviewOS

- diff review、evidence review、merge readiness、rollback readiness
- `approve_patch` / `reject_patch` / `request_more_evidence`

### 6.5 BrowserOS

- DOM / accessibility tree / UI action receipt の記録
- screenshot-only acceptance を補助証跡へ下げる

### 6.6 MemoryOS

- incident / replay / RCA / release / docs drift の causal memory
- provenance 不明の記憶を source-of-truth にしない

### 6.7 SimulationOS

- shadow run / dry-run / replay / synthetic workload
- policy 提案の実験面

### 6.8 MCPOS

- self-improvement を gated な update 契約として扱う
- approval / verify / rollback の causal chain を残す

## 7. 既存 service との接続

- OrchestratorOS: workspace / episode / agent role の owner
- DiagnosticsOS / RemoteOps: observe / propose front door
- StorageOS: workspace snapshot / evidence bundle / replay storage
- NetworkOS: agent egress policy / tool transport / browser / CI reachability
- DisplayOS / Wayland: GUI / browser / screenshot / human takeover
- `kagiroi_rt`: trace / wait / status / ring / receipt の substrate

## 8. `1.0` 直後の workstream

### W1. WorkspaceSpec v1 と `workspace_id`

- repo / worktree / cache / secret / network を束ねる構造体
- evidence bundle / logs / screenshots / diffs が `workspace_id` を持つ
- parallel workspace run が PR lane で通る

### W2. PTY / terminal truth

- shell command receipt
- terminal event schema
- build / test / devserver ready/fail の typed extraction

### W3. `.agents/skills/` + `AGENTS.md` runtime

- skill manifest 読み込み
- scripts / references / assets 実行
- repo-local policy trigger
- CI と local の同一 workflow 化

### W4. Review / evidence gate

- diff だけでなく validation receipt を必須化
- approve / reject / request-more-evidence の API 化
- canary / promote / rollback との接続

### W5. Codex workload acceptance suite

- `codex-smoke`
- `codex-longrun`
- `codex-wayland`
- `codex-release`

### W6. SimulationOS seed

- workload replay artifact
- shadow policy run
- production run との差分評価

### W7. MemoryOS seed

- incident / RCA / release-local memory store
- trace / workspace / artifact digest をキーにした causal retrieval

## 9. 関連 proposal docs

### 9.1 規範 spec

- `docs/specs/declarative_episode_v1.md`
- workspace_abi_v1、pty_ops_v1、skills_runtime_v1、evidence_bundle_v2、policy_token_v1、browser_ops_v1、sim2real_policy_v1、episode_memory_v1、module_update_v1 の各 proposal spec は主要識別子が code に存在しないため公開版に含めていない。出荷された実体は `CandidateEvidenceBundleV1`（`crates/autogenesis_core/src/schema.rs`）と dev-hotload-v2（`docs/specs/dev_hotload_v2.md`、`xtask/src/cmd/dev_hotload.rs`）である。

### 9.2 運用叩き台

- なし。旧 Codex on Kagiroi runbook は存在しない xtask command を案内していたため削除した。

### 9.3 参照 sample

- `docs/reference/samples/future-os-workspace-codex-ci.sample.yaml`
- `docs/reference/samples/future-os-role-graph.sample.yaml`

## 10. 非ゴール

- GUI 改善だけをもって future OS 達成と見なさない
- Linux / Windows 互換の量的拡張だけを future OS の定義にしない
- AI 機能の後付けを main goal にしない

## 11. 結論

Future OS line は「Kagiroi に AI 機能を足す」計画ではなく、agentic work を支える contract を Exokernel 境界の外側で formalize する計画である。current canonical は引き続き `docs/architecture/as-is/**` と `docs/specs/abi.md` などの現行文書を正とし、本書と関連 spec/runbook/sample は `1.x` / `2.0` に向けた proposal として扱う。

Kagiroi が future OS へ飛ぶ本質は、agentic work を OS の正式 contract にすることにある。

```text
pre-1.0:
  boundary -> strict control plane -> PID1 -> runtime -> personality -> wayland -> core service authority -> product envelope

1.x:
  workspace -> terminal truth -> skills/runtime -> evidence-carrying mutation -> multi-agent orchestration -> browser/computer use -> sim2real -> gated self-improvement -> memory

2.0:
  Future OS Foundation
```

Codex が Linux 上で起動するだけでは弱い。Codex が Kagiroi の workspace / evidence / policy / memory / simulation contract の上で働ける状態を target とする。

## 12. Resident Intelligence Line 接続

The `2.1.0`-`3.0.0` Resident Developmental Intelligence line supersedes the
`1.1.0`-`2.0.0` future substrate line as the post-convergence roadmap. See
`docs/architecture/target/resident_intelligence_v1.md`.
