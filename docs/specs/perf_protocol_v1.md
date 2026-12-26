---
doc_id: SPEC-PERF-PROTOCOL-V1
type: spec
status: active
owner:
  - diagnostics
version: v1
source_of_truth: docs
applies_to:
  - libraryOS/diagnosticsos/src/**
related_tests:
  - xtask/src/cmd/doc_governance.rs
supersedes:
  - docs/perf_protocol_v1.md
validated_at:
  commit: fa485c93a2aafd8e594a7712a01aaeb7543d30fc
  ci_job: manual-docs-governance-2026-03-08
replaced_by: null
generated_from: null
---
# Perf Protocol V1
最終更新: 2026-02-27 (JST)

## 0. 目的
- 変更前後の sched_handoff / poll / idle / fps / latency を **再現可能**に比較する。

## 1. 実行環境固定
- QEMU 引数 / vCPU 数 / feature flag をログへ出力。
- commit hash / dirty 状態を記録。
- 表示 FPS 目標は `perf fps <hz>` で変更可（ビルド時は `KAGIROI_UI_TARGET_HZ`）。

## 2. 計測区間
- warm-up: 5s
- measurement: 30s
- 3 runs 実行し、**CPU/IPC 系は中央値 + p90**、**UI frame time 系は p95** を採用。
- PERF 行の出力間隔は `KAGIROI_PERF_LOG_TICKS` で調整できる（未指定/0 は tick_hz=1秒）。

## 3. ワークロード
- Display: 通常 UI + 入力
- Net/Blk: hostfwd UDP + virtio-blk

## 4. 収集項目 (最低限)
- scheduler: handoff_calls/s, reservation_throttle/s, reservation_run_ns/s, max_preempt_off_ns
- waitset: wait_calls/s, sleep_ns_ratio, wakeup/s (irq/mailbox/lease/timer)
- virtio: poll_iters/s, irq_wakeup/s, busy_poll_ns/s
- display: present_count, frame_time_ns 分布, missed_vblank_count

## 5. 出力
- カーネルと DisplayOS は `[PERF]` で始まる行を `serial.log` へ書く。
- ログの場所は `xtask logs locate` で調べる。
