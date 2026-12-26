#![allow(dead_code)]

pub const DIRECT_SCANOUT_RECEIPT_SCHEMA_V1: &str = "kagiroi.displayos.direct_scanout_receipt.v1";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirectScanoutReceiptInputV1 {
    pub target_surface_id: u64,
    pub target_buffer_id: u64,
    pub output_w: u16,
    pub output_h: u16,
    pub surface_w: u16,
    pub surface_h: u16,
    pub direct_scanout_active: bool,
    pub overlay_pending: bool,
    pub cursor_overlay_pending: bool,
    pub overlay_invalidated: bool,
    pub render_graph_same_run: bool,
    pub surface_cache_entries: u16,
    pub surface_cache_hit: bool,
    pub fallback_reason: &'static str,
    pub screenshot_only_claim: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirectScanoutReceiptV1 {
    pub schema: &'static str,
    pub target_surface_id: u64,
    pub target_buffer_id: u64,
    pub direct_candidate: bool,
    pub direct_scanout_active: bool,
    pub fallback_typed: bool,
    pub fallback_reason: &'static str,
    pub overlay_invalidated: bool,
    pub render_graph_same_run: bool,
    pub surface_cache_entries: u16,
    pub surface_cache_hit: bool,
    pub screenshot_is_proof: bool,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
    pub blocking_reason: &'static str,
}

pub fn direct_scanout_receipt(input: DirectScanoutReceiptInputV1) -> DirectScanoutReceiptV1 {
    let target_bound = input.target_surface_id != 0 && input.target_buffer_id != 0;
    let direct_candidate = target_bound
        && input.output_w > 0
        && input.output_h > 0
        && input.output_w == input.surface_w
        && input.output_h == input.surface_h;
    let fallback_typed = input.direct_scanout_active || input.fallback_reason != "not_applicable";
    let overlay_ok =
        (!input.overlay_pending && !input.cursor_overlay_pending) || input.overlay_invalidated;
    let cache_bound = input.surface_cache_entries > 0 && input.surface_cache_hit;
    let accepted = direct_candidate
        && fallback_typed
        && overlay_ok
        && input.render_graph_same_run
        && cache_bound
        && !input.screenshot_only_claim
        && !input.release_proof;
    let blocking_reason = if accepted {
        "not_applicable"
    } else if !target_bound {
        "DIRECT_SCANOUT_TARGET_MISSING"
    } else if !direct_candidate {
        "DIRECT_SCANOUT_CANDIDATE_DIMENSION_MISMATCH"
    } else if !fallback_typed {
        "DIRECT_SCANOUT_FALLBACK_REASON_MISSING"
    } else if !overlay_ok {
        "DIRECT_SCANOUT_OVERLAY_INVALIDATION_MISSING"
    } else if !input.render_graph_same_run {
        "DIRECT_SCANOUT_RENDER_GRAPH_SAME_RUN_MISSING"
    } else if !cache_bound {
        "SURFACE_CACHE_TELEMETRY_MISSING"
    } else if input.screenshot_only_claim {
        "DIRECT_SCANOUT_SCREENSHOT_ONLY"
    } else if input.release_proof {
        "DIRECT_SCANOUT_RELEASE_PROOF_OVERCLAIM"
    } else {
        "DIRECT_SCANOUT_RECEIPT_INVALID"
    };
    DirectScanoutReceiptV1 {
        schema: DIRECT_SCANOUT_RECEIPT_SCHEMA_V1,
        target_surface_id: input.target_surface_id,
        target_buffer_id: input.target_buffer_id,
        direct_candidate,
        direct_scanout_active: input.direct_scanout_active,
        fallback_typed,
        fallback_reason: input.fallback_reason,
        overlay_invalidated: input.overlay_invalidated,
        render_graph_same_run: input.render_graph_same_run,
        surface_cache_entries: input.surface_cache_entries,
        surface_cache_hit: input.surface_cache_hit,
        screenshot_is_proof: false,
        acceptance_eligible: accepted,
        release_proof: false,
        blocking_reason,
    }
}
