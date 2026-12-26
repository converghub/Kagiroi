//! TVD / xchan / orchestrator 周辺の「ユーザ空間」テレメトリ（v0）。
//!
//! - kernel の `SYS_EXO_TELEMETRY` / `exo_event_query` とは別に、
//!   userland 側でしか観測できない backlog/flow 制御の状態をスナップショット化する。
//! - 依存関係を増やさないため、no_std で完結する POD に限定する。

pub const XCHAN_FLOW_TELEMETRY_VERSION_V1: u32 = 1;
pub const GATE_FLOW_TELEMETRY_VERSION_V1: u32 = 1;

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum XchanDoorbellDecisionV1 {
    #[default]
    Noop = 0,
    SignalEmptyToNonEmpty = 1,
    SignalThreshold = 2,
    SignalMaxWrites = 3,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct XchanFlowTelemetryV1 {
    pub version: u32, // = XCHAN_FLOW_TELEMETRY_VERSION_V1

    pub writes_total: u64,
    pub signals_attempted: u64,
    pub signals_ok: u64,

    pub last_fill_len: u32,
    pub last_capacity: u32,
    pub last_fill_permille: u32, // 0..=1000
    pub last_decision: XchanDoorbellDecisionV1,
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum GateDrainReasonV1 {
    #[default]
    Unknown = 0,
    StateRelease = 1,
    Tick = 2,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GateQueueDrainTelemetryV1 {
    pub last_epoch: u64,
    pub last_entries: u32,
    pub last_remain: u32,
    pub last_reason: GateDrainReasonV1,
    pub total_drained: u64,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GateFlowTelemetryV1 {
    pub version: u32, // = GATE_FLOW_TELEMETRY_VERSION_V1
    pub input: GateQueueDrainTelemetryV1,
    pub autoscript: GateQueueDrainTelemetryV1,
}
