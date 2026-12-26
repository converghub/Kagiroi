//! Decide whether to refresh the background or telemetry during composition.
//! Defer both while input is critical and resume from the previous state.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DawnDynamicSurfaceRefreshInputV1 {
    pub pass_mask: u32,
    pub effect_mode: u32,
    pub scene3d_mode: u32,
    pub item_count: usize,
    pub same_run_bound: bool,
    pub accepted: bool,
    pub monotonic_ms: u64,
    pub animation_refresh_enabled: bool,
    pub input_critical: bool,
    pub raw_telemetry_state: u64,
    pub last_graph_state: u64,
    pub last_telemetry_state: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DawnDynamicSurfaceRefreshStateV1 {
    pub graph_state: u64,
    pub telemetry_state: u64,
    pub graph_changed: bool,
    pub telemetry_changed: bool,
}

pub fn dawn_dynamic_surface_refresh_state(
    input: DawnDynamicSurfaceRefreshInputV1,
) -> DawnDynamicSurfaceRefreshStateV1 {
    if input.input_critical {
        return DawnDynamicSurfaceRefreshStateV1 {
            graph_state: 0,
            telemetry_state: 0,
            graph_changed: false,
            telemetry_changed: false,
        };
    }
    let temporal_motion_bucket = if input.animation_refresh_enabled {
        (input.monotonic_ms.saturating_div(250)) & 0xff
    } else {
        0
    };
    let visual_pass_mask = input.pass_mask & !(1 << 6);
    let graph_state = (temporal_motion_bucket << 56)
        | ((visual_pass_mask as u64) << 24)
        | ((input.effect_mode as u64) << 16)
        | ((input.scene3d_mode as u64) << 8)
        | ((input.item_count as u64) << 2)
        | ((input.same_run_bound as u64) << 1)
        | (input.accepted as u64);
    let telemetry_state = input.raw_telemetry_state;
    DawnDynamicSurfaceRefreshStateV1 {
        graph_state,
        telemetry_state,
        graph_changed: graph_state != 0 && input.last_graph_state != graph_state,
        telemetry_changed: telemetry_state != 0 && input.last_telemetry_state != telemetry_state,
    }
}
