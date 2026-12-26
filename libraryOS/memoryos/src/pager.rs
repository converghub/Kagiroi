//! MemoryOS pager helpers shared across libOS implementations.
//!
//! This module provides a small, display-independent interface for:
//! - swap-in on page fault
//! - optional demand-zero handling (caller-supplied)
//! - reclaim drive hooks
//! - recovery reset hooks

use abi::TelemetryV1;
use libos_common::event::{EVENT_TYPE_PGF, ExoEvent};

use crate::{reclaim, swap};

/// Telemetry snapshot relevant to page fault handling.
#[derive(Clone, Copy, Debug, Default)]
pub struct PageFaultTelemetry {
    pub version: u32,
    pub user_faults: u64,
    pub last_addr: u64,
    pub last_code: u32,
    pub last_pid: u32,
}

impl From<TelemetryV1> for PageFaultTelemetry {
    fn from(t: TelemetryV1) -> Self {
        Self {
            version: t.version,
            user_faults: t.user_page_faults,
            last_addr: t.last_user_page_fault_addr,
            last_code: t.last_user_page_fault_code,
            last_pid: t.last_user_page_fault_pid,
        }
    }
}

/// Page fault event metadata for logging or policy decisions.
#[derive(Clone, Copy, Debug)]
pub struct PageFaultInfo {
    pub fault_addr: u64,
    pub error_code: u32,
    pub telemetry: Option<PageFaultTelemetry>,
}

impl PageFaultInfo {
    /// PID hint if telemetry is available.
    pub fn pid_hint(&self) -> Option<u32> {
        self.telemetry
            .as_ref()
            .map(|t| t.last_pid)
            .filter(|pid| *pid != 0)
    }
}

/// Outcome of a page fault handling attempt.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PageFaultAction {
    /// Skip because PID hint does not match the configured filter.
    SkippedPid,
    /// Swapped in by MemoryOS.
    SwappedIn,
    /// Demand-zero mapping succeeded.
    DemandZero,
    /// Not handled.
    Unhandled,
}

#[derive(Clone, Copy, Debug)]
pub struct PageFaultResult {
    pub info: PageFaultInfo,
    pub action: PageFaultAction,
}

/// Configuration for page fault handling.
#[derive(Clone, Copy, Debug)]
pub struct PgfConfig {
    pub enable_swap: bool,
    pub enable_demand_zero: bool,
    pub pid_filter: Option<u32>,
}

impl Default for PgfConfig {
    fn default() -> Self {
        Self {
            enable_swap: true,
            enable_demand_zero: true,
            pid_filter: None,
        }
    }
}

fn build_info(addr: u64, code: u32) -> PageFaultInfo {
    let telemetry = libos_common::query_telemetry()
        .ok()
        .map(PageFaultTelemetry::from);
    PageFaultInfo {
        fault_addr: addr,
        error_code: code,
        telemetry,
    }
}

fn should_skip_pid(info: &PageFaultInfo, cfg: &PgfConfig) -> bool {
    let Some(filter) = cfg.pid_filter else {
        return false;
    };
    let Some(pid) = info.pid_hint() else {
        return true;
    };
    pid != filter
}

fn handle_info_with<F>(info: PageFaultInfo, cfg: PgfConfig, demand_zero: &mut F) -> PageFaultResult
where
    F: FnMut(u64, u32) -> bool,
{
    if should_skip_pid(&info, &cfg) {
        return PageFaultResult {
            info,
            action: PageFaultAction::SkippedPid,
        };
    }

    if cfg.enable_swap && reclaim::try_swap_in_fault(info.fault_addr, info.error_code) {
        return PageFaultResult {
            info,
            action: PageFaultAction::SwappedIn,
        };
    }

    if cfg.enable_demand_zero && demand_zero(info.fault_addr, info.error_code) {
        reclaim::record_zero_page(info.fault_addr, info.error_code);
        return PageFaultResult {
            info,
            action: PageFaultAction::DemandZero,
        };
    }

    PageFaultResult {
        info,
        action: PageFaultAction::Unhandled,
    }
}

/// Handle a page fault event from the shared event ring.
pub fn handle_event_with<F>(
    event: &ExoEvent,
    cfg: PgfConfig,
    mut demand_zero: F,
) -> Option<PageFaultResult>
where
    F: FnMut(u64, u32) -> bool,
{
    if event.type_ != EVENT_TYPE_PGF {
        return None;
    }
    let info = build_info(event.data64, event.data32);
    Some(handle_info_with(info, cfg, &mut demand_zero))
}

/// Handle a page fault event without demand-zero support.
pub fn handle_event(event: &ExoEvent, cfg: PgfConfig) -> Option<PageFaultResult> {
    handle_event_with(event, cfg, |_addr, _code| false)
}

/// Handle a direct user page fault (non-ring path).
pub fn handle_fault_with<F>(
    addr: u64,
    code: u32,
    cfg: PgfConfig,
    mut demand_zero: F,
) -> PageFaultResult
where
    F: FnMut(u64, u32) -> bool,
{
    let info = build_info(addr, code);
    handle_info_with(info, cfg, &mut demand_zero)
}

/// Initialize reclaim tracking.
pub fn init_tracker() {
    reclaim::init_tracker();
}

/// Drive reclaim polling once.
pub fn drive_reclaim() {
    reclaim::drive();
}

/// Reclaim statistics snapshot.
pub fn stats() -> libos_common::ReclaimStats {
    reclaim::stats()
}

/// Reset reclaim/swap state on recovery boundaries.
pub fn reset_for_recovery(reason: &'static str) {
    reclaim::reset_state(reason);
    swap::reset_for_recovery(reason);
}
