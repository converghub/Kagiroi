//! Improvement telemetry schema and JSONL encoder.

extern crate alloc;

use alloc::string::String;
use core::fmt::Write;

pub const IMPROVEMENT_TELEMETRY_VERSION_V1: u32 = 1;

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ImprovementPhase {
    #[default]
    Discover = 0,
    Plan = 1,
    Implement = 2,
    Verify = 3,
    Deploy = 4,
    Rollback = 5,
}

impl ImprovementPhase {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Discover => "discover",
            Self::Plan => "plan",
            Self::Implement => "implement",
            Self::Verify => "verify",
            Self::Deploy => "deploy",
            Self::Rollback => "rollback",
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChangeSurface {
    Kernel = 0,
    #[default]
    LibosCommon = 1,
    DisplayOs = 2,
    RuntimeIo = 3,
    Tooling = 4,
    Docs = 5,
}

impl ChangeSurface {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Kernel => "kernel",
            Self::LibosCommon => "libos_common",
            Self::DisplayOs => "display_os",
            Self::RuntimeIo => "runtime_io",
            Self::Tooling => "tooling",
            Self::Docs => "docs",
        }
    }
}

#[repr(u8)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ApprovalMode {
    #[default]
    Manual = 0,
    Auto = 1,
    FailClosed = 2,
}

impl ApprovalMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Manual => "manual",
            Self::Auto => "auto",
            Self::FailClosed => "fail_closed",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImprovementTelemetryV1 {
    pub version: u32,
    pub ts_ms: u64,
    pub attempt: u32,
    pub phase: ImprovementPhase,
    pub change_surface: ChangeSurface,
    pub approval_mode: ApprovalMode,
    pub blocked: bool,
    pub summary: String,
}

impl Default for ImprovementTelemetryV1 {
    fn default() -> Self {
        Self {
            version: IMPROVEMENT_TELEMETRY_VERSION_V1,
            ts_ms: 0,
            attempt: 1,
            phase: ImprovementPhase::default(),
            change_surface: ChangeSurface::default(),
            approval_mode: ApprovalMode::default(),
            blocked: false,
            summary: String::new(),
        }
    }
}

/// Improvement telemetry -> JSONL (single-line JSON, no trailing newline).
pub fn to_json_line(telemetry: &ImprovementTelemetryV1) -> String {
    let mut out = String::new();
    let _ = write!(
        out,
        "{{\"version\":{},\"ts_ms\":{},\"attempt\":{},\"phase\":\"{}\",\"change_surface\":\"{}\",\"approval_mode\":\"{}\",\"blocked\":{},\"summary\":\"",
        telemetry.version,
        telemetry.ts_ms,
        telemetry.attempt,
        telemetry.phase.as_str(),
        telemetry.change_surface.as_str(),
        telemetry.approval_mode.as_str(),
        telemetry.blocked
    );
    push_json_escaped(&mut out, telemetry.summary.as_str());
    out.push_str("\"}");
    out
}

fn push_json_escaped(out: &mut String, input: &str) {
    for ch in input.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => {
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_sets_v1_and_attempt() {
        let t = ImprovementTelemetryV1::default();
        assert_eq!(t.version, IMPROVEMENT_TELEMETRY_VERSION_V1);
        assert_eq!(t.attempt, 1);
        assert_eq!(t.phase, ImprovementPhase::Discover);
        assert_eq!(t.change_surface, ChangeSurface::LibosCommon);
        assert_eq!(t.approval_mode, ApprovalMode::Manual);
    }
}
