---
doc_id: ARCH-TARGET-SYSTEM-V2
type: design
status: draft
owner:
  - architecture
version: v2
source_of_truth: docs
applies_to:
  - kernel/src/**
  - libraryOS/**
related_tests: []
supersedes:
  - docs/design/architecture_v2.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# Kagiroi Target Architecture v2

最終更新: 2026-07-19 (JST)
ステータス: Draft（実装に落とせる粒度）

## 1. スコープ

本書は **Kagiroi の層分割と責務境界**を v2 として固定する。
wire format の細部は `docs/architecture/target/ipc_spec_v2.md`、capability は `docs/architecture/target/capability_model_v2.md` に委譲する。

証憑付きの `commit(tx, cert)`、XChan2、証跡の保存は、それぞれ `docs/specs/commit_tx_cert_v1.md`、`docs/specs/xchan2_unified_dataplane_v1.md`、`docs/specs/evidence_store_v1.md` で定める。本書の層構造はその土台になる。

## 2. 現状（As-Is）の要点（コード構造ベース）

* `kernel/`：Exokernel（capability, res_table, waitset, iommu, pgfault, sched reservation 等）
* `abi/`：syscall 定数・各種 wire struct（CapToken/ResId/WaitSetFlags は集約済み。arch parity 注記は `docs/specs/abi.md` を正とする）
* `libraryOS/common/`：IPC/WaitSet/ログ/telemetry/FS/Spawn 等が集中（肥大化・重複の温床）
* `libraryOS/*os`：DisplayOS/StorageOS/NetworkOS/DiagnosticsOS/OrchestratorOS
* `libraryOS/linux_compat`：Linux personality + forward server
* `libraryOS/windows_compat`：Kagiroi-native 用の Win API サブセット

### 2.1 実装ギャップ（2026-07-19）
* raw IOMMU syscall 570/571 と PID/device-kind から domain を推定する V1 authority path は削除済み。x86 production activation は `Disabled` のまま fail-closed とし、endpoint/domain/binding capability V2 と same-run activation receipt が完成するまで DMA capability を publish しない
* kernel Linux compat は既定で有効。`ForwardOnly` を既定化できていない
* storage legacy syscall は x86_64 / aarch64 とも ENOSYS 化済み（shared-mem queue 一本化済み）
* runtime の中核（task/permit/shm_ring）は `libraryOS/common` に残り、`kagiroi_rt` へ未収束

## 3. To-Be（v2）の層構造

```
+--------------------------------------------------------------+
|  Apps / Workloads                                             |
|  - KEX apps / Kagiroi-native apps                              |
|  - Linux personality apps (ELF)                                |
|  - Windows personality apps (Kagiroi-native / 将来 PE)         |
+--------------------+-------------------+----------------------+
|  Personality Layer |  libOS Services   |  UI Layer             |
|  - linux_personality| - StorageOS      | - DisplayOS           |
|  - windows_personality| - NetworkOS    | - GPU service         |
|                      | - DiagnosticsOS | - Input stack         |
+--------------------------- Runtime (kagiroi_rt) --------------+
|  - syscall thin wrappers   - IPC/ring/doorbell                 |
|  - WaitSet/PermitRunner    - Status/Trace/Telemetry            |
|  - capability helpers      - basic alloc/no_std utilities      |
+------------------------------ Kernel (Exokernel) -------------+
|  - protection/isolation (capability)                           |
|  - multiplexing (sched reservation, irq, timers)               |
|  - minimal sync (waitset, pgfault upcall, lease/reclaim notify)|
+--------------------------------------------------------------+
```

### 3.1 層境界のルール

* **kernel ↔ userland**：syscall + shared memory（リング）+ capability

  * kernel は **抽象を増やさない**（POSIX/Win32 を入れない）
  * IOMMU closeout は same-run `IommuActivationReceiptV2` と KLog2 の構造化 verifier だけを正とする。serial text は `acceptance_eligible=false` の診断に限定する。V2 contract は `docs/plans/iommu-endpoint-domain-authority-v2.md` を正とする。
* **runtime**：すべての libOS/personality が依存してよい“薄い共通部”

  * ここに仕様の核（IPC/WaitSet/Status/Trace）を集約し、再実装を禁止
* **libOS services**：Storage/Network/Diagnostics 等の高級機能

  * IPC で結合し、Orchestrator が topology/再起動/移行を管理
* **personality**：互換 API 実装（Linux/Win）

  * syscall 互換はユーザ空間で吸収し、kernel への要求を最小化

### 3.2 設計原則と採用案

* **Fail-Closed**：version 不一致、不正 capability、壊れた ring は黙って進めず明示的に拒否する
* **Non-Blocking by construction**：libOS の待ちは WaitSet 経由に収束させ、busy poll を標準経路にしない
* **観測性は API**：`trace_id` は log / error / 外部収集を貫通させ、後付けしない
* `ResId` は上位 4 bit が type、下位 28 bit が payload（`ResId::TYPE_MAX = 0x0F`、`ResId::PAYLOAD_MAX = 0x0FFF_FFFF`）であり、範囲外は `ResId::try_make` が拒否する
* 採用案は「ABI + runtime を中核に再編し、kernel 最小のまま personality / 運用を仕様化する」案である。互換層を kernel に寄せる案（Exokernel 方針逸脱）と、WASI / wasm を第一級にして Linux / Windows を二次にする案は採らない

## 4. 主要コンポーネント責務（v2）

### 4.1 kernel（Ordinance）

* capability の検証/所有権/移譲（T/D/S などの rights）
* ResId の資源管理（res_table, gen/key_id/expiry）
* `commit(tx, cert)` の線形 witness 検査。探索、SMT、CEGIS、互換 semantics、policy 判断は user-space ProofOS / Library OS / OrchestratorOS へ置く
* WaitSet v1（`SYS_EXO_WAITSET_WAIT/CTL`）: **ビット集合での待機**
* sched reservation v1：過負荷時の QoS と公平性
* reclaim notify / lease：資源回収の通知
* pgfault upcall v1：COW 等を userland 実装可能にする最小機構

### 4.2 abi（SSoT）

* **全 syscall 番号・全 wire struct・全 layout**
* v2 では追加で：

  * `CapToken`（= res_id/rights/mac）
  * `Rights` ビット定義
  * `ResId` 型
  * `WaitSetFlags`（FUTEX/EVENTFD 含む）
    を集約し、kernel/libOS の重複定義を廃止する。

### 4.3 runtime（kagiroi_rt）

* no_std 前提で、以下を提供する：

  * raw_syscall（arch 別）+ errno/status 変換
  * shared-mem ring（SPSC/req-resp）+ doorbell governor
  * WaitSet wrapper（mask/timeout/キャンセル）
  * task model（Poll/WaitSet と PermitRunner）
  * trace_id 生成・伝搬、log/telemetry の共通 API

### 4.4 OrchestratorOS

* Topology を読み、サービスの spawn・依存順序・再起動を管理
* 互換モード（LinuxForward の Mixed/ForwardOnly 等）を設定・監視
* 観測（health/metrics）を収集し、段階的移行を制御

### 4.5 DisplayOS/UI

* UI/入力/GPU を統合し、性能/遅延を perf protocol で継続計測
* UI と GPU サービスは IPC 契約で分離（GSP）
* RenderGraph v2 は DisplayOS 内の prepare/execute/commit plan を evidence-carrying にし、prepare/commit は in-order、execute は unique reorder 可とする。`RenderTaskWitness` は GSP `frame_id` と SURF surface/buffer を same-run に bind し、欠落や混在は UI policy ではなく witness blocker として fail-closed にする。
* ECK-B1 の DMA witness は GPU/NVMe/NIC/DPU/FPGA を同じ current ABI `abi::iommu::DmaTxV2` / `DmaWitnessV2` で扱う。Kernel は IOMMU/lease/capability mechanism だけを提供し、bounds/alias/fence を含む device policy は DisplayOS / StorageOS / NetworkOS / device service 側の `Digest256` evidence として検査する。旧 V1/FNV surface への互換 path は持たない。

## 5. バージョニング/互換戦略

### 5.1 ABI

* `EXO_ABI_{MAJOR,MINOR}` + feature bits で互換判定
* docs の ABI 表は **codegen**し、 drift を禁止する

### 5.2 IPC

* ring header と entry に version を持たせ、互換拡張は **後方互換の追加**が原則
* 非互換は `*_V2` を新設し、Orchestrator が段階的に切替える

### 5.3 Personality

* Linux: “互換レベル”を定義（L0: 基本 syscalls, L1: epoll/futex/eventfd, L2: ネット/FS 拡張…）
* Windows: W0（Kagiroi-native API）→ W1（PE loader の試験導入）と段階化

## 6. セキュリティ/信頼境界

* TCB は kernel + 最小ブート部に限定したい
* 互換層（Linux/Win）は userland で完結させ、capability で隔離
* service 間 IPC は **receiver-driven**（doorbell は受信者が作り grant）

## 7. 既存 docs とのマッピング

* 置換/統合

  * `docs/architecture/as-is/architecture.md` の層分割・原則 → 本書へ統合（v2）
  * 2026 再設計提案の R1-R4（方針は `docs/plans/roadmap.md` の設計の原則）→ 本書に吸収し “決定事項” を固定
* 参照

  * `docs/architecture/as-is/orchestrator.md`：現行 state machine の詳細は参照（v2 では拡張点を定義）
  * `docs/architecture/as-is/ui_display.md`：UI/GPU の詳細は参照（契約は ipc_spec/gsp に整理）

## 8. DoD

* [x] v2 層境界（kernel/runtime/libOS/personality）が “責務/依存/禁止事項”まで書かれている（参照: `kernel/src/arch/x86_64/syscall/table.rs`, `libraryOS/kagiroi_rt/src/lib.rs`, `libraryOS/linux_compat/src/linux_forward.rs`, `libraryOS/windows_compat/src/lib.rs`）
* [x] `abi` SSoT 化（型集約）の具体手順が migration と整合する（参照: `abi/src/cap.rs`, `abi/src/waitset.rs`, `kernel/src/cap/mod.rs`, `libraryOS/common/src/cap.rs`）
* [x] 互換戦略（Linux/Win）と観測戦略が計画/検証に落ちている（参照: `.github/workflows/xtask-ci.yml` の `Linux compat L0 contract (CI gate)` / `linux-personality-evidence-aarch64` / `Windows W0 compatibility unit gate` / `QEMU fault injection gates` + `linux-compat-crash` recovery marker 検証）

## 9. 依存関係

* `abi` の拡張（CapToken/ResId/WaitSetFlags/Rights）
* runtime crate の導入（`kagiroi_rt`）
* Orchestrator の topology/互換モード制御の拡張

## 10. ロールバック戦略

* runtime 導入は `libos_common` 互換 API を残し、移行を段階化
* personality の機能追加は互換レベルを下げて戻せる（LinuxForward mode の切替等）
