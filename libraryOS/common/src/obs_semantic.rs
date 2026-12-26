//! Redacted 診断向け semantic snapshot（v1）。
//!
//! - 生アドレス等を扱わず、意味情報（件数・状態）を中心に要約する。
//! - no_std + alloc で完結し、DiagnosticsOS 側での比較/検証入力として利用する。

extern crate alloc;

use alloc::string::String;
use core::fmt::Write;

use abi::TelemetryV1;
use abi::capability::{CapabilityInfoV1, Rights};
use abi::proc::{ProcStatEntryV1, ProcStateV1, ProcStatsSnapshotV1};

pub const SEMANTIC_SNAPSHOT_VERSION_V1: u32 = 1;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ProcessSemanticSummaryV1 {
    pub total_slots: u32,
    pub active: u32,
    pub running: u32,
    pub runnable: u32,
    pub dormant: u32,
    pub unknown: u32,
    pub returned: u32,
    pub truncated: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SchedulerSemanticSummaryV1 {
    pub scheduler_ticks: u64,
    pub quantum_preempts: u64,
    pub user_page_faults: u64,
    pub last_fault_code: u32,
    pub last_fault_pid: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CapabilitySemanticSummaryV1 {
    pub policy_rev: u32,
    pub total_caps: u32,
    pub readable_caps: u32,
    pub writable_caps: u32,
    pub executable_caps: u32,
    pub mapped_caps: u32,
    pub transfer_caps: u32,
    pub shared_caps: u32,
    pub delegatable_caps: u32,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct SemanticSnapshotV1 {
    pub version: u32,
    pub process: ProcessSemanticSummaryV1,
    pub scheduler: SchedulerSemanticSummaryV1,
    pub capability: CapabilitySemanticSummaryV1,
}

pub fn compose_semantic_snapshot_v1(
    telemetry: &TelemetryV1,
    proc_header: &ProcStatsSnapshotV1,
    proc_entries: &[ProcStatEntryV1],
    capabilities: &[CapabilityInfoV1],
) -> SemanticSnapshotV1 {
    SemanticSnapshotV1 {
        version: SEMANTIC_SNAPSHOT_VERSION_V1,
        process: process_summary_from_snapshot(proc_header, proc_entries),
        scheduler: scheduler_summary_from_telemetry(telemetry),
        capability: capability_summary_from_infos(capabilities),
    }
}

pub fn process_summary_from_snapshot(
    proc_header: &ProcStatsSnapshotV1,
    proc_entries: &[ProcStatEntryV1],
) -> ProcessSemanticSummaryV1 {
    let mut out = ProcessSemanticSummaryV1 {
        total_slots: proc_header.total_slots,
        active: proc_header.active_count,
        returned: proc_header.returned_count,
        running: proc_header.running_count,
        truncated: proc_header.truncated_count,
        ..ProcessSemanticSummaryV1::default()
    };

    for entry in proc_entries {
        match entry.state {
            ProcStateV1::Running => out.running = out.running.saturating_add(1),
            ProcStateV1::Runnable => out.runnable = out.runnable.saturating_add(1),
            ProcStateV1::Dormant => out.dormant = out.dormant.saturating_add(1),
            ProcStateV1::Unknown => out.unknown = out.unknown.saturating_add(1),
        }
    }

    // ヘッダ running_count が 0 以外の場合は kernel 集計を優先する。
    if proc_header.running_count != 0 {
        out.running = proc_header.running_count;
    }

    out
}

pub fn scheduler_summary_from_telemetry(telemetry: &TelemetryV1) -> SchedulerSemanticSummaryV1 {
    SchedulerSemanticSummaryV1 {
        scheduler_ticks: telemetry.scheduler_ticks,
        quantum_preempts: telemetry.quantum_preempts,
        user_page_faults: telemetry.user_page_faults,
        last_fault_code: telemetry.last_user_page_fault_code,
        last_fault_pid: telemetry.last_user_page_fault_pid,
    }
}

pub fn capability_summary_from_infos(
    capabilities: &[CapabilityInfoV1],
) -> CapabilitySemanticSummaryV1 {
    let mut out = CapabilitySemanticSummaryV1 {
        policy_rev: crate::spawn_policy::POLICY_REV,
        total_caps: capabilities.len() as u32,
        ..CapabilitySemanticSummaryV1::default()
    };

    for cap in capabilities {
        let rights = Rights::from_bits_truncate(cap.rights);
        if rights.contains(Rights::R) {
            out.readable_caps = out.readable_caps.saturating_add(1);
        }
        if rights.contains(Rights::W) {
            out.writable_caps = out.writable_caps.saturating_add(1);
        }
        if rights.contains(Rights::X) {
            out.executable_caps = out.executable_caps.saturating_add(1);
        }
        if rights.contains(Rights::M) {
            out.mapped_caps = out.mapped_caps.saturating_add(1);
        }
        if rights.contains(Rights::T) {
            out.transfer_caps = out.transfer_caps.saturating_add(1);
        }
        if rights.contains(Rights::S) {
            out.shared_caps = out.shared_caps.saturating_add(1);
        }
        if rights.contains(Rights::D) {
            out.delegatable_caps = out.delegatable_caps.saturating_add(1);
        }
    }

    out
}

pub fn semantic_snapshot_to_json(snapshot: &SemanticSnapshotV1) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "{{\"version\":{},\"process\":{{\"total\":{},\"active\":{},\"running\":{},\"runnable\":{},\"dormant\":{},\"unknown\":{},\"returned\":{},\"truncated\":{}}},\"scheduler\":{{\"scheduler_ticks\":{},\"quantum_preempts\":{},\"user_page_faults\":{},\"last_fault_code\":{},\"last_fault_pid\":{}}},\"capability\":{{\"policy_rev\":{},\"total_caps\":{},\"readable\":{},\"writable\":{},\"executable\":{},\"mapped\":{},\"transfer\":{},\"shared\":{},\"delegatable\":{}}}}}",
        snapshot.version,
        snapshot.process.total_slots,
        snapshot.process.active,
        snapshot.process.running,
        snapshot.process.runnable,
        snapshot.process.dormant,
        snapshot.process.unknown,
        snapshot.process.returned,
        snapshot.process.truncated,
        snapshot.scheduler.scheduler_ticks,
        snapshot.scheduler.quantum_preempts,
        snapshot.scheduler.user_page_faults,
        snapshot.scheduler.last_fault_code,
        snapshot.scheduler.last_fault_pid,
        snapshot.capability.policy_rev,
        snapshot.capability.total_caps,
        snapshot.capability.readable_caps,
        snapshot.capability.writable_caps,
        snapshot.capability.executable_caps,
        snapshot.capability.mapped_caps,
        snapshot.capability.transfer_caps,
        snapshot.capability.shared_caps,
        snapshot.capability.delegatable_caps,
    );
    out
}
