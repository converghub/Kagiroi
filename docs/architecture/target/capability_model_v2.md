---
doc_id: ARCH-TARGET-CAPABILITY-V2
type: design
status: draft
owner:
  - kernel
  - abi
version: v2
source_of_truth: docs
applies_to:
  - kernel/src/cap/**
  - abi/src/**
related_tests: []
supersedes:
  - docs/design/capability_model_v2.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# Capability Model v2（CapToken / Rights / ResId / MAC）

最終更新: 2026-02-26 (JST)
ステータス: Draft（現行実装と整合する“正規仕様”として記述）

## 1. 目的

* capability を Kagiroi の **唯一の権限モデル**として固定し、実装・docs の矛盾を排除する
* delegation/transfer/revoke/lease と namespace 制約を一貫させる
* セキュリティ境界の誤解（旧式 MAC 説明の混在）を根絶する

Evidence-Carrying roadmap では、本 v2 モデルを `CapTokenV3` / `CapGraphWitness` へ拡張する。現行 `CapToken` / MAC / gen / expiry は current contract として維持し、delegation graph、parent_digest、attenuation_digest、subtree revoke、forged-parent reject は target proof lane として扱う。

ECK-S4 では `abi::capability::CapTokenV3`、`CapGraphWitnessMetaV1`、`CapGraphWitnessStepV1` を追加し、`crates/kagiroi_proof::verify_cap_graph_witness` が CapGraphTx と witness を O(n) で照合する。reject 条件は少なくとも forged parent、expired lease、subtree 証跡なし revoke を含む。extension 側 policy は Kernel ではなく KEIM v1 (`docs/specs/kagiroi_extension_interface_model_v1.md`, `tools/improvementd/src/keim.rs`) に置き、resource requirements / forbidden capabilities / proof / fuel / trace-bound receipt を user-space で検査する。

## 2. 脅威モデル（最低限）

* 攻撃者は userland でメモリを書き換え可能（CapToken の改ざんを試みる）
* kernel secret（boot secret）と res_table の meta（gen/key_id/expiry）は漏れない
* 目的は「権限の偽造」「期限切れ権限の継続使用」「他 namespace への越境」

## 3. 基本型（SSoT: abi crate）

### 3.1 ResId

* 32bit：上位 4bit が type、下位 28bit が payload
* 例：`ty=0x0` PhysPage、`ty=0x1` IRQ、`ty=0x2` IOPort …（既存設計に従う）

### 3.2 Rights（u32 bitset）

現行 kernel 実装に合わせる（意味づけを v2 で固定）：

* `R` Read
* `W` Write
* `X` Execute
* `M` Map/Manage（マップ/コミット/IO-MMU 等の管理操作）
* `T` Transfer（所有権 transfer を許す）
* `D` Delegate（複製 grant を許す）
* `S` Supervisor/System（revoke や特権的操作を許す）

> 重要: `T` と `D` は “capability を他 PID に渡す権利”を表す。
>
> * `T`: res_table の所有権も移す
> * `D`: 所有権は移さず複製だけ作る

### 3.3 CapToken（repr(C)）

```c
typedef struct {
  u32 res_id;
  u32 rights;
  u64 mac;
} CapToken; // 16 bytes
```

## 4. MAC 仕様（現行実装に一致）

### 4.1 res_table meta

各 ResId は kernel の res_table に meta を持つ：

* `gen: u16`（世代。release/claim で更新）
* `key_id: u8`（鍵ローテーション）
* `expiry: u32`（0=無期限、>0=期限 tick）

### 4.2 MAC 計算（概念）

* boot secret から `key_id` に基づいて派生鍵を導出し、
* `res_id, rights, gen, key_id, expiry` を材料に HMAC し、先頭 64bit を mac とする
* 文字列コンテキスト（domain separation）を入れて混線を防ぐ（例：`"kagiroi-cap-v2"`）

### 4.3 verify

* res_table に meta が存在しない、gen=0、expiry 超過の場合は fail-closed
* `expected_mac` と `cap.mac` を constant-time compare

## 5. Namespace/Domain 制約

* capability は `CapabilityDomain`（FS/NET/PID/GENERIC 等）と namespace binding に従う
* grant 時に「相手 PID の namespace binding を満たすか」を kernel が検査する（越境禁止）

## 6. Delegation/Transfer/Revocation

### 6.1 grant（kernel: exo_grant）

* `T` or `D` が必要
* `T` の場合：res_table の owner が移る
* `D` の場合：owner は移らず capability table に複製を入れる

### 6.2 revoke（kernel: exo_revoke / exo_revoke_self）

* `S` が必要（特権的）
* revoke は abort handshake 等の安全な終了手続きと組み合わせる（既存設計に従う）

### 6.3 lease と期限

* 長寿命の共有ページや DMA 領域は lease を用いて期限と回収を管理
* 期限切れは WaitSet（`WAITSET_LEASE`）で通知され、userland がクリーンアップする

## 7. “docs と実装がズレない”運用規約（v2）

* CapToken/ResId/Rights/WaitSetFlags は **abi crate のみ**で定義する（重複禁止）
* docs は “設計の意図/保証/禁止事項”を記述し、定数は codegen する

## 8. 既存 docs とのマッピング

* 置換/整理

  * `docs/specs/abi.md` の capability/MAC 周辺の矛盾部分 → 本書に集約し、`docs/specs/abi.md` は要点だけ残す
* 参照

  * `docs/architecture/as-is/architecture.md`（receiver-driven/namespace 方針）
  * `docs/architecture/as-is/runtime.md`（lease/reclaim と統合運用の文脈）

## 9. DoD

* [x] CapToken/ResId/Rights/WaitSetFlags が abi に集約され、重複定義が消える（参照: `abi/src/cap.rs`, `abi/src/waitset.rs`, `kernel/src/cap/mod.rs`, `kernel/src/cap/resid.rs`, `libraryOS/common/src/cap.rs`, `libraryOS/common/src/resid.rs`, `libraryOS/common/src/task.rs`）
* [x] docs/specs/abi の旧式 MAC 記述が排除/隔離される（参照: `docs/specs/abi.md` Part D `D1. 位置づけ` の履歴注記と `D4. MAC 計算（現行）`）
* [x] layout テストが CI で固定され、drift が検出可能（参照: `abi/src/cap.rs`, `xtask/src/cmd/abi_docs.rs`, `.github/workflows/xtask-ci.yml`; 検証: `cargo run --package xtask -- check abi-docs`）

## 10. 依存関係

* `abi` の拡張と refactor
* `kernel`/`libOS` の型置換（type alias から段階移行）

## 11. ロールバック戦略

* 互換のため、初期は `type Capability = abi::capability::CapToken` 等の alias で導入
* 問題が出た場合は alias を戻し、移行を止める（wire 互換は維持）
