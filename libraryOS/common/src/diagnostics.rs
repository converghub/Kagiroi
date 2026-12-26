//! 観測用スナップショット取得ヘルパ (DiagnosticsOS 向け)
//!
//! - `collect_system_snapshot` は Telemetry + ProcStats をまとめて取得し、
//!   DiagnosticsOS / MCP 経由で JSON などへ変換する呼び出し点となる。
//! - no_std + alloc で動作し、システムコールに直接依存する部分は既存
//!   ラッパを利用する。

extern crate alloc;

use alloc::{string::String, vec::Vec};
use core::cmp::min;

use crate::flow_telemetry::{GateFlowTelemetryV1, XchanFlowTelemetryV1};
use crate::obs_semantic::SemanticSnapshotV1;
use crate::{Error, Result, query_proc_stats, query_telemetry};
use abi::TelemetryV1;
use abi::eventtx::EventTxStatsV1;
use abi::lease::LeaseStatsV1;
use abi::proc::{ProcStatEntryV1, ProcStatsSnapshotV1};

/// Telemetry + ProcStats の生スナップショット
#[derive(Debug, Clone)]
pub struct SystemSnapshotV1 {
    pub telemetry: TelemetryV1,
    pub proc_header: ProcStatsSnapshotV1,
    pub proc_entries: Vec<ProcStatEntryV1>,
}

impl SystemSnapshotV1 {
    /// プロセスエントリ数の総計を返す（ヘッダに記録された値を優先）
    pub fn total_proc_entries(&self) -> usize {
        self.proc_header.total_slots as usize
    }
}

/// Telemetry と ProcStats をまとめて取得する。
///
/// * `max_entries` で受け取る ProcStat の最大件数を指定する。
/// * 戻り値の `proc_entries` は実際に取得できた件数で truncate 済み。
pub fn collect_system_snapshot(max_entries: usize) -> Result<SystemSnapshotV1> {
    if max_entries == 0 {
        return Err(Error::InvalidArgument);
    }

    let mut proc_header = ProcStatsSnapshotV1::default();
    let mut entries = Vec::with_capacity(max_entries);
    entries.resize(max_entries, ProcStatEntryV1::default());

    let used = query_proc_stats(&mut proc_header, &mut entries)?;
    let keep = min(used, max_entries);
    entries.truncate(keep);

    let telemetry = query_telemetry()?;

    Ok(SystemSnapshotV1 {
        telemetry,
        proc_header,
        proc_entries: entries,
    })
}

fn snapshot_to_json_internal(snap: &SystemSnapshotV1, include_sensitive: bool) -> String {
    use core::fmt::Write;
    let mut out = String::new();
    if include_sensitive {
        let _ = write!(
            out,
            "{{\"telemetry\":{{\"version\":{},\"scheduler_ticks\":{},\"quantum_preempts\":{},\"user_page_faults\":{},\"last_fault_addr\":{},\"last_fault_code\":{},\"last_fault_pid\":{}}},\"proc\":{{\"version\":{},\"total\":{},\"active\":{},\"returned\":{},\"running\":{},\"truncated\":{},\"scheduler_ticks\":{},\"entries\":[",
            snap.telemetry.version,
            snap.telemetry.scheduler_ticks,
            snap.telemetry.quantum_preempts,
            snap.telemetry.user_page_faults,
            snap.telemetry.last_user_page_fault_addr,
            snap.telemetry.last_user_page_fault_code,
            snap.telemetry.last_user_page_fault_pid,
            snap.proc_header.version,
            snap.proc_header.total_slots,
            snap.proc_header.active_count,
            snap.proc_header.returned_count,
            snap.proc_header.running_count,
            snap.proc_header.truncated_count,
            snap.proc_header.scheduler_ticks,
        );
    } else {
        let _ = write!(
            out,
            "{{\"telemetry\":{{\"version\":{},\"scheduler_ticks\":{},\"quantum_preempts\":{},\"user_page_faults\":{},\"last_fault_addr_redacted\":{},\"last_fault_code\":{},\"last_fault_pid\":{}}},\"proc\":{{\"version\":{},\"total\":{},\"active\":{},\"returned\":{},\"running\":{},\"truncated\":{},\"scheduler_ticks\":{},\"entries\":[",
            snap.telemetry.version,
            snap.telemetry.scheduler_ticks,
            snap.telemetry.quantum_preempts,
            snap.telemetry.user_page_faults,
            (snap.telemetry.last_user_page_fault_addr != 0) as u8,
            snap.telemetry.last_user_page_fault_code,
            snap.telemetry.last_user_page_fault_pid,
            snap.proc_header.version,
            snap.proc_header.total_slots,
            snap.proc_header.active_count,
            snap.proc_header.returned_count,
            snap.proc_header.running_count,
            snap.proc_header.truncated_count,
            snap.proc_header.scheduler_ticks,
        );
    }
    for (idx, e) in snap.proc_entries.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        if include_sensitive {
            let _ = write!(
                out,
                "{{\"pid\":{},\"state\":{},\"core\":{},\"total_ticks\":{},\"last_run_tick\":{},\"cr3\":{}}}",
                e.pid, e.state as u32, e.current_core, e.total_ticks, e.last_run_tick, e.cr3_phys
            );
        } else {
            let _ = write!(
                out,
                "{{\"pid\":{},\"state\":{},\"core\":{},\"total_ticks\":{},\"last_run_tick\":{},\"cr3_redacted\":{}}}",
                e.pid,
                e.state as u32,
                e.current_core,
                e.total_ticks,
                e.last_run_tick,
                (e.cr3_phys != 0) as u8
            );
        }
    }
    out.push_str("]}}}");
    out
}

/// SystemSnapshot を軽量 JSON 文字列へシリアライズする（内部向け）。
/// 依存を増やさないためシンプルな手書きフォーマッタを採用。
pub fn snapshot_to_json(snap: &SystemSnapshotV1) -> String {
    snapshot_to_json_internal(snap, true)
}

/// SystemSnapshot を外部公開向けの redacted JSON 文字列へシリアライズする。
/// 生の fault address / CR3 など機微な値は出力しない。
pub fn snapshot_to_redacted_json(snap: &SystemSnapshotV1) -> String {
    snapshot_to_json_internal(snap, false)
}

/// Proc/Scheduler/Capability のサマリを含む semantic snapshot (v1) を構築する。
pub fn build_semantic_snapshot_v1(snap: &SystemSnapshotV1) -> SemanticSnapshotV1 {
    let resources = crate::resource::collect(None);
    crate::obs_semantic::compose_semantic_snapshot_v1(
        &snap.telemetry,
        &snap.proc_header,
        snap.proc_entries.as_slice(),
        resources.capabilities.as_slice(),
    )
}

/// ordinance kernel / flow-control 周辺の観測向けスナップショット（v0）。
///
/// - kernel: `SYS_EXO_TELEMETRY` / `SYS_EXO_PROC_STATS` / `SYS_EXO_LEASE_STATS` / `SYS_EXO_EVENT_QUERY`
/// - userland: xchan/gate の追加メトリクス（任意、呼び出し側で埋める）
#[derive(Debug, Clone)]
pub struct OrdinanceSnapshotV1 {
    pub telemetry: TelemetryV1,
    pub proc_header: ProcStatsSnapshotV1,
    pub proc_entries: Vec<ProcStatEntryV1>,

    pub lease: Option<LeaseStatsV1>,
    pub doorbell: Option<EventTxStatsV1>, // event_id=0 (global)

    pub xchan: Option<XchanFlowTelemetryV1>,
    pub gate: Option<GateFlowTelemetryV1>,
}

pub fn collect_ordinance_snapshot(max_entries: usize) -> Result<OrdinanceSnapshotV1> {
    let base = collect_system_snapshot(max_entries)?;

    let lease = crate::lease::exo_lease_stats().ok();

    let mut doorbell = EventTxStatsV1::default();
    let doorbell = crate::eventtx::event_query(&mut doorbell, 0)
        .ok()
        .map(|_| doorbell);

    Ok(OrdinanceSnapshotV1 {
        telemetry: base.telemetry,
        proc_header: base.proc_header,
        proc_entries: base.proc_entries,
        lease,
        doorbell,
        xchan: None,
        gate: None,
    })
}

pub fn ordinance_snapshot_to_json(snap: &OrdinanceSnapshotV1) -> String {
    use core::fmt::Write;

    let mut out = String::new();

    let _ = write!(
        out,
        "{{\"telemetry\":{{\"version\":{},\"scheduler_ticks\":{},\"quantum_preempts\":{},\"user_page_faults\":{},\"last_fault_addr\":{},\"last_fault_code\":{},\"last_fault_pid\":{}}},",
        snap.telemetry.version,
        snap.telemetry.scheduler_ticks,
        snap.telemetry.quantum_preempts,
        snap.telemetry.user_page_faults,
        snap.telemetry.last_user_page_fault_addr,
        snap.telemetry.last_user_page_fault_code,
        snap.telemetry.last_user_page_fault_pid,
    );

    match snap.doorbell {
        Some(db) => {
            let _ = write!(
                out,
                "\"doorbell\":{{\"version\":{},\"active\":{},\"total\":{},\"suppressed\":{},\"coalesced\":{}}},",
                db.version,
                db.active_events,
                db.signals_total,
                db.signals_suppressed,
                db.signals_coalesced
            );
        }
        None => out.push_str("\"doorbell\":null,"),
    }

    match snap.lease {
        Some(ls) => {
            let _ = write!(
                out,
                "\"lease\":{{\"version\":{},\"active\":{},\"revoking\":{},\"revoked\":{}}},",
                ls.version, ls.active, ls.revoking, ls.revoked
            );
        }
        None => out.push_str("\"lease\":null,"),
    }

    match snap.xchan {
        Some(x) => {
            let _ = write!(
                out,
                "\"xchan\":{{\"version\":{},\"writes\":{},\"signals_attempted\":{},\"signals_ok\":{},\"last_fill_len\":{},\"last_capacity\":{},\"last_fill_permille\":{},\"last_decision\":{}}},",
                x.version,
                x.writes_total,
                x.signals_attempted,
                x.signals_ok,
                x.last_fill_len,
                x.last_capacity,
                x.last_fill_permille,
                x.last_decision as u32
            );
        }
        None => out.push_str("\"xchan\":null,"),
    }

    match snap.gate {
        Some(g) => {
            let _ = write!(
                out,
                "\"gate\":{{\"version\":{},\"input\":{{\"last_epoch\":{},\"last_entries\":{},\"last_remain\":{},\"last_reason\":{},\"total_drained\":{}}},\"autoscript\":{{\"last_epoch\":{},\"last_entries\":{},\"last_remain\":{},\"last_reason\":{},\"total_drained\":{}}}}},",
                g.version,
                g.input.last_epoch,
                g.input.last_entries,
                g.input.last_remain,
                g.input.last_reason as u32,
                g.input.total_drained,
                g.autoscript.last_epoch,
                g.autoscript.last_entries,
                g.autoscript.last_remain,
                g.autoscript.last_reason as u32,
                g.autoscript.total_drained,
            );
        }
        None => out.push_str("\"gate\":null,"),
    }

    let _ = write!(
        out,
        "\"proc\":{{\"version\":{},\"total\":{},\"active\":{},\"returned\":{},\"running\":{},\"truncated\":{},\"scheduler_ticks\":{},\"entries\":[",
        snap.proc_header.version,
        snap.proc_header.total_slots,
        snap.proc_header.active_count,
        snap.proc_header.returned_count,
        snap.proc_header.running_count,
        snap.proc_header.truncated_count,
        snap.proc_header.scheduler_ticks,
    );

    for (idx, e) in snap.proc_entries.iter().enumerate() {
        if idx > 0 {
            out.push(',');
        }
        let _ = write!(
            out,
            "{{\"pid\":{},\"state\":{},\"core\":{},\"total_ticks\":{},\"last_run_tick\":{},\"cr3\":{}}}",
            e.pid, e.state as u32, e.current_core, e.total_ticks, e.last_run_tick, e.cr3_phys
        );
    }

    out.push_str("]}}}");
    out
}

/// Proc/Sched/Doorbell の軽量サマリ（DiagnosticsOS/Telemetry 用）。
#[derive(Debug, Clone)]
pub struct TelemetrySummaryV1 {
    pub telemetry: TelemetryV1,
    pub proc_header: ProcStatsSnapshotV1,
    pub doorbell: Option<EventTxStatsV1>,
}

pub fn collect_telemetry_summary(max_entries: usize) -> Result<TelemetrySummaryV1> {
    let base = collect_system_snapshot(max_entries)?;
    let mut doorbell = EventTxStatsV1::default();
    let doorbell = crate::eventtx::event_query(&mut doorbell, 0)
        .ok()
        .map(|_| doorbell);

    Ok(TelemetrySummaryV1 {
        telemetry: base.telemetry,
        proc_header: base.proc_header,
        doorbell,
    })
}

/// TelemetrySummary を固定フォーマットの JSON へ変換する（entries なし）。
pub fn telemetry_summary_to_json(snap: &TelemetrySummaryV1) -> String {
    use core::fmt::Write;

    let mut out = String::new();
    let _ = write!(
        out,
        "{{\"telemetry\":{{\"version\":{},\"scheduler_ticks\":{},\"quantum_preempts\":{},\"user_page_faults\":{},\"last_fault_addr\":{},\"last_fault_code\":{},\"last_fault_pid\":{}}},\"proc\":{{\"version\":{},\"total\":{},\"active\":{},\"returned\":{},\"running\":{},\"truncated\":{},\"scheduler_ticks\":{}}},",
        snap.telemetry.version,
        snap.telemetry.scheduler_ticks,
        snap.telemetry.quantum_preempts,
        snap.telemetry.user_page_faults,
        snap.telemetry.last_user_page_fault_addr,
        snap.telemetry.last_user_page_fault_code,
        snap.telemetry.last_user_page_fault_pid,
        snap.proc_header.version,
        snap.proc_header.total_slots,
        snap.proc_header.active_count,
        snap.proc_header.returned_count,
        snap.proc_header.running_count,
        snap.proc_header.truncated_count,
        snap.proc_header.scheduler_ticks,
    );

    match snap.doorbell {
        Some(db) => {
            let _ = write!(
                out,
                "\"doorbell\":{{\"version\":{},\"active\":{},\"total\":{},\"suppressed\":{},\"coalesced\":{}",
                db.version,
                db.active_events,
                db.signals_total,
                db.signals_suppressed,
                db.signals_coalesced
            );
            out.push_str("}}");
        }
        None => out.push_str("\"doorbell\":null}"),
    }

    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{set_query_proc_stats_hook, set_query_telemetry_hook};
    use abi::proc::{ProcStateV1, ProcStatsSnapshotV1};

    fn install_mock_hooks() {
        set_query_telemetry_hook(Some(|| {
            let t = TelemetryV1 {
                version: 99,
                scheduler_ticks: 1234,
                ..Default::default()
            };
            Ok(t)
        }));

        set_query_proc_stats_hook(Some(|header, entries| {
            *header = ProcStatsSnapshotV1 {
                version: 1,
                total_slots: 3,
                active_count: 2,
                returned_count: 2,
                running_count: 1,
                truncated_count: 0,
                scheduler_ticks: 42,
                reserved0: 0,
            };

            let sample = [
                ProcStatEntryV1 {
                    pid: 1,
                    state: ProcStateV1::Running,
                    current_core: 0,
                    reserved0: 0,
                    linux_tgid: 1,
                    total_ticks: 10,
                    last_run_tick: 9,
                    cr3_phys: 0xdead,
                    ..Default::default()
                },
                ProcStatEntryV1 {
                    pid: 2,
                    state: ProcStateV1::Runnable,
                    current_core: 1,
                    reserved0: 0,
                    linux_tgid: 2,
                    total_ticks: 5,
                    last_run_tick: 4,
                    cr3_phys: 0xbeef,
                    ..Default::default()
                },
            ];

            for (dst, src) in entries.iter_mut().zip(sample.iter()) {
                *dst = *src;
            }
            Ok(sample.len())
        }));
    }

    #[test]
    fn ordinance_snapshot_to_json_includes_keys() {
        install_mock_hooks();
        let snap = collect_ordinance_snapshot(4).expect("ordinance snapshot ok");
        let json = ordinance_snapshot_to_json(&snap);
        assert!(json.contains("\"telemetry\""));
        assert!(json.contains("\"doorbell\""));
        assert!(json.contains("\"lease\""));
        assert!(json.contains("\"xchan\""));
        assert!(json.contains("\"gate\""));
        assert!(json.contains("\"proc\""));
    }

    #[test]
    fn telemetry_summary_to_json_includes_keys() {
        install_mock_hooks();
        let snap = collect_telemetry_summary(4).expect("telemetry summary ok");
        let json = telemetry_summary_to_json(&snap);
        assert!(json.contains("\"telemetry\""));
        assert!(json.contains("\"proc\""));
        assert!(json.contains("\"doorbell\""));
    }
}
