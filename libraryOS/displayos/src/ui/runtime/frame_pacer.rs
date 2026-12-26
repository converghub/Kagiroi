#![allow(dead_code)]

pub const FRAME_PACER_RECEIPT_SCHEMA_V1: &str = "kagiroi.displayos.frame_pacer_receipt.v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FramePacerInputV1 {
    pub target_hz: u64,
    pub burst_hz: u64,
    pub input_boost_window_ms: u64,
    pub animation_active: bool,
    pub idle_heartbeat_ms: u64,
    pub present_budget_us: u64,
    pub frame_p95_us: u32,
    pub frame_p99_us: u32,
    pub input_p95_us: u32,
    pub input_p99_us: u32,
    pub input_max_us: u32,
    pub input_sample_count: u64,
    pub render_drop_count: u64,
    pub input_drop_count: u64,
    pub measurement_source: &'static str,
    pub screenshot_only_claim: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FramePacerReceiptV1 {
    pub schema: &'static str,
    pub target_hz: u64,
    pub burst_hz: u64,
    pub input_boost_window_ms: u64,
    pub animation_active: bool,
    pub idle_heartbeat_ms: u64,
    pub present_budget_us: u64,
    pub frame_p95_us: u32,
    pub frame_p99_us: u32,
    pub input_p95_us: u32,
    pub input_p99_us: u32,
    pub input_max_us: u32,
    pub input_sample_count: u64,
    pub render_drop_count: u64,
    pub input_drop_count: u64,
    pub measurement_source: &'static str,
    pub degraded_reason: &'static str,
    pub screenshot_is_proof: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub blocking_reason: &'static str,
}

pub fn present_budget_us(target_hz: u64) -> u64 {
    if target_hz == 0 {
        return 0;
    }
    1_000_000u64.saturating_div(target_hz.max(1)).max(1)
}

pub fn latency_green_budget_us(present_budget_us: u64) -> u64 {
    present_budget_us
        .saturating_mul(2)
        .max(present_budget_us)
        .max(25_000)
}

pub fn frame_pacer_receipt(input: FramePacerInputV1) -> FramePacerReceiptV1 {
    let target_ok = (30..=240).contains(&input.target_hz);
    let burst_ok = input.burst_hz > 0 && input.burst_hz <= 240;
    let boost_ok = input.input_boost_window_ms > 0 && input.input_boost_window_ms <= 1000;
    let idle_ok = input.idle_heartbeat_ms > 0;
    let budget_ok = input.present_budget_us > 0;
    let latency_order_ok = input.frame_p99_us >= input.frame_p95_us;
    let latency_budget_ok = input.frame_p95_us == 0
        || (input.frame_p95_us as u64) <= latency_green_budget_us(input.present_budget_us);
    let source_ok = !input.measurement_source.is_empty();
    let degraded_reason = if input.frame_p95_us == 0 && input.input_p95_us == 0 {
        "latency_samples_pending"
    } else if input.present_budget_us == 0 {
        "present_budget_unmeasured"
    } else if !latency_budget_ok {
        "steady_frame_p95_over_green_budget"
    } else {
        "not_applicable"
    };
    let accepted = target_ok
        && burst_ok
        && boost_ok
        && idle_ok
        && budget_ok
        && latency_order_ok
        && latency_budget_ok
        && source_ok
        && !input.screenshot_only_claim
        && !input.release_proof;
    let blocking_reason = if accepted {
        "not_applicable"
    } else if !target_ok {
        "FRAME_PACER_TARGET_HZ_OUT_OF_RANGE"
    } else if !burst_ok {
        "FRAME_PACER_BURST_HZ_OUT_OF_RANGE"
    } else if !boost_ok {
        "FRAME_PACER_INPUT_BOOST_WINDOW_INVALID"
    } else if !idle_ok {
        "FRAME_PACER_IDLE_HEARTBEAT_MISSING"
    } else if !budget_ok {
        "FRAME_PACER_PRESENT_BUDGET_MISSING"
    } else if !latency_order_ok {
        "FRAME_PACER_LATENCY_ORDER_INVALID"
    } else if !latency_budget_ok {
        "FRAME_PACER_STEADY_P95_OVER_BUDGET"
    } else if !source_ok {
        "FRAME_PACER_MEASUREMENT_SOURCE_MISSING"
    } else if input.screenshot_only_claim {
        "FRAME_PACER_SCREENSHOT_ONLY"
    } else {
        "FRAME_PACER_RELEASE_PROOF_OVERCLAIM"
    };
    FramePacerReceiptV1 {
        schema: FRAME_PACER_RECEIPT_SCHEMA_V1,
        target_hz: input.target_hz,
        burst_hz: input.burst_hz,
        input_boost_window_ms: input.input_boost_window_ms,
        animation_active: input.animation_active,
        idle_heartbeat_ms: input.idle_heartbeat_ms,
        present_budget_us: input.present_budget_us,
        frame_p95_us: input.frame_p95_us,
        frame_p99_us: input.frame_p99_us,
        input_p95_us: input.input_p95_us,
        input_p99_us: input.input_p99_us,
        input_max_us: input.input_max_us,
        input_sample_count: input.input_sample_count,
        render_drop_count: input.render_drop_count,
        input_drop_count: input.input_drop_count,
        measurement_source: input.measurement_source,
        degraded_reason,
        screenshot_is_proof: false,
        release_proof: input.release_proof,
        acceptance_eligible: accepted,
        blocking_reason,
    }
}
