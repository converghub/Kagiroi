---
doc_id: SPEC-SCHED-RESERVATION-V1
type: spec
status: active
owner:
  - runtime
version: v1
source_of_truth: docs
applies_to:
  - abi/src/**
  - libraryOS/common/src/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes:
  - docs/scheduling_reservation_v1.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# Scheduling Reservation V1
最終更新: 2026-01-15 (JST)

## 0. 目的
- OrchestratorOS が CPU 予約 (reservation) を発行し、libOS の実行機会を保証する。
- カーネルは **予約の enforcement のみ**を担い、配分ポリシは OrchestratorOS に置く。

## 1. 仕様概要
### 1.1 Object
- **SchedReservationV1** (capability)

### 1.2 Spec (V1)
```
period_ns:   u64  // 予約周期
budget_ns:   u64  // 周期内の実行予算
deadline_ns: u64  // V1 は period と同値推奨
core_mask:   u64  // 実行可能コア (bitmask)
flags:       u32  // HARD_RT / ALLOW_BURST / BEST_EFFORT など
```

### 1.3 Kernel guarantees
- budget 枯渇時は throttle し、**次 period 開始で runnable に復帰**する。
- core_mask を enforcement する（指定外コアでは runnable にしない）。
- 予約状態は **統計として可視化**できる（run_ns / throttle_count / period_count など）。

### 1.4 User responsibilities
- sched_handoff 過密を避ける（小粒度の連発禁止）。
- budget 超過は許容しない（超過は throttle される）。

## 2. State machine
- RUNNABLE (budget > 0)
- THROTTLED (budget == 0, 次 period 待ち)
- BLOCKED (WaitSet 等で sleep)

遷移:
- RUNNABLE -> THROTTLED: budget 枯渇
- THROTTLED -> RUNNABLE: period 開始
- RUNNABLE -> BLOCKED: waitset_wait
- BLOCKED -> RUNNABLE: event wake

## 3. Syscalls (proposed V1)
- `sys_sched_reservation_create(spec_ptr, spec_len, out_ptr, out_len) -> 0`
- `sys_sched_reservation_update(cap_ptr, spec_ptr, spec_len)`
- `sys_sched_reservation_attach(cap_ptr, pid)`
- `sys_sched_reservation_stats(cap_ptr, out_ptr, out_len)`

## 4. 互換・段階移行
- 既存 BudgetSpec は **hint として温存**（意味論は変更しない）。
- Reservation は `ResType::SchedReservationV1` として分離。
- feature flag で段階移行:
  - `KAGIROI_SCHED_RESERVATION_V1=0/off/false`: 従来経路
  - `KAGIROI_SCHED_RESERVATION_V1=1/on/true`: Reservation enforcement 有効（既定）
  - 互換: `SCHED_RESERVATION_V1` も同値として扱う

## 5. 典型プロファイル（初期値例）
- DisplayOS: period=16.6ms, budget=4-8ms, core_mask=core0
- OrchestratorOS: period=10ms, budget=1-2ms, core_mask=core1
- NetworkOS/StorageOS: period=10-20ms, budget=1-4ms, core_mask=core2/3

## 6. 不変条件
- カーネルは policy を持たない。
- Reservation は capability として発行される。
- throttle は **次 period で必ず解除**される。
