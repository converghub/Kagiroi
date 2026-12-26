---
doc_id: SPEC-WAITSET-V1
type: spec
status: active
owner:
  - runtime
version: v1
source_of_truth: docs
applies_to:
  - abi/src/**
  - libraryOS/common/src/**
  - libraryOS/kagiroi_rt/src/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes:
  - docs/waitset_v1.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# WaitSet V1
最終更新: 2026-02-27 (JST)

## 0. 目的
- idle で必ず sleep できるようにし、busy loop を排除する。
- IRQ / mailbox / timer / lease などの起床源を統一し、ポーリングを縮退する。

## 1. V1 の位置づけ
- 既存 `SYS_EXO_WAIT` は **軽量 boundary** として維持（互換）。
- V1 は **実ブロック + イベント起床**を提供する。
- 対象 PID の終了を待つ libOS は、同じ終了世代を `SYS_EXO_WAIT` の `ARM_EXIT` で登録してから終了記録を照会する。終了済みなら符号付きの終了コードを受け取る。保留中なら `PROC_EXIT` を WaitSet で待ち、起床後に同じ PID を再照会する。内部の一時競合は次の tick で再照会する。
- この登録は `EXIT_SUBSCRIPTIONS_V1` の広告で選択する。待機を中断した呼び手は `DISARM_EXIT` で自身の登録を解除する。従来の非ブロッキング照会と PID 0 の協調境界は利用できる。
- libOS は feature flag で切替 (`WAITSET_V1`).

## 2. API (V1)
- `waitset_wait(mask, timeout_ns, out_events, out_len) -> n_ready`
  - `mask` は WaitSet ビット集合。
  - `timeout_ns=0` は無期限。
  - `out_events==NULL` の場合は待機のみ。
  - 互換動作: `timeout_ns=0` かつ `mask` に `TIMER0` を含む場合、カーネルが **最小 tick で期限を設定**し `TIMER0` を返す（実装依存）。
- `waitset_ctl(op, object_handle)`
  - V1 は互換確保のため **op/handle 未使用**（将来拡張予約）。
  - userland の object-centric emulation では `WaitSetCtlOpV1::{Register,Unregister,Rearm,Cancel}` を予約値として使い、kernel primitive 追加前でも API 形を固定する。

### 2.1 Object-centric async emulation (2026-03)
- runtime API は `WaitObjectClassV1` と `WaitMux` を導入し、doorbell / proc_event / lease / timer / futex / eventfd / irq / reclaim を **object_id 単位**で扱う。
- 現行 kernel は bitset/hint を正とするため、`WaitMux` は object class を `WaitSetFlags` へ写像して emulation する。
- `waitset_ctl` の予約 op は `Register / Unregister / Rearm / Cancel` を持つが、現段階では runtime 側の emulation とテスト契約の固定が主目的で、kernel 側は最小 primitive のまま据え置く。
- delivery は round-robin で 1 object ずつ返し、同一 object の signal storm は `coalesced_signals` に畳み込む。
- `Cancel` は `WAITSET_CANCEL` を立てて返し、cancel race を lost wakeup なしで観測可能にする。

## 3. WaitSet bits (V1)
> 正規定義は `abi/src/waitset.rs`（`WaitSetFlags` / `WAITSET_*`）を参照。

- IRQ_KBD / IRQ_MOUSE
- IRQ_OTHER（virtio/net 等の非入力 IRQ 用; spurious wakeup は許容）
- IPC_STOR（shared‑mem IPC / doorbell / storage completion）
- TIMER0
- LEASE
- RECLAIM（`WAITSET_RECLAIM`。event ring 側の通知は `abi/src/event.rs` の `EVENT_TYPE_RECLAIM`）
- FUTEX（Linux personality 経路）
- EVENTFD（Linux personality 経路）
- CANCEL (内部通知のみ; wait_any には渡さない)

### 3.1 Wait object classes（emulation SSOT）

- `WaitObjectClassV1::Doorbell | ProcEvent` -> `IPC_STOR`
- `WaitObjectClassV1::Lease` -> `LEASE`
- `WaitObjectClassV1::Timer` -> `TIMER0`
- `WaitObjectClassV1::Futex` -> `FUTEX`
- `WaitObjectClassV1::EventFd` -> `EVENTFD`
- `WaitObjectClassV1::IrqKeyboard | IrqMouse | IrqOther` -> 各 IRQ bit
- `WaitObjectClassV1::Reclaim` -> `RECLAIM`

## 4. 起床源
- IRQ → EventRing enqueue → WaitSet wake
- shared‑mem IPC / doorbell → WaitSet wake (IPC_STOR)
- Storage completion → WaitSet wake (IPC_STOR)
- Lease revoke → WaitSet wake
- Timer deadline → WaitSet wake
- xchan2 descriptor は doorbell readiness と lease ownership を同じ endpoint に束ねるため、`waitset_mask` は少なくとも `IPC_STOR | LEASE` を含む。`trace_id==0`、doorbell 欠落、lease 欠落、空 WaitSet は `validate_xchan2_endpoint` が fail-closed で拒否する。

## 5. Doorbell 規約
- v0 互換のため doorbell(EventTx) は IPC_STOR を wake しうる（spurious wakeup 許容）。
- ユーザ空間は **ring の実体**を正とし、起床はヒントとして扱う。

## 6. 再入と安全性
- sched_handoff 内の再入は禁止（外側で処理）。
- WaitSet wake は EventRing を正とし、upcall は最小化する。

## 7. TIMER0 登録規則（Kernel timer wake custody）

- timer wait の登録は `kernel/src/sched/timer_wake_core.rs` の `TimerWakeSlotV1`（owner PID、generation、publication debt、publisher）が保持し、登録変更は全て waitset の configuration writer 下で行う。
- `TimerWakeSlotV1::register(pid, ready)` は generation を checked に一つ進め、前 generation の publication debt を 0 にし、同じ waitset の ready word から `WAITSET_TIMER0` だけを落とす。IRQ / EVENTFD / IPC_STOR など他 class の未配達 readiness は保持する。
- `pid==0` や generation 枯渇は `Err` とし、旧 registration・debt・readiness を変更しない。generation は PID 再利用でも wrap しない。
- 旧 generation の in-flight publication が変更できるのは exact-generation の debt だけであり、新しい wait の debt を消したり `TIMER0` を再 assert したりしない（publish 前後に full PID と generation を `registration_is_exact` で再検証する）。
- 未 publish の wake は reversible rejection を跨いで debt として残り、重複 tick は統合される。`pending_debt_hint` は non-owning hint であり、debt=0 だけで dispatch 許可や registration 取消をしない。`cancel` は既知の wait 完了・新規設定・terminal cancellation だけが使い、timeout claim には使わない。
- readiness は runnable-source publication ではない。generation・debt・readiness を Kernel writer 下で原子的に変える timer resource multiplexing であり、libOS 側では実現できない。
