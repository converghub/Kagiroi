---
doc_id: SPEC-CODEGEN-V1
type: spec
status: active
owner:
  - xtask
  - abi
version: v1
source_of_truth: docs
applies_to:
  - kernel/build.rs
  - xtask/src/cmd/regen.rs
  - crates/kagiroi_kxps/src/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes:
  - docs/spec_codegen.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# Spec to Codegen
最終更新: 2026-01-08 (JST)

## 0. この文書の目的と位置づけ
- 目的: KXPS → KIR-X → Codegen の標準パイプラインを **一枚で理解できる**よう整理する
- 正規性: 生成パイプラインの設計/運用を記述する **設計仕様（準・規範）**
- 参照: ABI 自体の正規仕様は `docs/specs/abi.md` を優先する

## 1. TL;DR
- KXPS を入力に KIR-X を正規化し、CEGIS で解を求め Codegen を生成する
- `SPEC_HASH` を **本番では必須**とし、未生成/不一致は縮退 or ブート失敗のみ
- validator → solve → gen → build/test/run の順で CI を統一する

## 2. パイプライン概要
### 2.1 KXPS (Spec)
- 記述: principals / resource pools (quota units) / device bindings / channels (shm+doorbell) / lease policy / forbid/invariant (influence, DMA pool, channel direction) / cost モデル。
- 入力: `kxps.toml`。
- 検証: `xtask kxps-validate`（`xtask regen` からも実行）。

### 2.2 KIR-X (IR 正規化)
- ID 正規化: PoolId/DevId/ChanId。
- 変数: `U[p,pool]∈ℕ`, `B[p,dev,right]∈{0,1}`, `shm_pages[ch]`, `op_exposure X[p,op]`。
- 計算: LeasePolicy / Influence 閉包（v0: channel 由来 signal + 明示 influence(dma 等) を kind 別に推移閉包）。

### 2.3 合成 / CEGIS
- 目的（辞書式）: (1) least_privilege (危険権限最少) (2) min_kernel_crossings (shared-mem 優遇) (3) stability (前回解との差分最小)。
- 反例が出たら blocking clause を追加し再解。
- 生成物: `gen/solution.json` / `gen/model.smt2` / `gen/explain.json`。

### 2.4 Codegen 出力
- Kernel mechanism inputs: `gen/kernel_resource_quotas.rs`, `gen/kernel_bindings.rs`, `gen/kernel_caps_init.rs`。Influence closureは`solution.json`/`explain.json`からlibOS/OrchestratorOSがpolicyとして解釈し、KernelへPID policy tableを埋め込まない。
- Orchestrator: `gen/orch_topology.toml`（Topology/DAG を生成物として固定。DisplayOS が source-of-truth として読み込む）。
- Userland: `gen/libos_xchan.rs`（shared-mem + doorbell の channel 設定スナップショット。doorbell rate/burst + governor を含む）。
- CI: `xtask regen (spec→solve→gen) → build-all → test → run --summary`。
- 本番ポリシ: **SPEC_HASH 不一致/未生成は縮退かブート失敗のみ**（dev のみ互換フォールバック許容）。

## 3. 信頼性強化（外部フィードバック反映）
- SPEC_HASH 準拠: 生成物不一致時は安全側縮退またはブート失敗を選択。
- validator 前置: `xtask kxps-validate` を regen 前段に必須化（参照解決/循環検知/危険ワイルドカード/Influence 定義漏れ警告）。
- explain.json 強化: 「どの require を満たし、どの forbid を避けるためにこの cap/binding になったか」を差分レビュー可能な形式で出力。

## 4. ordinance kernel への位置づけ
- 合成器は「憲章（KXPS）を編纂する神託層」、カーネルは `commit(tx, cert)` を検査する検査器として分離。
- Spec→合成→生成がこの分離の経路となる。
- 証憑 (cert) は高階証明ではなく witness を想定し、PT 更新/IOMMU map/doorbell rate-limit/cap 配布の各ケースで局所検査可能な形を目指す。

## 5. 不変条件（Invariants）
- `xtask regen` 前に validator を必須化し、循環/危険ワイルドカード/Influence 定義漏れを **必ず弾く**。
- 生成物の `SPEC_HASH` は boot/commit 前に検査され、不一致は本番で適用されない（縮退 or ブート失敗）。
- explain.json は「require/forbid/invariant の出典と採択理由」を保持し、差分レビュー可能である。
- cert.header の `constitution_hash` により、どの憲章下で commit された tx かが監査で固定される。

## 6. ABI/Kernel 拡張との接続
- 追加 syscall 群: lease/deadline, event_create(rate-limit doorbell), pt_commit(MapTx)。旧raw iommu_map/unmapはretireし、IOMMU V2はendpoint/domain/binding capabilityを消費するtransaction facadeだけを公開する。
- 生成物は boot 時に読み取り、SPEC_HASH で一致を検査する。
- 本番互換以外の静的表への自動フォールバックは禁止し、縮退（Degraded/Recovery）かブート失敗を明示選択する。

## 7. 移行ステップ (最小破壊)
1) kxps パーサ/validator をホスト専用 crate として追加（ビルド非依存）。  
2) KIR-X + 合成スケルトンを実装し、gen 出力を読み取り専用で boot に組み込む。  
3) SPEC_HASH 検査と本番フォールバック禁止（縮退/ブート失敗のみ）を先行導入。  
4) lease/upcall deadline と libOS typestate を導入。  
5) IPC を shared-mem+doorbell(EventTx + token bucket) へ段階移行。  
6) 旧IOMMU V1/raw syscallを削除し、libOS policyから生成したendpoint/domain intentをKernelのexact binding capabilityで検証する。generated PID policyをKernel authorityにしない。

## 8. 実装ステータス（2026-01-08 時点）
- [x] kxps parser/validator（v0: xtask 内）
- [x] KIR-X IR 正規化（v0: principal/pool/device/channel + influence(signal/dma) 閉包）
- [x] solver/CEGIS（v0: 骨格 + `gen/model.smt2` / `gen/explain.json`）
- [x] Codegen (gen/*) + xtask regen（v0: kernel 側生成物を生成・埋め込み）
- [x] SPEC_HASH 強制（本番相当）/ フォールバック抑止（dev のみ互換フォールバック許容）
