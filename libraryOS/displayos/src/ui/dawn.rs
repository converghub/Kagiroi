#![allow(dead_code)]

use crate::ui::autogenesis_feed;
use crate::ui::command_palette;
use crate::ui::compositor;
use crate::ui::gpu::scene3d::{self, Scene3dMode};
use crate::ui::material::{self, MaterialPrimitive};
use crate::ui::renderer_engine;
use crate::ui::runtime;
use crate::ui::scenegraph;
use crate::ui::startup_phase;
use crate::ui::text::{self, FontRunStyleV1, ProofIconKind, ProofIconV1, TextSize};
use crate::ui::visual_design::DAWN_COLOR_TOKENS_V3;

pub const DAWN_ZERO_CONTRACT: &str = "kagiroi.displayos.dawn_zero.surface.v1";
pub const DAWN2_VISUAL_RECEIPT_SCHEMA: &str = "kagiroi.displayos.visual_receipt.v1";
pub const DAWN_HOTLOAD_APPLY_RECEIPT_SCHEMA: &str =
    "kagiroi.diagnosticsos.dev_hotload.apply_receipt.v1";
pub const DAWN_HOTLOAD_CONSISTENCY_CONTRACT: &str =
    "kagiroi.displayos.dawn_hotload.consistency_receipt.v1";
pub const DAWN_ZERO_TITLE: &str = "KAGIROI DAWN / OUTER-CODEX LINK";
pub const DAWN_ZERO_OBSERVED: &str = "Kagiroi is being observed.";
pub const DAWN2_VISUAL_MODEL: &str = "dawn2-reactor-cockpit-v1";
pub const PRODUCT_SURFACE_SHOW_DIAGNOSTIC_RAILS: bool = false;
pub const PRODUCT_SURFACE_SHOW_BOTTOM_DOCK: bool = false;
pub const DAWN_CINEMATIC_BACKGROUND_DEFAULT_ENABLED: bool = false;
pub const DAWN_CINEMATIC_BACKGROUND_BUDGET_GREEN_DEFAULT: bool = false;
pub const DAWN_CINEMATIC_BACKGROUND_RESTORE_POLICY: &str = "governed_idle_budget_only";
pub const DAWN_INPUT_CRITICAL_MAX_PRESENT_MESH_LAYERS: i32 = 2;
pub const DAWN_INPUT_CRITICAL_MAX_PRESENT_MESH_PARTICLES: i32 = 0;
pub const DAWN_INPUT_CRITICAL_BACKGROUND_WINDOW_MS: u64 = 1_200;
pub const DAWN_INPUT_JANK_GUARD_P95_BUDGET_US: u32 = 4_000;
pub const DAWN_INPUT_JANK_GUARD_MAX_BUDGET_US: u32 = 8_333;
pub const DAWN_INPUT_JANK_GUARD_MIN_SAMPLE_COUNT: u64 = 32;
pub const DAWN2_REQUIRED_NODES: [&str; 6] = [
    "central_reactor",
    "proof_boundary",
    "system_vitals",
    "timeline",
    "capability_flow",
    "current_blocker",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DawnBackgroundQualityV1 {
    InputCritical,
    CinematicIdle,
}

impl DawnBackgroundQualityV1 {
    pub const fn rich_background_enabled(self) -> bool {
        matches!(self, Self::CinematicIdle)
    }

    pub const fn animated_phase_enabled(self) -> bool {
        matches!(self, Self::CinematicIdle)
    }

    pub const fn present_mesh_layers(self) -> i32 {
        match self {
            Self::InputCritical => DAWN_INPUT_CRITICAL_MAX_PRESENT_MESH_LAYERS,
            Self::CinematicIdle => 6,
        }
    }

    pub const fn present_mesh_particles(self) -> i32 {
        match self {
            Self::InputCritical => DAWN_INPUT_CRITICAL_MAX_PRESENT_MESH_PARTICLES,
            Self::CinematicIdle => 10,
        }
    }
}

pub const fn dawn_background_quality_for_input_recent(
    input_recent: bool,
) -> DawnBackgroundQualityV1 {
    dawn_background_quality_for_runtime(input_recent, true)
}

pub const fn dawn_background_quality_for_runtime(
    input_recent: bool,
    cinematic_background_enabled: bool,
) -> DawnBackgroundQualityV1 {
    dawn_background_quality_for_runtime_guarded(input_recent, false, cinematic_background_enabled)
}

pub const fn dawn_background_quality_for_runtime_guarded(
    input_recent: bool,
    input_jank_guard_active: bool,
    cinematic_background_enabled: bool,
) -> DawnBackgroundQualityV1 {
    if input_recent || input_jank_guard_active || !cinematic_background_enabled {
        DawnBackgroundQualityV1::InputCritical
    } else {
        DawnBackgroundQualityV1::CinematicIdle
    }
}

pub const fn dawn_cinematic_background_enabled_for_runtime(
    input_recent: bool,
    explicit_cinematic_request: bool,
    budget_green: bool,
    readability_guard_bound: bool,
) -> bool {
    dawn_cinematic_background_enabled_for_runtime_guarded(
        input_recent,
        false,
        explicit_cinematic_request,
        budget_green,
        readability_guard_bound,
    )
}

pub const fn dawn_cinematic_background_enabled_for_runtime_guarded(
    input_recent: bool,
    input_jank_guard_active: bool,
    explicit_cinematic_request: bool,
    budget_green: bool,
    readability_guard_bound: bool,
) -> bool {
    explicit_cinematic_request
        && budget_green
        && readability_guard_bound
        && !input_recent
        && !input_jank_guard_active
}

fn dawn_runtime_input_recent() -> bool {
    #[cfg(test)]
    {
        false
    }
    #[cfg(not(test))]
    {
        runtime::input_recent(
            crate::orchestrator::monotonic_ms(),
            DAWN_INPUT_CRITICAL_BACKGROUND_WINDOW_MS,
        )
    }
}

fn dawn_runtime_input_jank_guard_active() -> bool {
    #[cfg(test)]
    {
        false
    }
    #[cfg(not(test))]
    {
        runtime::input_jank_guard_active(
            crate::orchestrator::monotonic_ms(),
            DAWN_INPUT_CRITICAL_BACKGROUND_WINDOW_MS,
            DAWN_INPUT_JANK_GUARD_P95_BUDGET_US,
            DAWN_INPUT_JANK_GUARD_MAX_BUDGET_US,
            DAWN_INPUT_JANK_GUARD_MIN_SAMPLE_COUNT,
        )
    }
}

pub fn dawn_runtime_input_critical_background_active() -> bool {
    dawn_runtime_input_recent() || dawn_runtime_input_jank_guard_active()
}

pub fn dawn_runtime_background_quality() -> DawnBackgroundQualityV1 {
    let input_recent = dawn_runtime_input_recent();
    let input_jank_guard_active = dawn_runtime_input_jank_guard_active();
    let cinematic_background_enabled = dawn_cinematic_background_enabled_for_runtime_guarded(
        input_recent,
        input_jank_guard_active,
        DAWN_CINEMATIC_BACKGROUND_DEFAULT_ENABLED,
        DAWN_CINEMATIC_BACKGROUND_BUDGET_GREEN_DEFAULT,
        true,
    );
    dawn_background_quality_for_runtime_guarded(
        input_recent,
        input_jank_guard_active,
        cinematic_background_enabled,
    )
}

pub fn dawn_runtime_background_animation_enabled() -> bool {
    dawn_runtime_background_quality().animated_phase_enabled()
}
pub const DAWN2_REQUIRED_REGIONS: [&str; 6] = [
    "reactor_core",
    "proof_boundary_panel",
    "system_vital_panel",
    "timeline",
    "capability_flow",
    "current_blocker",
];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DawnStepStatus {
    Accepted,
    Sealed,
    Armed,
    Waiting,
    Pending,
    Invalid,
}

impl DawnStepStatus {
    const fn marker(self) -> &'static str {
        match self {
            Self::Accepted => "[x]",
            Self::Sealed => "[seal]",
            Self::Armed => "[arm]",
            Self::Waiting => "[wait]",
            Self::Pending => "[ ]",
            Self::Invalid => "[!]",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DawnReceiptBindingV1 {
    pub receipt_name: &'static str,
    pub source_state: &'static str,
    pub source_digest_bound: bool,
    pub same_run_bound: bool,
    pub screenshot_only: bool,
    pub acceptance_eligible: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DawnStepStateV1 {
    pub label: &'static str,
    pub status: DawnStepStatus,
    pub binding: DawnReceiptBindingV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DawnSurfaceStateV1 {
    pub contract: &'static str,
    pub width_px: u16,
    pub height_px: u16,
    pub title: &'static str,
    pub observed_text: &'static str,
    pub title_visible: bool,
    pub observed_text_visible: bool,
    pub screenshot_is_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DawnZeroStateV1 {
    pub surface: DawnSurfaceStateV1,
    pub steps: [DawnStepStateV1; 9],
    pub dawn_complete: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dawn2VisualReceiptInputV1<'a> {
    pub required_nodes_present: bool,
    pub central_reactor_present: bool,
    pub proof_boundary_present: bool,
    pub system_vitals_present: bool,
    pub timeline_present: bool,
    pub capability_flow_present: bool,
    pub blocker_posture_present: bool,
    pub scene_graph_digest: &'a str,
    pub render_graph_digest: &'a str,
    pub visual_review_loop_digest: &'a str,
    pub same_run_binding: bool,
    pub guest_or_live_receipt_present: bool,
    pub screenshot_is_proof: bool,
    pub acceptance_eligible_claimed: bool,
    pub release_proof: bool,
    pub negative_screenshot_only_rejected: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Dawn2VisualReceiptV1<'a> {
    pub schema: &'static str,
    pub visual_model: &'static str,
    pub scene_graph_digest: &'a str,
    pub render_graph_digest: &'a str,
    pub visual_review_loop_digest: &'a str,
    pub required_nodes_present: bool,
    pub required_regions_present: bool,
    pub scene_graph_digest_bound: bool,
    pub render_graph_digest_bound: bool,
    pub visual_review_loop_digest_bound: bool,
    pub same_run_binding: bool,
    pub guest_or_live_receipt_present: bool,
    pub screenshot_is_proof: bool,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
    pub negative_screenshot_only_rejected: bool,
    pub blocking_reason: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DawnReceiptV1 {
    pub receipt_name: &'static str,
    pub source_state: &'static str,
    pub source_digest_bound: bool,
    pub same_run_bound: bool,
    pub screenshot_only: bool,
    pub acceptance_eligible: bool,
    pub invalid: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DawnReceiptSetV1<'a> {
    pub receipts: &'a [DawnReceiptV1],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DawnHotloadConsistencyInputV1<'a> {
    pub service: &'a str,
    pub capsule_digest_bound: bool,
    pub manifest_digest_bound: bool,
    pub guest_apply_receipt: bool,
    pub same_run_bound: bool,
    pub screenshot_only: bool,
    pub serial_grep_only: bool,
    pub visual_receipt_consistent: bool,
    pub rollback_or_restore_anchor: bool,
    pub dawn_state: &'a DawnZeroStateV1,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DawnHotloadDawnConsistencyV1 {
    pub surface_delta_ok: bool,
    pub input_route_ok: bool,
    pub visual_consistency_ok: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DawnHotloadApplyReceiptInputV1<'a> {
    pub run_id: &'a str,
    pub command_id: &'a str,
    pub service: &'a str,
    pub capsule_sha256: &'a str,
    pub manifest_sha256: &'a str,
    pub pre_state_digest: &'a str,
    pub post_state_digest: &'a str,
    pub guest_digest_match: bool,
    pub same_run_binding: bool,
    pub guest_ack: bool,
    pub dawn_consistency: DawnHotloadDawnConsistencyV1,
    pub rollback_anchor: &'a str,
    pub screenshot_only_success: bool,
    pub serial_grep_success: bool,
    pub host_echo_only: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct HotloadApplyReceiptV1<'a> {
    pub schema: &'static str,
    pub run_id: &'a str,
    pub command_id: &'a str,
    pub service: &'a str,
    pub capsule_sha256: &'a str,
    pub manifest_sha256: &'a str,
    pub pre_state_digest: &'a str,
    pub post_state_digest: &'a str,
    pub guest_digest_match: bool,
    pub same_run_binding: bool,
    pub guest_ack: bool,
    pub dawn_consistency: DawnHotloadDawnConsistencyV1,
    pub rollback_anchor: &'a str,
    pub screenshot_only_success: bool,
    pub serial_grep_success: bool,
    pub host_echo_only: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub blocking_reason: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DawnHotloadConsistencyReceiptV1 {
    pub contract: &'static str,
    pub service: &'static str,
    pub capsule_digest_bound: bool,
    pub manifest_digest_bound: bool,
    pub guest_apply_receipt: bool,
    pub same_run_bound: bool,
    pub dawn_state_valid: bool,
    pub visual_receipt_consistent: bool,
    pub screenshot_is_proof: bool,
    pub serial_grep_is_proof: bool,
    pub rollback_or_restore_anchor: bool,
    pub acceptance_eligible: bool,
    pub blocking_reason: &'static str,
}

pub fn dawn_hotload_apply_receipt(
    input: DawnHotloadApplyReceiptInputV1<'_>,
) -> HotloadApplyReceiptV1<'_> {
    let service_ok = input.service == "displayos";
    let run_bound = !input.run_id.is_empty() && !input.command_id.is_empty();
    let capsule_bound = digest_ref_valid(input.capsule_sha256);
    let manifest_bound = digest_ref_valid(input.manifest_sha256);
    let pre_bound = digest_ref_valid(input.pre_state_digest);
    let post_bound = digest_ref_valid(input.post_state_digest);
    let rollback_bound = !input.rollback_anchor.trim().is_empty();
    let dawn_ok = input.dawn_consistency.surface_delta_ok
        && input.dawn_consistency.input_route_ok
        && input.dawn_consistency.visual_consistency_ok;
    let accepted = service_ok
        && run_bound
        && capsule_bound
        && manifest_bound
        && pre_bound
        && post_bound
        && input.guest_digest_match
        && input.same_run_binding
        && input.guest_ack
        && dawn_ok
        && rollback_bound
        && !input.screenshot_only_success
        && !input.serial_grep_success
        && !input.host_echo_only
        && !input.release_proof;
    let blocking_reason = if accepted {
        "not_applicable"
    } else if !service_ok {
        "DAWN_HOTLOAD_SERVICE_MISMATCH"
    } else if !run_bound {
        "DAWN_HOTLOAD_RUN_BINDING_MISSING"
    } else if !capsule_bound || !manifest_bound || !input.guest_digest_match {
        "DAWN_HOTLOAD_DIGEST_MISMATCH"
    } else if !pre_bound {
        "DAWN_HOTLOAD_PRE_STATE_DIGEST_MISSING"
    } else if !post_bound {
        "DAWN_HOTLOAD_POST_STATE_DIGEST_MISSING"
    } else if !input.same_run_binding {
        "DAWN_HOTLOAD_SAME_RUN_MISSING"
    } else if !input.guest_ack {
        "DAWN_HOTLOAD_GUEST_RECEIPT_MISSING"
    } else if input.host_echo_only {
        "DAWN_HOTLOAD_HOST_ECHO_ONLY"
    } else if input.screenshot_only_success {
        "DAWN_HOTLOAD_SCREENSHOT_ONLY"
    } else if input.serial_grep_success {
        "DAWN_HOTLOAD_SERIAL_GREP_ONLY"
    } else if !dawn_ok {
        "DAWN_HOTLOAD_CONSISTENCY_FAILED"
    } else if !rollback_bound {
        "DAWN_HOTLOAD_ROLLBACK_MISSING"
    } else if input.release_proof {
        "DAWN_HOTLOAD_RELEASE_PROOF_OVERCLAIM"
    } else {
        "DAWN_HOTLOAD_RECEIPT_INVALID"
    };
    HotloadApplyReceiptV1 {
        schema: DAWN_HOTLOAD_APPLY_RECEIPT_SCHEMA,
        run_id: input.run_id,
        command_id: input.command_id,
        service: input.service,
        capsule_sha256: input.capsule_sha256,
        manifest_sha256: input.manifest_sha256,
        pre_state_digest: input.pre_state_digest,
        post_state_digest: input.post_state_digest,
        guest_digest_match: input.guest_digest_match,
        same_run_binding: input.same_run_binding,
        guest_ack: input.guest_ack,
        dawn_consistency: input.dawn_consistency,
        rollback_anchor: input.rollback_anchor,
        screenshot_only_success: input.screenshot_only_success,
        serial_grep_success: input.serial_grep_success,
        host_echo_only: input.host_echo_only,
        release_proof: input.release_proof,
        acceptance_eligible: accepted,
        blocking_reason,
    }
}

pub fn dawn2_visual_receipt(input: Dawn2VisualReceiptInputV1<'_>) -> Dawn2VisualReceiptV1<'_> {
    let required_regions_present = input.central_reactor_present
        && input.proof_boundary_present
        && input.system_vitals_present
        && input.timeline_present
        && input.capability_flow_present
        && input.blocker_posture_present;
    let scene_graph_digest_bound = digest_ref_valid(input.scene_graph_digest);
    let render_graph_digest_bound = digest_ref_valid(input.render_graph_digest);
    let visual_review_loop_digest_bound = digest_ref_valid(input.visual_review_loop_digest);
    let accepted = input.required_nodes_present
        && required_regions_present
        && scene_graph_digest_bound
        && render_graph_digest_bound
        && visual_review_loop_digest_bound
        && input.same_run_binding
        && input.guest_or_live_receipt_present
        && !input.screenshot_is_proof
        && input.acceptance_eligible_claimed
        && !input.release_proof
        && input.negative_screenshot_only_rejected;
    let blocking_reason = if accepted {
        "not_applicable"
    } else if !input.required_nodes_present || !required_regions_present {
        "DAWN2_VISUAL_REQUIRED_NODE_MISSING"
    } else if !scene_graph_digest_bound {
        "DAWN2_VISUAL_SCENE_GRAPH_DIGEST_MISSING"
    } else if !render_graph_digest_bound {
        "DAWN2_VISUAL_RENDER_GRAPH_DIGEST_MISSING"
    } else if !visual_review_loop_digest_bound {
        "DAWN2_VISUAL_REVIEW_LOOP_DIGEST_MISSING"
    } else if !input.same_run_binding {
        "DAWN2_VISUAL_SAME_RUN_MISSING"
    } else if !input.guest_or_live_receipt_present {
        "DAWN2_VISUAL_GUEST_OR_LIVE_RECEIPT_MISSING"
    } else if input.screenshot_is_proof {
        "DAWN2_VISUAL_SCREENSHOT_ONLY_REJECTED"
    } else if input.release_proof {
        "DAWN2_VISUAL_RELEASE_PROOF_OVERCLAIM"
    } else if !input.negative_screenshot_only_rejected {
        "DAWN2_VISUAL_NEGATIVE_CORPUS_MISSING"
    } else {
        "DAWN2_VISUAL_RECEIPT_NOT_ACCEPTANCE_ELIGIBLE"
    };
    Dawn2VisualReceiptV1 {
        schema: DAWN2_VISUAL_RECEIPT_SCHEMA,
        visual_model: DAWN2_VISUAL_MODEL,
        scene_graph_digest: input.scene_graph_digest,
        render_graph_digest: input.render_graph_digest,
        visual_review_loop_digest: input.visual_review_loop_digest,
        required_nodes_present: input.required_nodes_present,
        required_regions_present,
        scene_graph_digest_bound,
        render_graph_digest_bound,
        visual_review_loop_digest_bound,
        same_run_binding: input.same_run_binding,
        guest_or_live_receipt_present: input.guest_or_live_receipt_present,
        screenshot_is_proof: false,
        acceptance_eligible: accepted,
        release_proof: false,
        negative_screenshot_only_rejected: input.negative_screenshot_only_rejected,
        blocking_reason,
    }
}

fn digest_ref_valid(value: &str) -> bool {
    let digest = value.strip_prefix("sha256:").unwrap_or(value);
    digest.len() == 64 && digest.bytes().all(|byte| byte.is_ascii_hexdigit())
}

pub trait DawnStateProvider {
    fn current_receipts(&self) -> DawnReceiptSetV1<'_>;

    fn dawn_state(&self, width_px: u16, height_px: u16) -> DawnZeroStateV1 {
        dawn_zero_state_from_receipts(width_px, height_px, &self.current_receipts())
    }
}

pub struct StaticDawnStateProvider<'a> {
    pub receipts: &'a [DawnReceiptV1],
}

impl DawnStateProvider for StaticDawnStateProvider<'_> {
    fn current_receipts(&self) -> DawnReceiptSetV1<'_> {
        DawnReceiptSetV1 {
            receipts: self.receipts,
        }
    }
}

pub fn dawn_zero_displayos_surface_state(width_px: u16, height_px: u16) -> DawnZeroStateV1 {
    let title_visible = width_px >= ((DAWN_ZERO_TITLE.len() as u16) * 8 + 40) && height_px >= 16;
    let observed_text_visible =
        width_px >= ((DAWN_ZERO_OBSERVED.len() as u16) * 8 + 40) && height_px >= 112;
    let steps = [
        sealed_step("Exokernel awake", "kernel-boot-phase-receipt"),
        sealed_step("Memory sealed", "resource-map-receipt"),
        sealed_step("Capability root", "capability-root-receipt"),
        sealed_step("KLOG3 sealed", "klog3-frontier-receipt"),
        armed_step("RemoteOps online", "remoteops-observation-receipt"),
        sealed_step("Display surface", "display-surface-receipt"),
        armed_step("Resident awake", "resident-memory-restore-receipt"),
        waiting_step("Codex link waiting", "codex-link-handshake-receipt"),
        armed_step("Rollback ready", "rollback-anchor-receipt"),
    ];
    DawnZeroStateV1 {
        surface: DawnSurfaceStateV1 {
            contract: DAWN_ZERO_CONTRACT,
            width_px,
            height_px,
            title: DAWN_ZERO_TITLE,
            observed_text: DAWN_ZERO_OBSERVED,
            title_visible,
            observed_text_visible,
            screenshot_is_proof: false,
        },
        steps,
        dawn_complete: false,
    }
}

pub fn dawn_zero_state_from_receipts(
    width_px: u16,
    height_px: u16,
    receipts: &DawnReceiptSetV1<'_>,
) -> DawnZeroStateV1 {
    let mut state = dawn_zero_displayos_surface_state(width_px, height_px);
    for step in &mut state.steps {
        if let Some(receipt) = receipts
            .receipts
            .iter()
            .find(|receipt| receipt.receipt_name == step.binding.receipt_name)
        {
            if receipt.invalid {
                step.status = DawnStepStatus::Invalid;
                step.binding.source_state = receipt.source_state;
                step.binding.source_digest_bound = receipt.source_digest_bound;
                step.binding.same_run_bound = receipt.same_run_bound;
                step.binding.screenshot_only = receipt.screenshot_only;
                step.binding.acceptance_eligible = false;
            } else if receipt.source_digest_bound
                && receipt.same_run_bound
                && !receipt.screenshot_only
                && receipt.acceptance_eligible
            {
                step.status = DawnStepStatus::Accepted;
                step.binding.source_state = receipt.source_state;
                step.binding.source_digest_bound = receipt.source_digest_bound;
                step.binding.same_run_bound = receipt.same_run_bound;
                step.binding.screenshot_only = receipt.screenshot_only;
                step.binding.acceptance_eligible = receipt.acceptance_eligible;
            }
        }
    }
    state.dawn_complete = state
        .steps
        .iter()
        .all(|step| step.status == DawnStepStatus::Accepted);
    state
}

pub fn dawn_zero_state_valid(state: &DawnZeroStateV1) -> bool {
    state.surface.contract == DAWN_ZERO_CONTRACT
        && state.surface.title == DAWN_ZERO_TITLE
        && state.surface.observed_text == DAWN_ZERO_OBSERVED
        && state.surface.title_visible
        && state.surface.observed_text_visible
        && !state.surface.screenshot_is_proof
        && state.steps.iter().all(step_binding_valid)
        && (!state.dawn_complete
            || state.steps.iter().all(|step| {
                step.status == DawnStepStatus::Accepted && step.binding.acceptance_eligible
            }))
}

pub fn dawn_hotload_consistency_receipt(
    input: DawnHotloadConsistencyInputV1<'_>,
) -> DawnHotloadConsistencyReceiptV1 {
    let service_ok = input.service == "displayos";
    let dawn_state_valid = dawn_zero_state_valid(input.dawn_state);
    let accepted = service_ok
        && input.capsule_digest_bound
        && input.manifest_digest_bound
        && input.guest_apply_receipt
        && input.same_run_bound
        && !input.screenshot_only
        && !input.serial_grep_only
        && input.visual_receipt_consistent
        && input.rollback_or_restore_anchor
        && dawn_state_valid;
    let blocking_reason = if accepted {
        "not_applicable"
    } else if !service_ok {
        "DAWN_HOTLOAD_SERVICE_MISMATCH"
    } else if !input.guest_apply_receipt {
        "DAWN_HOTLOAD_GUEST_RECEIPT_MISSING"
    } else if !input.capsule_digest_bound || !input.manifest_digest_bound {
        "DAWN_HOTLOAD_DIGEST_MISSING"
    } else if !input.same_run_bound {
        "DAWN_HOTLOAD_SAME_RUN_MISSING"
    } else if input.screenshot_only {
        "DAWN_HOTLOAD_SCREENSHOT_ONLY"
    } else if input.serial_grep_only {
        "DAWN_HOTLOAD_SERIAL_GREP_ONLY"
    } else if !input.visual_receipt_consistent {
        "DAWN_HOTLOAD_VISUAL_RECEIPT_MISMATCH"
    } else if !input.rollback_or_restore_anchor {
        "DAWN_HOTLOAD_ROLLBACK_MISSING"
    } else {
        "DAWN_HOTLOAD_STATE_INVALID"
    };
    DawnHotloadConsistencyReceiptV1 {
        contract: DAWN_HOTLOAD_CONSISTENCY_CONTRACT,
        service: "displayos",
        capsule_digest_bound: input.capsule_digest_bound,
        manifest_digest_bound: input.manifest_digest_bound,
        guest_apply_receipt: input.guest_apply_receipt,
        same_run_bound: input.same_run_bound,
        dawn_state_valid,
        visual_receipt_consistent: input.visual_receipt_consistent,
        screenshot_is_proof: false,
        serial_grep_is_proof: false,
        rollback_or_restore_anchor: input.rollback_or_restore_anchor,
        acceptance_eligible: accepted,
        blocking_reason,
    }
}

pub fn render_dawn_zero_surface(buf: &mut [u32], w: usize, h: usize) -> DawnZeroStateV1 {
    render_dawn_zero_surface_with_phase(buf, w, h, 0)
}

pub fn render_dawn_zero_surface_with_phase(
    buf: &mut [u32],
    w: usize,
    h: usize,
    phase: u16,
) -> DawnZeroStateV1 {
    let state = dawn_zero_displayos_surface_state(
        w.min(u16::MAX as usize) as u16,
        h.min(u16::MAX as usize) as u16,
    );
    render_state(buf, w, h, &state, phase);
    state
}

fn pending_step(label: &'static str, receipt_name: &'static str) -> DawnStepStateV1 {
    DawnStepStateV1 {
        label,
        status: DawnStepStatus::Pending,
        binding: DawnReceiptBindingV1 {
            receipt_name,
            source_state: "pending_structured_receipt",
            source_digest_bound: false,
            same_run_bound: false,
            screenshot_only: false,
            acceptance_eligible: false,
        },
    }
}

fn step_binding_valid(step: &DawnStepStateV1) -> bool {
    !step.label.is_empty()
        && !step.binding.receipt_name.is_empty()
        && !step.binding.screenshot_only
        && match step.status {
            DawnStepStatus::Accepted => {
                step.binding.source_digest_bound
                    && step.binding.same_run_bound
                    && step.binding.acceptance_eligible
                    && step.binding.source_state != "pending_structured_receipt"
            }
            DawnStepStatus::Sealed | DawnStepStatus::Armed | DawnStepStatus::Waiting => {
                step.binding.source_state != "pending_structured_receipt"
                    && step.binding.source_digest_bound
                    && !step.binding.acceptance_eligible
            }
            DawnStepStatus::Pending | DawnStepStatus::Invalid => !step.binding.acceptance_eligible,
        }
}

fn render_state(buf: &mut [u32], w: usize, h: usize, state: &DawnZeroStateV1, phase: u16) {
    if w == 0 || h == 0 {
        return;
    }
    let quality = dawn_runtime_background_quality();
    let visual_phase = if quality.animated_phase_enabled() {
        phase
    } else {
        0
    };
    let palette = dawn_palette();
    let mut surface = DawnSurface { buf, w, h };
    draw_dawn_backdrop(&mut surface, palette, quality, visual_phase);
    let diagnostic_surface = PRODUCT_SURFACE_SHOW_DIAGNOSTIC_RAILS;
    if diagnostic_surface {
        draw_full_bleed_header(&mut surface, state, palette);
    } else {
        draw_product_reactor_signature(&mut surface, palette);
    }

    let margin = if w >= 960 { 32 } else { 18 };
    let body_y = if diagnostic_surface {
        if h >= 420 { 112 } else { 66 }
    } else if h >= 420 {
        56
    } else {
        36
    };
    let timeline_h = if PRODUCT_SURFACE_SHOW_BOTTOM_DOCK {
        30
    } else {
        0
    };
    let bottom_margin = if h >= 420 { 34 } else { 22 };
    let body_h = (h as i32 - body_y - timeline_h - bottom_margin).max(72);
    let body = Rect {
        x: margin,
        y: body_y,
        w: (w as i32 - margin * 2).max(96),
        h: body_h,
    };
    let scene_mode = scene3d::selected_scene_mode();
    if body.w >= 340 && body_h >= 92 {
        if matches!(scene_mode, Scene3dMode::Cyberspace) && quality.rich_background_enabled() {
            draw_cyberspace_field(&mut surface, body, palette);
        } else {
            draw_full_bleed_reactor(&mut surface, body, state, palette, quality);
        }
    } else {
        draw_compact_cockpit(&mut surface, body, palette);
    }

    if PRODUCT_SURFACE_SHOW_BOTTOM_DOCK {
        let timeline = Rect {
            x: margin,
            y: h as i32 - timeline_h - 14,
            w: (w as i32 - margin * 2).max(96),
            h: timeline_h,
        };
        draw_timeline(&mut surface, timeline, palette);
        draw_text_clipped(
            &mut surface,
            Point {
                x: margin,
                y: timeline.y - 20,
            },
            palette.accent,
            state.surface.observed_text,
            timeline.w,
        );
    } else {
        draw_product_status_line(
            &mut surface,
            Rect {
                x: margin,
                y: h as i32 - bottom_margin + 6,
                w: (w as i32 - margin * 2).max(96),
                h: 18,
            },
            state,
            palette,
        );
    }
}

fn dawn_palette() -> DawnPalette {
    let glass = material::glass_panel();
    let holo = material::hologram_panel();
    let proof = material::proof_surface();
    let warning = material::warning_surface();
    DawnPalette {
        title: warning.highlight,
        text: glass.text,
        muted: glass.muted,
        accent: proof.border,
        cyan: holo.border,
        amber: warning.border,
    }
}

fn draw_dawn_backdrop(
    surface: &mut DawnSurface<'_>,
    palette: DawnPalette,
    quality: DawnBackgroundQualityV1,
    visual_phase: u16,
) {
    let deep = material::deep_space();
    let grid = rgb(DAWN_COLOR_TOKENS_V3.dawn_grid);
    fill_gradient(surface, deep.surface, deep.surface_alt);
    draw_grid(surface, grid);
    draw_depth_atmosphere(surface, palette, quality);
    if quality.rich_background_enabled() {
        draw_procedural_material_field(surface, palette);
        draw_vulkan_rich_backdrop(surface, palette);
        draw_vulkan_particle_constellation(surface, palette);
        draw_vulkan_post_process_volume(surface, palette);
        draw_vulkan_hdr_lighting_stack(surface, palette);
        draw_vulkan_temporal_motion_field(surface, palette, visual_phase);
        draw_vulkan_cinematic_composition_layer(surface, palette, visual_phase);
        draw_vulkan_cyberspace_depth_volume(surface, palette, visual_phase);
        draw_vulkan_spectral_aurora_field(surface, palette, visual_phase);
        draw_vulkan_holographic_plasma_field(surface, palette, visual_phase);
        draw_vulkan_perceptual_tone_map_pass(surface, palette, visual_phase);
        draw_vulkan_radiance_bloom_resolve_pass(surface, palette, visual_phase);
        draw_vulkan_atmospheric_depth_scatter_pass(surface, palette, visual_phase);
        draw_vulkan_screen_space_reflection_pass(surface, palette, visual_phase);
        draw_vulkan_ambient_occlusion_pass(surface, palette, visual_phase);
        draw_vulkan_global_illumination_pass(surface, palette, visual_phase);
        draw_vulkan_volumetric_light_transport_pass(surface, palette, visual_phase);
        draw_vulkan_foveated_clarity_resolve_pass(surface, palette, visual_phase);
        draw_vulkan_glass_chrome_resolve_pass(surface, palette, visual_phase);
    }
    draw_vulkan_visual_coherence_pass(surface, palette, quality);
}

#[inline]
fn rgb(rgb: [u8; 3]) -> u32 {
    (0xFFu32 << 24) | ((rgb[0] as u32) << 16) | ((rgb[1] as u32) << 8) | (rgb[2] as u32)
}

fn fill(buf: &mut [u32], color: u32) {
    for px in buf.iter_mut() {
        *px = color;
    }
}

fn fill_gradient(surface: &mut DawnSurface<'_>, top: [u8; 3], bottom: [u8; 3]) {
    if surface.h == 0 {
        return;
    }
    for y in 0..surface.h {
        let t = if surface.h <= 1 {
            0
        } else {
            ((y * 255) / (surface.h - 1)) as u8
        };
        let color = rgb(mix_rgb(top, bottom, t));
        let row = y * surface.w;
        for x in 0..surface.w {
            surface.buf[row + x] = color;
        }
    }
}

fn fill_rect(surface: &mut DawnSurface<'_>, r: Rect, color: u32) {
    if surface.w == 0 || surface.h == 0 || r.w <= 0 || r.h <= 0 {
        return;
    }
    let x0 = r.x.max(0) as usize;
    let y0 = r.y.max(0) as usize;
    let x1 = (r.x + r.w).min(surface.w as i32).max(0) as usize;
    let y1 = (r.y + r.h).min(surface.h as i32).max(0) as usize;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    for yy in y0..y1 {
        let row = yy * surface.w;
        for xx in x0..x1 {
            surface.buf[row + xx] = color;
        }
    }
}

fn blend_rect(surface: &mut DawnSurface<'_>, r: Rect, color: u32, alpha: u8) {
    if surface.w == 0 || surface.h == 0 || r.w <= 0 || r.h <= 0 || alpha == 0 {
        return;
    }
    let x0 = r.x.max(0) as usize;
    let y0 = r.y.max(0) as usize;
    let x1 = (r.x + r.w).min(surface.w as i32).max(0) as usize;
    let y1 = (r.y + r.h).min(surface.h as i32).max(0) as usize;
    if x1 <= x0 || y1 <= y0 {
        return;
    }
    for yy in y0..y1 {
        let row = yy * surface.w;
        for xx in x0..x1 {
            surface.buf[row + xx] = blend_pixel(surface.buf[row + xx], color, alpha);
        }
    }
}

fn blend_pixel(base: u32, over: u32, alpha: u8) -> u32 {
    let a = u32::from(alpha);
    let inv = 255 - a;
    let br = (base >> 16) & 0xff;
    let bg = (base >> 8) & 0xff;
    let bb = base & 0xff;
    let or = (over >> 16) & 0xff;
    let og = (over >> 8) & 0xff;
    let ob = over & 0xff;
    let r = (br * inv + or * a) / 255;
    let g = (bg * inv + og * a) / 255;
    let b = (bb * inv + ob * a) / 255;
    (0xff << 24) | (r << 16) | (g << 8) | b
}

fn draw_rect_outline(surface: &mut DawnSurface<'_>, r: Rect, color: u32) {
    if r.w <= 1 || r.h <= 1 {
        return;
    }
    fill_rect(
        surface,
        Rect {
            x: r.x,
            y: r.y,
            w: r.w,
            h: 1,
        },
        color,
    );
    fill_rect(
        surface,
        Rect {
            x: r.x,
            y: r.y + r.h - 1,
            w: r.w,
            h: 1,
        },
        color,
    );
    fill_rect(
        surface,
        Rect {
            x: r.x,
            y: r.y,
            w: 1,
            h: r.h,
        },
        color,
    );
    fill_rect(
        surface,
        Rect {
            x: r.x + r.w - 1,
            y: r.y,
            w: 1,
            h: r.h,
        },
        color,
    );
}

fn draw_grid(surface: &mut DawnSurface<'_>, color: u32) {
    for y in (0..surface.h).step_by(24) {
        blend_rect(
            surface,
            Rect {
                x: 0,
                y: y as i32,
                w: surface.w as i32,
                h: 1,
            },
            color,
            24,
        );
    }
    for x in (0..surface.w).step_by(64) {
        blend_rect(
            surface,
            Rect {
                x: x as i32,
                y: 0,
                w: 1,
                h: surface.h as i32,
            },
            color,
            14,
        );
    }
}

fn draw_depth_atmosphere(
    surface: &mut DawnSurface<'_>,
    palette: DawnPalette,
    quality: DawnBackgroundQualityV1,
) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }
    if !quality.rich_background_enabled() {
        let header_y = if h >= 420 { 96 } else { 70 };
        let floor_y = h - if h >= 420 { 88 } else { 58 };
        for y in [header_y, floor_y] {
            blend_rect(
                surface,
                Rect {
                    x: 32.min(w - 1),
                    y,
                    w: (w - 64).max(1),
                    h: 1,
                },
                rgb([0x0D, 0x38, 0x42]),
                58,
            );
        }
        blend_rect(
            surface,
            Rect {
                x: 0,
                y: 0,
                w,
                h: 2,
            },
            rgb(palette.accent),
            92,
        );
        blend_rect(
            surface,
            Rect {
                x: 0,
                y: h - 2,
                w,
                h: 2,
            },
            rgb([0x05, 0x18, 0x20]),
            150,
        );
        return;
    }
    let horizon = (h * 38 / 100).max(42);
    let center = Point {
        x: w / 2,
        y: horizon,
    };
    for i in 0..8 {
        let y = horizon + (h - horizon - 18).max(1) * i / 8;
        let inset = (w / 2 - 22).max(1) * i / 8;
        let color = if i % 2 == 0 {
            rgb([0x0E, 0x38, 0x46])
        } else {
            rgb([0x13, 0x2C, 0x3A])
        };
        draw_line(
            surface,
            Point { x: 20 + inset, y },
            Point {
                x: w - 20 - inset,
                y,
            },
            color,
        );
    }
    for i in 0..9 {
        let x = 28 + (w - 56).max(1) * i / 8;
        draw_line(
            surface,
            Point { x, y: h - 18 },
            center,
            rgb([0x0D, 0x3C, 0x4A]),
        );
    }
    fill_rect(
        surface,
        Rect {
            x: 0,
            y: 0,
            w,
            h: 3,
        },
        rgb(palette.accent),
    );
    fill_rect(
        surface,
        Rect {
            x: 0,
            y: h - 3,
            w,
            h: 3,
        },
        rgb([0x05, 0x18, 0x20]),
    );
}

fn draw_procedural_material_field(surface: &mut DawnSurface<'_>, palette: DawnPalette) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }

    let horizon = (h * 37 / 100).max(42);
    let cx = w / 2;
    let cy = horizon + (h - horizon) / 5;
    let y_span = (h - 1).max(1) as usize;
    for y in 0..surface.h {
        let yi = y as i32;
        let row = y * surface.w;
        let depth = ((y * 255) / y_span) as u8;
        let base = mix_rgb([0x03, 0x06, 0x0D], [0x0E, 0x24, 0x2C], depth);
        for x in 0..surface.w {
            let xi = x as i32;
            let dx = (xi - cx).abs();
            let dy = (yi - cy).abs();
            let radial = ((dx * 92 / w.max(1)) + (dy * 118 / h.max(1))).min(255);
            let glow = (196 - radial).max(0);
            let wave = (((x as u32).wrapping_mul(17)
                ^ (y as u32).wrapping_mul(29)
                ^ ((x as u32 + y as u32) >> 2))
                & 0x3F) as i32;
            let horizon_bias = if yi < horizon {
                (horizon - yi) * 24 / horizon.max(1)
            } else {
                -((yi - horizon) * 10 / (h - horizon).max(1))
            };
            let cyan = palette.cyan;
            let accent = palette.accent;
            let amber = palette.amber;
            let glow_i = glow as i32;
            let r = base[0] as i32
                + (accent[0] as i32 * glow_i / 512)
                + (amber[0] as i32 * wave / 4096)
                + horizon_bias / 3;
            let g = base[1] as i32
                + (cyan[1] as i32 * glow_i / 420)
                + (accent[1] as i32 * wave / 4096)
                + horizon_bias / 2;
            let b = base[2] as i32 + (cyan[2] as i32 * glow_i / 360) + wave + horizon_bias;
            surface.buf[row + x] = rgb([
                r.clamp(0, 255) as u8,
                g.clamp(0, 255) as u8,
                b.clamp(0, 255) as u8,
            ]);
        }
    }
}

fn draw_vulkan_rich_backdrop(surface: &mut DawnSurface<'_>, palette: DawnPalette) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }

    let horizon = (h * 38 / 100).max(42);
    for i in 0..9 {
        let y = horizon + i * (h - horizon).max(1) / 9;
        let band_w = (w * (9 - i) / 13).max(32);
        let x = (w - band_w) / 2;
        let color = if i % 3 == 0 {
            rgb([0x0A, 0x2A, 0x34])
        } else if i % 3 == 1 {
            rgb([0x0B, 0x20, 0x2C])
        } else {
            rgb([0x10, 0x32, 0x3D])
        };
        fill_rect(
            surface,
            Rect {
                x,
                y,
                w: band_w,
                h: 2,
            },
            color,
        );
    }

    for i in 0..12 {
        let x = 24 + i * (w - 48).max(1) / 11;
        let color = if i % 2 == 0 {
            rgb([0x1A, 0x69, 0x75])
        } else {
            rgb([0x63, 0x7A, 0x4E])
        };
        draw_line(
            surface,
            Point { x, y: h - 12 },
            Point {
                x: w / 2 + (i - 6) * 10,
                y: horizon - 20,
            },
            color,
        );
    }

    let mut seed = 0x4D41544Cu32 ^ ((w as u32) << 5) ^ h as u32;
    for i in 0..72 {
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let x = 18 + (seed % (w - 36).max(1) as u32) as i32;
        seed = seed.wrapping_mul(1664525).wrapping_add(1013904223);
        let y = 68 + (seed % (h - 106).max(1) as u32) as i32;
        let size = 1 + (seed % 3) as i32;
        let color = if i % 4 == 0 {
            rgb([0x34, 0xCF, 0xD8])
        } else if i % 4 == 1 {
            rgb([0xA4, 0xF4, 0xFF])
        } else if i % 4 == 2 {
            rgb(palette.accent)
        } else {
            rgb([0x36, 0x81, 0x84])
        };
        fill_rect(
            surface,
            Rect {
                x,
                y,
                w: size,
                h: size,
            },
            color,
        );
        if i % 9 == 0 {
            draw_line(
                surface,
                Point { x, y },
                Point {
                    x: (x + 18).min(w - 1),
                    y: (y + 4).min(h - 1),
                },
                rgb([0x1D, 0x5E, 0x67]),
            );
        }
    }

    for i in 0..5 {
        let inset = 40 + i * 42;
        let y = 86 + i * 23;
        let color = if i % 2 == 0 {
            rgb([0x0F, 0x50, 0x5C])
        } else {
            rgb([0x68, 0x72, 0x45])
        };
        fill_rect(
            surface,
            Rect {
                x: inset,
                y,
                w: (w - inset * 2).max(24),
                h: 1,
            },
            color,
        );
    }
}

fn draw_vulkan_particle_constellation(surface: &mut DawnSurface<'_>, palette: DawnPalette) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }
    let mut seed = 0x5655_4C4Bu32 ^ ((w as u32) << 7) ^ ((h as u32) << 1);
    for i in 0..144 {
        seed = seed.wrapping_mul(22695477).wrapping_add(1);
        let x = 14 + (seed % (w - 28).max(1) as u32) as i32;
        seed = seed.wrapping_mul(22695477).wrapping_add(1);
        let y = 58 + (seed % (h - 104).max(1) as u32) as i32;
        let size = 1 + ((seed >> 12) % 3) as i32;
        let color = if i % 5 == 0 {
            rgb([0xA4, 0xF4, 0xFF])
        } else if i % 5 == 1 {
            rgb(palette.cyan)
        } else if i % 5 == 2 {
            rgb(palette.accent)
        } else if i % 5 == 3 {
            rgb([0x4B, 0x8B, 0x89])
        } else {
            rgb(palette.amber)
        };
        fill_rect(
            surface,
            Rect {
                x,
                y,
                w: size,
                h: size,
            },
            color,
        );
        if i % 12 == 0 {
            draw_line(
                surface,
                Point { x, y },
                Point {
                    x: (x + 34).min(w - 1),
                    y: (y + 8).min(h - 1),
                },
                rgb([0x22, 0x70, 0x7A]),
            );
        }
    }
}

fn draw_vulkan_post_process_volume(surface: &mut DawnSurface<'_>, palette: DawnPalette) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }

    let horizon = (h * 36 / 100).max(44);
    for pass in 0..6 {
        let y = horizon + pass * (h - horizon).max(1) / 7;
        let stripe_h = 2 + (pass % 2);
        let color = if pass % 3 == 0 {
            rgb([0x1E, 0x7D, 0x87])
        } else if pass % 3 == 1 {
            rgb([0x75, 0x82, 0x48])
        } else {
            rgb([0x8A, 0x45, 0x66])
        };
        fill_rect(
            surface,
            Rect {
                x: 28 + pass * 19,
                y,
                w: (w - 56 - pass * 38).max(24),
                h: stripe_h,
            },
            color,
        );
    }

    for i in 0..24 {
        let x0 = 18 + i * (w - 36).max(1) / 24;
        let x1 = (x0 + w / 7 + (i % 5) * 9).min(w - 1);
        let y0 = horizon - 22 + (i % 6) * 7;
        let y1 = h - 18 - (i % 8) * 5;
        let color = if i % 4 == 0 {
            rgb(palette.cyan)
        } else if i % 4 == 1 {
            rgb([0x4B, 0xA6, 0x78])
        } else if i % 4 == 2 {
            rgb(palette.accent)
        } else {
            rgb([0xA4, 0x7B, 0x4D])
        };
        draw_line(
            surface,
            Point { x: x0, y: y0 },
            Point { x: x1, y: y1 },
            color,
        );
    }

    for band in 0..16 {
        let span = (w - 80).max(32);
        let x = 40 + ((band * 47) % span);
        let y = 54 + ((band * 31) % (h - 96).max(1));
        let bar_w = 18 + (band % 5) * 7;
        let color = if band % 2 == 0 {
            rgb([0xB0, 0xF2, 0xD0])
        } else {
            rgb([0xF0, 0xB8, 0x72])
        };
        fill_rect(
            surface,
            Rect {
                x,
                y,
                w: bar_w,
                h: 2,
            },
            color,
        );
    }
}

fn draw_vulkan_hdr_lighting_stack(surface: &mut DawnSurface<'_>, palette: DawnPalette) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }

    let horizon = (h * 34 / 100).max(42);
    let center = Point {
        x: w / 2,
        y: horizon + (h - horizon) / 4,
    };
    for probe in 0..48 {
        let angle_seed = probe * 37;
        let x = 18 + ((angle_seed * 53) % (w - 36).max(1));
        let y = 46 + ((angle_seed * 31) % (h - 92).max(1));
        let color = if probe % 6 == 0 {
            rgb([0xE8, 0xF8, 0xC8])
        } else if probe % 6 == 1 {
            rgb(palette.cyan)
        } else if probe % 6 == 2 {
            rgb([0x8A, 0xD7, 0x9A])
        } else if probe % 6 == 3 {
            rgb(palette.accent)
        } else if probe % 6 == 4 {
            rgb([0xD7, 0x94, 0x9E])
        } else {
            rgb(palette.amber)
        };
        let size = 1 + (probe % 4);
        fill_rect(
            surface,
            Rect {
                x,
                y,
                w: size,
                h: size,
            },
            color,
        );
        if probe % 4 == 0 {
            draw_line(surface, Point { x, y }, center, rgb([0x24, 0x6A, 0x6F]));
        }
    }

    for bucket in 0..64 {
        let x = bucket * w / 64;
        let height = 3 + ((bucket * 17) % 21);
        let y = (h - 42 - height).max(h / 2);
        let color = if bucket % 4 == 0 {
            rgb([0x5C, 0xF2, 0xD2])
        } else if bucket % 4 == 1 {
            rgb([0xF2, 0xC1, 0x7A])
        } else if bucket % 4 == 2 {
            rgb([0xA8, 0xE8, 0x9A])
        } else {
            rgb([0xCA, 0x86, 0xAF])
        };
        fill_rect(
            surface,
            Rect {
                x,
                y,
                w: (w / 96).max(2),
                h: height,
            },
            color,
        );
    }

    for sample in 0..12 {
        let radius = 18 + sample * 9;
        let color = if sample % 3 == 0 {
            rgb([0xB6, 0xFA, 0xE8])
        } else if sample % 3 == 1 {
            rgb([0x83, 0xD6, 0x9A])
        } else {
            rgb([0xF0, 0xB9, 0x75])
        };
        fill_rect(
            surface,
            Rect {
                x: center.x - radius,
                y: center.y - sample,
                w: radius * 2,
                h: 1,
            },
            color,
        );
        fill_rect(
            surface,
            Rect {
                x: center.x - sample,
                y: center.y - radius / 2,
                w: 1,
                h: radius,
            },
            color,
        );
    }

    for lane in 0..24 {
        let y = horizon + lane * (h - horizon - 26).max(1) / 24;
        let color = if lane % 2 == 0 {
            rgb([0x12, 0x63, 0x6E])
        } else {
            rgb([0x66, 0x53, 0x8B])
        };
        draw_line(
            surface,
            Point { x: 10, y },
            Point {
                x: w - 10,
                y: (y + lane % 7 - 3).clamp(0, h - 1),
            },
            color,
        );
    }
}

fn draw_vulkan_temporal_motion_field(
    surface: &mut DawnSurface<'_>,
    palette: DawnPalette,
    phase: u16,
) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }

    let phase = i32::from(phase & 0x03ff);
    let horizon = (h * 36 / 100).max(48);
    let field_h = (h - horizon - 42).max(32);
    let span = (w - 72).max(1);

    for pass in 0..4 {
        let y = horizon + 8 + pass * field_h / 5 + (phase % 11) - 5;
        let color = match pass {
            0 => rgb([0x0B, 0x59, 0x67]),
            1 => rgb([0x39, 0x75, 0x58]),
            2 => rgb([0x65, 0x4D, 0x78]),
            _ => rgb([0x8B, 0x63, 0x42]),
        };
        fill_rect(
            surface,
            Rect {
                x: 28,
                y,
                w: (w - 56).max(1),
                h: 1,
            },
            color,
        );
    }

    for vector in 0..32 {
        let seed = vector * 97;
        let x0 = 36 + ((seed + phase * 3) % span);
        let y0 = horizon + ((seed * 3 + phase) % field_h);
        let dx = 22 + ((vector * 13 + phase) % 74);
        let dy = ((vector % 7) - 3) * 3;
        let x1 = (x0 + dx).clamp(8, w - 9);
        let y1 = (y0 + dy).clamp(horizon, h - 22);
        let color = match vector % 5 {
            0 => rgb([0xA8, 0xFF, 0xE4]),
            1 => rgb(palette.cyan),
            2 => rgb([0xF0, 0xC5, 0x7B]),
            3 => rgb(palette.accent),
            _ => rgb([0x95, 0xDE, 0x91]),
        };
        draw_line(
            surface,
            Point { x: x0, y: y0 },
            Point { x: x1, y: y1 },
            color,
        );
        fill_rect(
            surface,
            Rect {
                x: (x1 - 2).clamp(0, w - 1),
                y: (y1 - 1).clamp(0, h - 1),
                w: 4,
                h: 2,
            },
            color,
        );
    }

    for sample in 0..16 {
        let x = 26 + sample * (w - 52).max(1) / 16;
        let pulse = 3 + ((sample * 5 + phase) % 18);
        let y = (h - 24 - pulse).max(horizon + 6);
        let color = if sample % 2 == 0 {
            rgb([0x6C, 0xF6, 0xDD])
        } else {
            rgb([0xE4, 0xB1, 0x6F])
        };
        fill_rect(
            surface,
            Rect {
                x,
                y,
                w: 3,
                h: pulse,
            },
            color,
        );
    }

    for frame in 0..6 {
        let x = (w - 126 + frame * 18).max(18);
        let y = 72 + ((phase / 3 + frame * 5) % 18);
        let color = if frame % 2 == 0 {
            rgb([0x2E, 0xB8, 0xC2])
        } else {
            rgb([0x9C, 0x75, 0xC8])
        };
        draw_line(
            surface,
            Point { x, y },
            Point {
                x: x + 12,
                y: y + 6,
            },
            color,
        );
        draw_line(
            surface,
            Point { x, y: y + 6 },
            Point { x: x + 12, y },
            color,
        );
    }

    let fallback_y = (h - 58).max(horizon + 12);
    fill_rect(
        surface,
        Rect {
            x: 30,
            y: fallback_y,
            w: 28,
            h: 3,
        },
        rgb([0xB8, 0xC8, 0xD0]),
    );
    fill_rect(
        surface,
        Rect {
            x: 64,
            y: fallback_y,
            w: 18,
            h: 3,
        },
        rgb([0x74, 0x98, 0xA6]),
    );
}

fn draw_vulkan_cinematic_composition_layer(
    surface: &mut DawnSurface<'_>,
    palette: DawnPalette,
    phase: u16,
) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }

    let phase = i32::from(phase & 0x03ff);
    let center = Point {
        x: w / 2,
        y: (h * 34 / 100).max(42),
    };
    for sample in 0..20 {
        let spread = 18 + sample * (w / 2).max(1) / 22;
        let drift = ((phase + sample * 9) % 19) - 9;
        let y = center.y + drift + (sample % 5) * 3 - 6;
        let color = match sample % 4 {
            0 => rgb([0xE8, 0xD6, 0x9A]),
            1 => rgb(palette.cyan),
            2 => rgb([0xB7, 0x8A, 0xE8]),
            _ => rgb(palette.accent),
        };
        draw_line(
            surface,
            Point {
                x: (center.x - spread).clamp(0, w - 1),
                y,
            },
            Point {
                x: (center.x - spread / 3).clamp(0, w - 1),
                y: y + (sample % 3) - 1,
            },
            color,
        );
        draw_line(
            surface,
            Point {
                x: (center.x + spread / 3).clamp(0, w - 1),
                y: y + (sample % 3) - 1,
            },
            Point {
                x: (center.x + spread).clamp(0, w - 1),
                y,
            },
            color,
        );
    }

    let focus_y = (h * 68 / 100).max(center.y + 24);
    for slice in 0..16 {
        let y = focus_y + slice * (h - focus_y - 12).max(1) / 18;
        let inset = slice * (w / 2 - 28).max(1) / 16;
        let color = if slice % 2 == 0 {
            rgb([0x08, 0x32, 0x3E])
        } else {
            rgb([0x18, 0x27, 0x46])
        };
        draw_line(
            surface,
            Point { x: 26 + inset, y },
            Point {
                x: w - 26 - inset,
                y,
            },
            color,
        );
    }

    for ray in 0..8 {
        let x = 42 + ray * (w - 84).max(1) / 8 + ((phase + ray * 5) % 7) - 3;
        let color = if ray % 2 == 0 {
            rgb([0x25, 0x65, 0x72])
        } else {
            rgb([0x4A, 0x39, 0x64])
        };
        draw_line(
            surface,
            Point { x, y: center.y },
            Point {
                x: (x + (ray - 4) * 16).clamp(0, w - 1),
                y: h - 16,
            },
            color,
        );
    }

    for particle in 0..96 {
        let seed = particle * 41 + phase;
        let x = 18 + (seed * 7 % (w - 36).max(1));
        let y = center.y + 16 + (seed * 11 % (h - center.y - 42).max(1));
        let color = match particle % 6 {
            0 => rgb([0x09, 0x19, 0x22]),
            1 => rgb([0x14, 0x45, 0x50]),
            2 => rgb([0x35, 0x62, 0x6E]),
            3 => rgb([0x56, 0x3E, 0x69]),
            4 => rgb([0x6E, 0x54, 0x37]),
            _ => rgb([0x0B, 0x2E, 0x34]),
        };
        fill_rect(
            surface,
            Rect {
                x: x.clamp(0, w - 1),
                y: y.clamp(0, h - 1),
                w: 2,
                h: 2,
            },
            color,
        );
    }
}

fn draw_vulkan_cyberspace_depth_volume(
    surface: &mut DawnSurface<'_>,
    palette: DawnPalette,
    phase: u16,
) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }

    let phase = i32::from(phase & 0x03ff);
    let center = Point {
        x: w / 2,
        y: (h * 44 / 100).max(64),
    };
    let floor_y = (h - 48).max(center.y + 40);

    for layer in 0..7 {
        let y = center.y + layer * (floor_y - center.y).max(1) / 7;
        let inset = layer * (w / 2 - 36).max(1) / 8;
        let drift = ((phase + layer * 11) % 9) - 4;
        let color = match layer % 3 {
            0 => rgb([0x08, 0x38, 0x47]),
            1 => rgb([0x18, 0x2A, 0x58]),
            _ => rgb([0x31, 0x23, 0x50]),
        };
        draw_line(
            surface,
            Point {
                x: 32 + inset,
                y: y + drift,
            },
            Point {
                x: w - 32 - inset,
                y: y - drift,
            },
            color,
        );
    }

    for line in 0..84 {
        let band = line % 12;
        let side = line / 12;
        let x = 28 + band * (w - 56).max(1) / 11;
        let y = floor_y - side * (floor_y - center.y).max(1) / 7;
        let color = if line % 2 == 0 {
            rgb([0x0E, 0x5C, 0x68])
        } else {
            rgb([0x32, 0x37, 0x72])
        };
        draw_line(
            surface,
            Point {
                x: x.clamp(0, w - 1),
                y: floor_y,
            },
            Point {
                x: (center.x + (x - center.x) / 5).clamp(0, w - 1),
                y: y.clamp(0, h - 1),
            },
            color,
        );
    }

    let mut node_points = [Point { x: 0, y: 0 }; 72];
    for node in 0..72 {
        let seed = node as i32 * 53 + phase * 2;
        let depth = node as i32 % 9;
        let spread = (w / 2 - 46).max(1) - depth * (w / 32).max(1);
        let x = center.x + ((seed * 17 % (spread * 2).max(1)) - spread);
        let y =
            center.y + 20 + ((seed * 19 % (floor_y - center.y - 30).max(1)) / (depth + 1).max(1));
        let point = Point {
            x: x.clamp(12, w - 13),
            y: y.clamp(center.y, h - 18),
        };
        node_points[node] = point;
        let color = match node % 5 {
            0 => rgb(palette.cyan),
            1 => rgb(palette.accent),
            2 => rgb([0xE4, 0xBC, 0x79]),
            3 => rgb([0x88, 0xA6, 0xFF]),
            _ => rgb([0x5A, 0xC8, 0xA8]),
        };
        fill_rect(
            surface,
            Rect {
                x: point.x - 1,
                y: point.y - 1,
                w: 3,
                h: 3,
            },
            color,
        );
    }

    for beam in 0..56 {
        let a = (beam * 5) % node_points.len();
        let b = (beam * 13 + 7) % node_points.len();
        let color = if beam % 3 == 0 {
            rgb([0x29, 0x9A, 0x9C])
        } else if beam % 3 == 1 {
            rgb([0x56, 0x62, 0xB8])
        } else {
            rgb([0x72, 0x4F, 0x84])
        };
        draw_line(surface, node_points[a], node_points[b], color);
    }

    let portal_w = (w / 5).clamp(92, 220);
    let portal_h = (h / 4).clamp(64, 140);
    let portal = Rect {
        x: center.x - portal_w / 2,
        y: center.y - portal_h / 2,
        w: portal_w,
        h: portal_h,
    };
    draw_rect_outline(surface, portal, rgb([0x7C, 0xE8, 0xE1]));
    draw_rect_outline(
        surface,
        Rect {
            x: portal.x + 8,
            y: portal.y + 8,
            w: portal.w - 16,
            h: portal.h - 16,
        },
        rgb([0xE0, 0xBA, 0x7A]),
    );
}

fn draw_vulkan_spectral_aurora_field(
    surface: &mut DawnSurface<'_>,
    palette: DawnPalette,
    phase: u16,
) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }

    let phase = i32::from(phase & 0x03ff);
    let center = Point {
        x: w / 2,
        y: (h * 43 / 100).max(58),
    };
    let horizon_y = (h * 72 / 100).max(center.y + 42);

    for band in 0..12 {
        let y = center.y - 54 + band * (h / 7).max(12) / 3 + ((phase + band * 7) % 11) - 5;
        let inset = band * (w / 2 - 38).max(1) / 15;
        let color = match band % 6 {
            0 => rgb([0x16, 0x74, 0x7C]),
            1 => rgb([0x5A, 0x54, 0xB8]),
            2 => rgb([0xA3, 0x5A, 0xC8]),
            3 => rgb([0xD8, 0xA4, 0x62]),
            4 => rgb([0xC8, 0x5F, 0x84]),
            _ => rgb(palette.cyan),
        };
        draw_line(
            surface,
            Point {
                x: (28 + inset).clamp(0, w - 1),
                y: y.clamp(0, h - 1),
            },
            Point {
                x: center.x,
                y: (y + 12 + band % 5).clamp(0, h - 1),
            },
            color,
        );
        draw_line(
            surface,
            Point {
                x: center.x,
                y: (y + 12 + band % 5).clamp(0, h - 1),
            },
            Point {
                x: (w - 28 - inset).clamp(0, w - 1),
                y: (y - band % 7).clamp(0, h - 1),
            },
            color,
        );
    }

    for ribbon in 0..18 {
        let seed = phase + ribbon * 29;
        let x0 = 24 + (ribbon * 37 % (w - 48).max(1));
        let y0 = center.y - 34 + ((seed * 5) % (h / 4).max(1));
        let x1 = center.x + ((seed * 13 % (w / 2).max(1)) - w / 4);
        let y1 = horizon_y - ((ribbon * 11 + phase) % (h / 5).max(1));
        let x2 = w - 24 - (ribbon * 43 % (w - 48).max(1));
        let y2 = center.y - 28 + ((seed * 7) % (h / 3).max(1));
        let color = match ribbon % 5 {
            0 => rgb([0x1D, 0xD0, 0xC2]),
            1 => rgb([0x83, 0x7D, 0xFF]),
            2 => rgb([0xE2, 0xB2, 0x64]),
            3 => rgb([0xD0, 0x62, 0xA6]),
            _ => rgb([0x6E, 0xE0, 0xA8]),
        };
        draw_line(
            surface,
            Point {
                x: x0.clamp(0, w - 1),
                y: y0.clamp(0, h - 1),
            },
            Point {
                x: x1.clamp(0, w - 1),
                y: y1.clamp(0, h - 1),
            },
            color,
        );
        draw_line(
            surface,
            Point {
                x: x1.clamp(0, w - 1),
                y: y1.clamp(0, h - 1),
            },
            Point {
                x: x2.clamp(0, w - 1),
                y: y2.clamp(0, h - 1),
            },
            color,
        );
    }

    for arc in 0..32 {
        let radius = 42 + arc * (w.min(h) / 3).max(1) / 34;
        let skew = ((phase + arc * 3) % 17) - 8;
        let color = if arc % 4 == 0 {
            rgb([0xE8, 0xC8, 0x79])
        } else if arc % 4 == 1 {
            rgb([0x35, 0xB8, 0xB0])
        } else if arc % 4 == 2 {
            rgb([0x79, 0x65, 0xCC])
        } else {
            rgb([0xB8, 0x52, 0x8E])
        };
        draw_line(
            surface,
            Point {
                x: (center.x - radius).clamp(0, w - 1),
                y: (horizon_y - radius / 4 + skew).clamp(0, h - 1),
            },
            Point {
                x: (center.x - radius / 2).clamp(0, w - 1),
                y: (horizon_y - radius / 2).clamp(0, h - 1),
            },
            color,
        );
        draw_line(
            surface,
            Point {
                x: (center.x + radius / 2).clamp(0, w - 1),
                y: (horizon_y - radius / 2).clamp(0, h - 1),
            },
            Point {
                x: (center.x + radius).clamp(0, w - 1),
                y: (horizon_y - radius / 4 - skew).clamp(0, h - 1),
            },
            color,
        );
    }

    for wisp in 0..96 {
        let seed = phase * 3 + wisp * 47;
        let x = 16 + (seed * 5 % (w - 32).max(1));
        let y = 42 + (seed * 11 % (h - 84).max(1));
        let color = match wisp % 6 {
            0 => rgb([0x2A, 0xA4, 0x9F]),
            1 => rgb([0x76, 0x72, 0xD8]),
            2 => rgb([0xC2, 0x8F, 0x56]),
            3 => rgb([0xA8, 0x4C, 0x82]),
            4 => rgb([0x4C, 0xC8, 0x84]),
            _ => rgb([0x2E, 0x58, 0x72]),
        };
        fill_rect(
            surface,
            Rect {
                x: x.clamp(0, w - 1),
                y: y.clamp(0, h - 1),
                w: 2 + (wisp % 3),
                h: 1 + (wisp % 2),
            },
            color,
        );
    }

    for particle in 0..180 {
        let seed = particle * 61 + phase;
        let x = 12 + (seed * 3 % (w - 24).max(1));
        let y = center.y + (seed * 7 % (h - center.y - 20).max(1));
        let color = if particle % 4 == 0 {
            rgb([0xF0, 0xD8, 0x90])
        } else if particle % 4 == 1 {
            rgb([0x8A, 0xE8, 0xDA])
        } else if particle % 4 == 2 {
            rgb([0x98, 0x8C, 0xE8])
        } else {
            rgb([0xE0, 0x7E, 0xAA])
        };
        fill_rect(
            surface,
            Rect {
                x: x.clamp(0, w - 1),
                y: y.clamp(0, h - 1),
                w: 1,
                h: 1,
            },
            color,
        );
    }
}

fn draw_vulkan_holographic_plasma_field(
    surface: &mut DawnSurface<'_>,
    palette: DawnPalette,
    phase: u16,
) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }

    let phase = i32::from(phase & 0x03ff);
    let center = Point {
        x: w / 2,
        y: (h * 44 / 100).max(60),
    };
    let max_r = (w.min(h) / 3).max(64);

    for ring in 0..14 {
        let r = 28 + ring * max_r / 18;
        let pulse = ((phase + ring * 9) % 13) - 6;
        let x0 = (center.x - r).clamp(0, w - 1);
        let x1 = (center.x + r).clamp(0, w - 1);
        let y0 = (center.y - r / 2 + pulse).clamp(0, h - 1);
        let y1 = (center.y + r / 2 - pulse).clamp(0, h - 1);
        let color = match ring % 5 {
            0 => rgb([0x8A, 0xEA, 0xDA]),
            1 => rgb([0xB7, 0x8A, 0xFF]),
            2 => rgb([0xF0, 0xC8, 0x74]),
            3 => rgb([0xE4, 0x74, 0xB0]),
            _ => rgb(palette.cyan),
        };
        draw_line(
            surface,
            Point { x: center.x, y: y0 },
            Point { x: x1, y: center.y },
            color,
        );
        draw_line(
            surface,
            Point { x: x1, y: center.y },
            Point { x: center.x, y: y1 },
            color,
        );
        draw_line(
            surface,
            Point { x: center.x, y: y1 },
            Point { x: x0, y: center.y },
            color,
        );
        draw_line(
            surface,
            Point { x: x0, y: center.y },
            Point { x: center.x, y: y0 },
            color,
        );
    }

    for sheet in 0..9 {
        let depth = 18 + sheet * 13;
        let y = center.y - max_r / 2 + sheet * max_r / 9 + ((phase + sheet * 5) % 9) - 4;
        let max_width = (w - 36).max(96);
        let width = (w * (42 + sheet * 3) / 100).clamp(96, max_width);
        let x = center.x - width / 2 + ((sheet % 3) - 1) * depth / 3;
        let color = if sheet % 3 == 0 {
            rgb([0x1F, 0xA8, 0xB0])
        } else if sheet % 3 == 1 {
            rgb([0x70, 0x60, 0xCC])
        } else {
            rgb([0xC8, 0x85, 0x50])
        };
        let sheet_y_min = 42.min((h - 1).max(0));
        let sheet_y_max = (h - 42).max(sheet_y_min);
        let rect = Rect {
            x: x.clamp(8, (w - 24).max(8)),
            y: y.clamp(sheet_y_min, sheet_y_max),
            w: width.max(1),
            h: 8 + sheet % 4,
        };
        draw_rect_outline(surface, rect, color);
        draw_line(
            surface,
            Point {
                x: rect.x,
                y: rect.y + rect.h / 2,
            },
            Point {
                x: (rect.x + rect.w).clamp(0, w - 1),
                y: (rect.y + rect.h / 2 + depth / 9).clamp(0, h - 1),
            },
            rgb([0x38, 0x74, 0x88]),
        );
    }

    for filament in 0..64 {
        let seed = phase * 7 + filament * 31;
        let x0 = 12 + (seed * 11 % (w - 24).max(1));
        let y0 = 54 + (seed * 17 % (h - 108).max(1));
        let x1 = center.x + ((seed * 5 % max_r.max(1)) - max_r / 2);
        let y1 = center.y + ((seed * 13 % max_r.max(1)) - max_r / 2);
        let color = match filament % 4 {
            0 => rgb([0x5B, 0xF0, 0xC8]),
            1 => rgb([0xB0, 0x85, 0xFF]),
            2 => rgb([0xF0, 0xA0, 0x68]),
            _ => rgb([0x7A, 0xB8, 0xE8]),
        };
        draw_line(
            surface,
            Point {
                x: x0.clamp(0, w - 1),
                y: y0.clamp(0, h - 1),
            },
            Point {
                x: x1.clamp(0, w - 1),
                y: y1.clamp(0, h - 1),
            },
            color,
        );
    }

    for node in 0..48 {
        let seed = phase + node * 23;
        let orbit = 42 + (node % 12) * max_r / 20;
        let side = if node % 2 == 0 { -1 } else { 1 };
        let x = center.x + side * (orbit + (seed % 19) - 9);
        let y = center.y + ((node * 17 + phase) % max_r.max(1)) - max_r / 2;
        let color = if node % 3 == 0 {
            rgb([0xE8, 0xD0, 0x88])
        } else if node % 3 == 1 {
            rgb([0x72, 0xEA, 0xD8])
        } else {
            rgb([0xB8, 0x8C, 0xF8])
        };
        fill_rect(
            surface,
            Rect {
                x: x.clamp(0, w - 2),
                y: y.clamp(0, h - 2),
                w: 2,
                h: 2,
            },
            color,
        );
    }

    for ray in 0..28 {
        let seed = phase + ray * 41;
        let from_left = ray % 2 == 0;
        let x0 = if from_left { 0 } else { w - 1 };
        let y0 = 48 + (seed * 7 % (h - 96).max(1));
        let x1 = center.x + ((ray % 7) - 3) * 18;
        let y1 = center.y + ((seed * 3 % (max_r / 2).max(1)) - max_r / 4);
        let color = match ray % 4 {
            0 => rgb([0xFF, 0xDC, 0x8A]),
            1 => rgb([0x82, 0xFF, 0xE4]),
            2 => rgb([0xD4, 0x9A, 0xFF]),
            _ => rgb([0xFF, 0x8C, 0xBA]),
        };
        draw_line(
            surface,
            Point { x: x0, y: y0 },
            Point {
                x: x1.clamp(0, w - 1),
                y: y1.clamp(0, h - 1),
            },
            color,
        );
    }

    for particle in 0..220 {
        let seed = phase * 5 + particle * 67;
        let x = center.x - max_r + (seed * 3 % (max_r * 2).max(1));
        let y = center.y - max_r / 2 + (seed * 11 % max_r.max(1));
        let color = match particle % 5 {
            0 => rgb([0xF4, 0xD8, 0x8E]),
            1 => rgb([0x86, 0xF4, 0xE4]),
            2 => rgb([0xBC, 0x90, 0xF8]),
            3 => rgb([0xF0, 0x7C, 0xB0]),
            _ => rgb([0x5A, 0xB8, 0xA8]),
        };
        fill_rect(
            surface,
            Rect {
                x: x.clamp(0, w - 1),
                y: y.clamp(0, h - 1),
                w: 1,
                h: 1,
            },
            color,
        );
    }
}

fn draw_vulkan_global_illumination_pass(
    surface: &mut DawnSurface<'_>,
    palette: DawnPalette,
    phase: u16,
) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }

    let margin = if w >= 960 { 32 } else { 18 };
    let body_y = if h >= 420 { 112 } else { 66 };
    let timeline_h = 30;
    let bottom_margin = if h >= 420 { 34 } else { 22 };
    let body_h = (h - body_y - timeline_h - bottom_margin).max(72);
    let center_x = w / 2;
    let probe_zone_y = body_y + body_h / 4;
    let bounce_floor_y = (body_y + body_h * 73 / 100).min(h - 38);

    for probe in 0..48 {
        let lane = probe % 12;
        let row = probe / 12;
        let x = margin + (lane + 1) * (w - margin * 2).max(1) / 13;
        let y = probe_zone_y + row * body_h / 9 + ((phase as i32 / 12 + probe * 7) & 9) - 4;
        let color = match probe % 4 {
            0 => rgb([0x64, 0xF2, 0xD8]),
            1 => rgb([0xFF, 0xC8, 0x74]),
            2 => rgb([0xB6, 0x8C, 0xFF]),
            _ => rgb([0x7C, 0xD6, 0xFF]),
        };
        blend_disc(surface, x, y, 14 + probe % 3 * 4, color, 20);
        blend_disc(surface, x, y, 3, rgb(palette.cyan), 32);
    }

    for bounce in 0..32 {
        let spread = 48 + bounce * 9;
        let y = bounce_floor_y + (bounce % 4) * 5;
        let color = if bounce % 2 == 0 {
            rgb([0xF6, 0xB6, 0x64])
        } else {
            rgb([0x5C, 0xE8, 0xD8])
        };
        blend_rect(
            surface,
            Rect {
                x: center_x - spread,
                y,
                w: spread * 2,
                h: 2,
            },
            color,
            18,
        );
    }

    for cell in 0..64 {
        let x = margin + ((cell * 37 + phase as i32 / 7) % (w - margin * 2).max(1));
        let y = body_y + ((cell * 19 + phase as i32 / 11) % body_h);
        let radius = 5 + cell % 4;
        let color = match cell % 3 {
            0 => rgb([0x28, 0x9C, 0x88]),
            1 => rgb([0x7C, 0x68, 0xD8]),
            _ => rgb([0xB8, 0x78, 0x48]),
        };
        blend_disc(surface, x, y, radius, color, 12);
    }

    for ray in 0..16 {
        let x0 = margin + ray * (w - margin * 2).max(1) / 15;
        let y0 = body_y + 24 + ray % 5 * 22;
        let x1 = center_x + (((phase as i32 / 9 + ray * 23) & 63) - 31);
        let y1 = bounce_floor_y - ray % 4 * 8;
        draw_line(
            surface,
            Point { x: x0, y: y0 },
            Point { x: x1, y: y1 },
            rgb([0x44, 0xC8, 0xBC]),
        );
        blend_disc(surface, x1, y1, 7 + ray % 3, rgb([0xFF, 0xC8, 0x7A]), 18);
    }

    for clamp in 0..4 {
        let y = if clamp < 2 {
            body_y + clamp * 44
        } else {
            h - 114 + (clamp - 2) * 26
        };
        blend_rect(
            surface,
            Rect {
                x: margin,
                y,
                w: (w - margin * 2).max(1),
                h: 18,
            },
            rgb([0x02, 0x08, 0x10]),
            44,
        );
    }
}

fn draw_vulkan_volumetric_light_transport_pass(
    surface: &mut DawnSurface<'_>,
    palette: DawnPalette,
    phase: u16,
) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }

    let margin = if w >= 960 { 32 } else { 18 };
    let body_y = if h >= 420 { 112 } else { 66 };
    let timeline_h = 30;
    let bottom_margin = if h >= 420 { 34 } else { 22 };
    let body_h = (h - body_y - timeline_h - bottom_margin).max(72);
    let body_w = (w - margin * 2).max(1);
    let center = Point {
        x: w / 2,
        y: body_y + body_h * 48 / 100,
    };

    for cell in 0..96 {
        let col = cell % 16;
        let row = cell / 16;
        let jitter_x = ((phase as i32 / 9 + cell * 5) & 7) - 3;
        let jitter_y = ((phase as i32 / 13 + cell * 3) & 7) - 3;
        let x = margin + (col + 1) * body_w / 17 + jitter_x;
        let y = body_y + (row + 1) * body_h / 8 + jitter_y;
        let color = match cell % 4 {
            0 => rgb([0x16, 0xB8, 0xA6]),
            1 => rgb([0x5E, 0x78, 0xD8]),
            2 => rgb([0xD8, 0x9A, 0x58]),
            _ => rgb([0x34, 0x98, 0xC8]),
        };
        blend_disc(surface, x, y, 5 + cell % 3, color, 12);
    }

    for ray in 0..32 {
        let x0 = margin + ray * body_w / 31;
        let y0 = body_y + 20 + ((phase as i32 / 7 + ray * 11) % body_h);
        let x1 = center.x + (((phase as i32 / 5 + ray * 29) & 95) - 47);
        let y1 = center.y + (((phase as i32 / 11 + ray * 17) & 63) - 31);
        let color = if ray % 2 == 0 {
            rgb([0x76, 0xF4, 0xD8])
        } else {
            rgb([0xF4, 0xB8, 0x68])
        };
        draw_line(
            surface,
            Point { x: x0, y: y0 },
            Point {
                x: x1.clamp(margin, w - margin),
                y: y1.clamp(body_y, body_y + body_h),
            },
            color,
        );
    }

    for ribbon in 0..18 {
        let y = body_y + 18 + ribbon * body_h / 20;
        let x = margin + ((phase as i32 / 4 + ribbon * 41) % body_w);
        let ribbon_w = (body_w / 4 + ribbon * 7).min(body_w);
        blend_rect(
            surface,
            Rect {
                x: (x - ribbon_w / 2).clamp(margin, w - margin),
                y,
                w: ribbon_w,
                h: 3,
            },
            rgb([0xF8, 0xC8, 0x78]),
            26,
        );
        blend_disc(surface, x, y, 6 + ribbon % 4, rgb(palette.amber), 20);
    }

    for reservoir in 0..24 {
        let angle_lane = reservoir % 8;
        let radius = 34 + (reservoir / 8) * 28;
        let dx = (angle_lane - 4) * radius / 4;
        let dy = ((phase as i32 / 10 + reservoir * 9) & 31) - 15;
        let color = match reservoir % 3 {
            0 => rgb([0x70, 0xD8, 0xF8]),
            1 => rgb([0xC8, 0x88, 0xFF]),
            _ => rgb([0xF8, 0xB8, 0x70]),
        };
        blend_disc(surface, center.x + dx, center.y + dy, 8, color, 18);
    }

    for clamp in 0..4 {
        let y = if clamp < 2 {
            body_y + clamp * 38
        } else {
            h - 112 + (clamp - 2) * 24
        };
        blend_rect(
            surface,
            Rect {
                x: margin,
                y,
                w: body_w,
                h: 14,
            },
            rgb([0x01, 0x07, 0x0D]),
            38,
        );
    }
}

fn draw_vulkan_foveated_clarity_resolve_pass(
    surface: &mut DawnSurface<'_>,
    palette: DawnPalette,
    phase: u16,
) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }

    let margin = if w >= 960 { 32 } else { 18 };
    let body_y = if h >= 420 { 112 } else { 66 };
    let timeline_h = 30;
    let bottom_margin = if h >= 420 { 34 } else { 22 };
    let body_h = (h - body_y - timeline_h - bottom_margin).max(72);
    let body_w = (w - margin * 2).max(1);
    let center = Point {
        x: w / 2,
        y: body_y + body_h * 46 / 100,
    };

    blend_rect(
        surface,
        Rect {
            x: margin,
            y: body_y,
            w: body_w,
            h: body_h,
        },
        rgb([0x02, 0x08, 0x10]),
        42,
    );

    for bin in 0..64 {
        let col = bin % 16;
        let row = bin / 16;
        let x = margin + col * body_w / 16;
        let y = body_y + 10 + row * 8;
        let height = 4 + ((phase as i32 / 12 + bin * 3) & 15);
        let color = if bin % 2 == 0 {
            rgb([0x48, 0xD8, 0xC8])
        } else {
            rgb([0xE0, 0xB0, 0x70])
        };
        blend_rect(
            surface,
            Rect {
                x,
                y: y + 18 - height,
                w: (body_w / 28).max(2),
                h: height,
            },
            color,
            34,
        );
    }

    for sample in 0..24 {
        let dx = ((sample % 8) - 3) * body_w / 34;
        let dy = ((sample / 8) - 1) * body_h / 10;
        blend_disc(
            surface,
            center.x + dx,
            center.y + dy,
            20 - (sample % 3) * 3,
            rgb([0x05, 0x18, 0x22]),
            58,
        );
        blend_disc(
            surface,
            center.x + dx,
            center.y + dy,
            8,
            rgb(palette.cyan),
            16,
        );
    }

    for edge in 0..40 {
        let y = body_y + 30 + edge * body_h / 43;
        let wave = ((phase as i32 / 7 + edge * 13) & 31) - 15;
        let left = Point {
            x: margin + 18 + wave,
            y,
        };
        let right = Point {
            x: w - margin - 18 - wave,
            y: y + ((edge & 3) - 1),
        };
        let color = if edge % 5 == 0 {
            rgb([0xF0, 0xB8, 0x68])
        } else {
            rgb([0x38, 0xC8, 0xBC])
        };
        draw_line(surface, left, right, color);
    }

    for tile in 0..72 {
        let col = tile % 12;
        let row = tile / 12;
        let x = margin + (col + 1) * body_w / 13;
        let y = body_y + 42 + row * body_h / 8;
        blend_rect(
            surface,
            Rect {
                x: x - 12,
                y: y - 6,
                w: 24,
                h: 12,
            },
            rgb([0x09, 0x24, 0x2C]),
            38,
        );
    }

    for band in 0..4 {
        let y = if band < 2 {
            body_y + 4 + band * 38
        } else {
            h - 116 + (band - 2) * 28
        };
        blend_rect(
            surface,
            Rect {
                x: margin,
                y,
                w: body_w,
                h: 16,
            },
            rgb([0x01, 0x06, 0x0C]),
            112,
        );
        draw_line(
            surface,
            Point { x: margin, y },
            Point { x: w - margin, y },
            rgb(palette.amber),
        );
    }

    blend_disc(
        surface,
        center.x,
        center.y,
        body_h / 5,
        rgb([0x16, 0x48, 0x54]),
        28,
    );
    blend_disc(
        surface,
        center.x,
        center.y,
        body_h / 9,
        rgb([0x78, 0xF0, 0xE0]),
        24,
    );
}

fn draw_vulkan_glass_chrome_resolve_pass(
    surface: &mut DawnSurface<'_>,
    palette: DawnPalette,
    phase: u16,
) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }

    let margin = if w >= 960 { 32 } else { 18 };
    let body_y = if h >= 420 { 112 } else { 66 };
    let timeline_h = 30;
    let bottom_margin = if h >= 420 { 34 } else { 22 };
    let body_h = (h - body_y - timeline_h - bottom_margin).max(72);
    let body_w = (w - margin * 2).max(1);
    let panel_h = (body_h / 4).max(34);
    let side_w = (body_w / 5).max(54);
    let center_w = (body_w - side_w * 2 - 24).max(96);
    let glass_panels = [
        Rect {
            x: margin + 8,
            y: body_y + 12,
            w: side_w,
            h: panel_h,
        },
        Rect {
            x: w - margin - side_w - 8,
            y: body_y + 16,
            w: side_w,
            h: panel_h,
        },
        Rect {
            x: margin + side_w + 18,
            y: body_y + 18,
            w: center_w,
            h: panel_h + 10,
        },
        Rect {
            x: margin + 12,
            y: body_y + body_h / 2 - panel_h / 2,
            w: side_w + 12,
            h: panel_h + 8,
        },
        Rect {
            x: w - margin - side_w - 24,
            y: body_y + body_h / 2 - panel_h / 2 + 6,
            w: side_w + 12,
            h: panel_h + 8,
        },
        Rect {
            x: margin + side_w + 28,
            y: body_y + body_h - panel_h - 18,
            w: center_w - 16,
            h: panel_h,
        },
        Rect {
            x: margin + body_w / 2 - center_w / 4,
            y: body_y + body_h / 2 - panel_h / 3,
            w: center_w / 2,
            h: panel_h / 2 + 18,
        },
    ];

    for (index, panel) in glass_panels.into_iter().enumerate() {
        let phase_glint = ((phase as i32 / 9 + index as i32 * 17) & 23) - 11;
        blend_rect(
            surface,
            Rect {
                x: panel.x + 5,
                y: panel.y + panel.h - 2,
                w: panel.w,
                h: 10,
            },
            rgb([0x00, 0x03, 0x08]),
            74,
        );
        blend_rect(surface, panel, rgb([0x10, 0x2A, 0x34]), 92);
        blend_rect(
            surface,
            Rect {
                x: panel.x + 2,
                y: panel.y + 2,
                w: (panel.w - 4).max(1),
                h: (panel.h - 4).max(1),
            },
            rgb([0xB8, 0xF6, 0xFF]),
            18,
        );
        blend_rect(
            surface,
            Rect {
                x: panel.x + 6,
                y: panel.y + 7,
                w: (panel.w - 12).max(1),
                h: 7,
            },
            rgb([0xE8, 0xFF, 0xFC]),
            48,
        );
        draw_line(
            surface,
            Point {
                x: panel.x,
                y: panel.y,
            },
            Point {
                x: panel.x + panel.w,
                y: panel.y,
            },
            rgb([0xE8, 0xFC, 0xFF]),
        );
        draw_line(
            surface,
            Point {
                x: panel.x,
                y: panel.y,
            },
            Point {
                x: panel.x,
                y: panel.y + panel.h,
            },
            rgb([0x78, 0xD0, 0xD8]),
        );
        draw_line(
            surface,
            Point {
                x: panel.x + panel.w,
                y: panel.y,
            },
            Point {
                x: panel.x + panel.w,
                y: panel.y + panel.h,
            },
            rgb([0xD8, 0xAA, 0x70]),
        );
        blend_disc(
            surface,
            panel.x + panel.w - 16 + phase_glint,
            panel.y + 12,
            5,
            rgb(palette.amber),
            54,
        );
    }

    for sample in 0..96 {
        let col = sample % 24;
        let row = sample / 24;
        let x = margin + col * body_w / 23;
        let y = body_y + 18 + row * body_h / 5;
        blend_rect(
            surface,
            Rect { x, y, w: 2, h: 10 },
            rgb([0xC8, 0xFF, 0xF8]),
            18,
        );
    }

    for band in 0..4 {
        let y = body_y + 8 + band * body_h / 4;
        blend_rect(
            surface,
            Rect {
                x: margin,
                y,
                w: body_w,
                h: 12,
            },
            rgb([0x01, 0x07, 0x0D]),
            128,
        );
    }
}

fn draw_vulkan_visual_coherence_pass(
    surface: &mut DawnSurface<'_>,
    palette: DawnPalette,
    quality: DawnBackgroundQualityV1,
) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }

    let veil = rgb([0x02, 0x08, 0x10]);
    let margin = if w >= 960 { 32 } else { 18 };
    let header_h = if h >= 420 { 92 } else { 68 };
    let timeline_h = 30;
    let timeline_y = h - timeline_h - 14;
    let bottom_scrim_y = (timeline_y - 28).max(0);

    blend_rect(
        surface,
        Rect {
            x: 0,
            y: 0,
            w,
            h: header_h,
        },
        veil,
        174,
    );
    blend_rect(
        surface,
        Rect {
            x: 0,
            y: bottom_scrim_y,
            w,
            h: h - bottom_scrim_y,
        },
        veil,
        184,
    );

    if !quality.rich_background_enabled() {
        blend_rect(
            surface,
            Rect {
                x: margin,
                y: header_h - 1,
                w: (w - margin * 2).max(1),
                h: 1,
            },
            rgb([0x1B, 0x7B, 0x84]),
            76,
        );
        blend_rect(
            surface,
            Rect {
                x: margin,
                y: bottom_scrim_y,
                w: (w - margin * 2).max(1),
                h: 1,
            },
            rgb([0x13, 0x7D, 0x70]),
            68,
        );
        return;
    }

    let glass = rgb([0x05, 0x16, 0x20]);
    let edge = rgb([0x35, 0xB8, 0xB0]);
    let warm_edge = rgb([0xC8, 0x92, 0x54]);
    let body_y = if h >= 420 { 112 } else { 66 };

    let body_h = (h - body_y - timeline_h - 34).max(72);
    let side_h = (body_h - 18).max(48);
    if w >= 900 {
        blend_rect(
            surface,
            Rect {
                x: margin - 10,
                y: body_y + 34,
                w: 262,
                h: side_h,
            },
            glass,
            170,
        );
        blend_rect(
            surface,
            Rect {
                x: w - margin - 252,
                y: body_y + 34,
                w: 262,
                h: side_h,
            },
            glass,
            170,
        );
    }

    let focus = Rect {
        x: (w / 2 - 156).max(margin),
        y: (h * 43 / 100 - 64).max(header_h + 8),
        w: 312.min(w - margin * 2),
        h: 132.min((h - header_h - 88).max(80)),
    };
    blend_rect(surface, focus, rgb([0x00, 0x10, 0x16]), 150);
    draw_rect_outline(surface, focus, edge);
    draw_rect_outline(
        surface,
        Rect {
            x: focus.x + 8,
            y: focus.y + 8,
            w: focus.w - 16,
            h: focus.h - 16,
        },
        warm_edge,
    );

    for band in 0..6 {
        let y = header_h + band * (h - header_h - 96).max(1) / 6;
        blend_rect(
            surface,
            Rect { x: 0, y, w, h: 3 },
            rgb([0x02, 0x20, 0x2A]),
            124,
        );
    }

    for zone in 0..8 {
        let x = margin + zone * (w - margin * 2).max(1) / 8;
        let alpha = if zone % 2 == 0 { 96 } else { 68 };
        blend_rect(
            surface,
            Rect {
                x,
                y: header_h,
                w: (w / 80).clamp(4, 18),
                h: (h - header_h - 76).max(24),
            },
            rgb([0x02, 0x12, 0x18]),
            alpha,
        );
    }

    draw_line(
        surface,
        Point {
            x: margin,
            y: header_h - 1,
        },
        Point {
            x: w - margin,
            y: header_h - 1,
        },
        rgb(palette.cyan),
    );
    draw_line(
        surface,
        Point {
            x: margin,
            y: bottom_scrim_y,
        },
        Point {
            x: w - margin,
            y: bottom_scrim_y,
        },
        rgb(palette.accent),
    );
}

fn draw_vulkan_perceptual_tone_map_pass(
    surface: &mut DawnSurface<'_>,
    palette: DawnPalette,
    phase: u16,
) {
    let w = surface.w;
    let h = surface.h;
    if w == 0 || h == 0 {
        return;
    }

    let cx = (w / 2).max(1) as i32;
    let cy = ((h * 43) / 100).max(1) as i32;
    let warm = palette.amber;
    let cool = palette.cyan;
    for y in 0..h {
        let dy = ((y as i32 - cy).abs() * 256) / cy.max(1);
        let row = y * w;
        for x in 0..w {
            let dx = ((x as i32 - cx).abs() * 256) / cx.max(1);
            let dist = ((dx * dx + dy * dy) / 256).clamp(0, 256);
            let sweep =
                (((x as u16).wrapping_mul(3) ^ (y as u16).wrapping_mul(5) ^ phase) & 0x3f) as i32;
            surface.buf[row + x] = tone_map_pixel(surface.buf[row + x], dist, sweep, warm, cool);
        }
    }

    let margin = if w >= 960 { 32 } else { 18 } as i32;
    let horizon_y = (h as i32 * 43 / 100).max(96);
    for band in 0..5 {
        let y = horizon_y + band * 18;
        let alpha = (42 - band * 5).max(16) as u8;
        blend_rect(
            surface,
            Rect {
                x: margin,
                y,
                w: (w as i32 - margin * 2).max(96),
                h: 2,
            },
            rgb([0x48, 0xE6, 0xD8]),
            alpha,
        );
    }
}

fn tone_map_pixel(px: u32, vignette: i32, sweep: i32, warm: [u8; 3], cool: [u8; 3]) -> u32 {
    let mut r = ((px >> 16) & 0xff) as i32;
    let mut g = ((px >> 8) & 0xff) as i32;
    let mut b = (px & 0xff) as i32;
    let luma = (r * 54 + g * 183 + b * 19) / 256;
    let sat = 116 + (sweep / 8);
    r = luma + (r - luma) * sat / 100;
    g = luma + (g - luma) * sat / 100;
    b = luma + (b - luma) * sat / 100;

    let highlight = (luma - 74).clamp(0, 96);
    let shadow = (82 - luma).clamp(0, 72);
    r += (i32::from(warm[0]) - r) * highlight / 640;
    g += (i32::from(warm[1]) - g) * highlight / 760;
    b += (i32::from(warm[2]) - b) * highlight / 900;
    r += (i32::from(cool[0]) - r) * shadow / 980;
    g += (i32::from(cool[1]) - g) * shadow / 880;
    b += (i32::from(cool[2]) - b) * shadow / 760;

    let shade = 256 - (vignette * 32 / 256).clamp(0, 32);
    r = (r * shade / 256).clamp(0, 255);
    g = (g * shade / 256).clamp(0, 255);
    b = (b * shade / 256).clamp(0, 255);
    (0xff << 24) | ((r as u32) << 16) | ((g as u32) << 8) | b as u32
}

fn draw_vulkan_radiance_bloom_resolve_pass(
    surface: &mut DawnSurface<'_>,
    palette: DawnPalette,
    phase: u16,
) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }

    let centers = [
        (w * 18 / 100, h * 30 / 100, 58, palette.cyan, 32),
        (w * 34 / 100, h * 49 / 100, 72, palette.accent, 28),
        (w * 50 / 100, h * 38 / 100, 96, palette.amber, 24),
        (w * 64 / 100, h * 54 / 100, 70, palette.cyan, 30),
        (w * 79 / 100, h * 33 / 100, 62, palette.accent, 30),
        (w * 88 / 100, h * 66 / 100, 46, palette.amber, 22),
    ];
    for (idx, (cx, cy, radius, color, alpha)) in centers.into_iter().enumerate() {
        let pulse = (((phase as i32 / 4) + idx as i32 * 11) & 15) - 7;
        blend_disc(
            surface,
            cx,
            cy,
            (radius + pulse).max(18),
            rgb(color),
            alpha as u8,
        );
    }

    let margin = if w >= 960 { 32 } else { 18 };
    let horizon = h * 43 / 100;
    for i in 0..7 {
        let y = horizon + (i - 3) * 13;
        let alpha = (26 - (i - 3).abs() * 3).max(12) as u8;
        blend_rect(
            surface,
            Rect {
                x: margin + i * 6,
                y,
                w: (w - margin * 2 - i * 12).max(96),
                h: 1 + (i % 2),
            },
            rgb([0x8E, 0xF8, 0xFF]),
            alpha,
        );
    }

    for i in 0..5 {
        let y = h * 62 / 100 + (i - 2) * 18;
        let x = margin + i * 22;
        blend_rect(
            surface,
            Rect {
                x,
                y,
                w: (w - margin * 2 - i * 44).max(120),
                h: 2,
            },
            rgb([0xB6, 0xFB, 0xFF]),
            34,
        );
    }
}

fn draw_vulkan_atmospheric_depth_scatter_pass(
    surface: &mut DawnSurface<'_>,
    palette: DawnPalette,
    phase: u16,
) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }

    let margin = if w >= 960 { 32 } else { 18 };
    let body_y = if h >= 420 { 112 } else { 66 };
    let horizon = h * 39 / 100;
    let lower = h * 82 / 100;
    let depth_alpha = if w >= 960 { 26 } else { 20 };

    for layer in 0..8 {
        let y = horizon + layer * (lower - horizon).max(1) / 8;
        let band_h = (3 + layer).min(10);
        let alpha = (depth_alpha + layer * 3).min(48) as u8;
        let color = if layer % 2 == 0 {
            rgb([0x49, 0xC8, 0xD6])
        } else {
            rgb([0xD9, 0xA4, 0x66])
        };
        blend_rect(
            surface,
            Rect {
                x: margin,
                y,
                w: (w - margin * 2).max(1),
                h: band_h,
            },
            color,
            alpha,
        );
    }

    let shaft_colors = [
        rgb(palette.cyan),
        rgb([0x9D, 0xF2, 0xE6]),
        rgb(palette.amber),
        rgb(palette.accent),
    ];
    for shaft in 0..9 {
        let phase_shift = ((phase as i32 / 8) + shaft * 13) & 31;
        let x = margin + (shaft + 1) * (w - margin * 2).max(1) / 10 + phase_shift - 16;
        let y = body_y + shaft % 3 * 12;
        let height = (h * 56 / 100 - shaft % 4 * 18).max(80);
        blend_rect(
            surface,
            Rect {
                x,
                y,
                w: 2 + shaft % 3,
                h: height,
            },
            shaft_colors[shaft as usize % shaft_colors.len()],
            (22 + shaft % 4 * 4) as u8,
        );
    }

    let focus_x = w / 2;
    let focus_y = h * 52 / 100;
    for ring in 0..5 {
        let radius = 52 + ring * 34 + ((phase as i32 / 6 + ring * 7) & 9);
        let alpha = (20 - ring * 3).max(8) as u8;
        blend_disc(
            surface,
            focus_x,
            focus_y + ring * 9,
            radius,
            rgb([0x64, 0xD9, 0xD1]),
            alpha,
        );
    }

    for clamp in 0..4 {
        let y = if clamp < 2 {
            body_y + clamp * 46
        } else {
            h - 112 + (clamp - 2) * 24
        };
        blend_rect(
            surface,
            Rect {
                x: margin,
                y,
                w: (w - margin * 2).max(1),
                h: 18,
            },
            rgb([0x02, 0x08, 0x10]),
            62,
        );
    }
}

fn draw_vulkan_screen_space_reflection_pass(
    surface: &mut DawnSurface<'_>,
    palette: DawnPalette,
    phase: u16,
) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }

    let margin = if w >= 960 { 32 } else { 18 };
    let horizon = h * 48 / 100;
    let floor_y = h * 59 / 100;
    let floor_h = (h * 25 / 100).max(80);
    let center_x = w / 2;
    let center_y = h * 52 / 100;

    for band in 0..7 {
        let y = floor_y + band * floor_h / 8;
        let band_w = (w - margin * 2 - band * 34).max(128);
        let x = (w - band_w) / 2;
        let color = if band % 2 == 0 {
            rgb([0x45, 0xE4, 0xF0])
        } else {
            rgb([0xD8, 0xB0, 0x70])
        };
        blend_rect(
            surface,
            Rect {
                x,
                y,
                w: band_w,
                h: 2 + band % 3,
            },
            color,
            (34 - band * 3).max(12) as u8,
        );
    }

    for ray in 0..12 {
        let side = if ray % 2 == 0 { -1 } else { 1 };
        let offset = ((phase as i32 / 5 + ray * 17) & 63) - 31;
        let start = Point {
            x: center_x + side * (18 + ray * 8),
            y: center_y + ray % 4 * 8,
        };
        let end = Point {
            x: center_x + side * (w * (20 + ray * 3) / 100) + offset,
            y: (h - 92 + ray % 5 * 10).min(h - 28),
        };
        let color = if ray % 3 == 0 {
            rgb([0x6E, 0xF5, 0xFF])
        } else if ray % 3 == 1 {
            rgb(palette.accent)
        } else {
            rgb([0xE5, 0xB3, 0x6A])
        };
        draw_line(surface, start, end, color);
    }

    for tile in 0..12 {
        let x = margin + (tile + 1) * (w - margin * 2).max(1) / 13;
        let y = horizon + ((tile * 23 + phase as i32 / 9) % floor_h);
        blend_rect(
            surface,
            Rect {
                x: x - 13,
                y,
                w: 26 + tile % 4 * 4,
                h: 1,
            },
            rgb([0xAA, 0xFF, 0xF2]),
            (28 + tile % 4 * 4) as u8,
        );
        blend_rect(
            surface,
            Rect {
                x: x - 6,
                y: y + 5,
                w: 12,
                h: 1,
            },
            rgb([0xF5, 0xC8, 0x84]),
            24,
        );
    }

    for glint in 0..10 {
        let angle = ((phase as i32 / 7 + glint * 29) & 127) - 64;
        let x = center_x + angle * (glint + 4) / 5;
        let y = floor_y + (glint * 31 + phase as i32 / 11) % floor_h;
        blend_disc(
            surface,
            x,
            y,
            10 + glint % 4 * 5,
            rgb([0xA8, 0xFF, 0xF0]),
            (28 - glint).max(10) as u8,
        );
    }

    for clamp in 0..4 {
        let y = if clamp < 2 {
            h * 28 / 100 + clamp * 52
        } else {
            h - 114 + (clamp - 2) * 25
        };
        blend_rect(
            surface,
            Rect {
                x: margin,
                y,
                w: (w - margin * 2).max(1),
                h: 16,
            },
            rgb([0x01, 0x07, 0x0E]),
            54,
        );
    }
}

fn draw_vulkan_ambient_occlusion_pass(
    surface: &mut DawnSurface<'_>,
    palette: DawnPalette,
    phase: u16,
) {
    let w = surface.w as i32;
    let h = surface.h as i32;
    if w <= 0 || h <= 0 {
        return;
    }

    let margin = if w >= 960 { 32 } else { 18 };
    let body_y = if h >= 420 { 112 } else { 66 };
    let body_h = (h - body_y - if h >= 420 { 64 } else { 44 }).max(72);
    let center_x = w / 2;
    let floor_y = h * 60 / 100;
    let shadow = rgb([0x00, 0x02, 0x06]);

    for contact in 0..10 {
        let spread = 52 + contact * 34;
        let y = floor_y + contact * 11;
        let alpha = (62 - contact * 4).max(20) as u8;
        blend_rect(
            surface,
            Rect {
                x: center_x - spread,
                y,
                w: spread * 2,
                h: 4 + contact % 3,
            },
            shadow,
            alpha,
        );
    }

    for band in 0..7 {
        let y = body_y + band * body_h / 7;
        let alpha = (36 - band * 3).max(12) as u8;
        blend_rect(
            surface,
            Rect {
                x: margin,
                y,
                w: (w - margin * 2).max(1),
                h: 8,
            },
            shadow,
            alpha,
        );
    }

    for ray in 0..12 {
        let side = if ray % 2 == 0 { -1 } else { 1 };
        let drift = ((phase as i32 / 10 + ray * 11) & 31) - 15;
        let x = center_x + side * (w * (12 + ray * 2) / 100) + drift;
        let y = body_y + 42 + ray % 6 * 28;
        blend_rect(
            surface,
            Rect {
                x: x - 18,
                y,
                w: 36 + ray % 4 * 8,
                h: 2,
            },
            shadow,
            (28 + ray % 4 * 3) as u8,
        );
        blend_disc(surface, x + side * 18, y + 2, 9 + ray % 3 * 2, shadow, 18);
    }

    for node in 0..16 {
        let x = margin + (node + 1) * (w - margin * 2).max(1) / 17;
        let y = body_y + ((node * 37 + phase as i32 / 8) % body_h);
        blend_disc(
            surface,
            x,
            y,
            18 + node % 4 * 5,
            shadow,
            (28 + node % 5 * 4) as u8,
        );
        blend_disc(surface, x + 3, y - 2, 7 + node % 3, rgb(palette.cyan), 14);
    }

    for clamp in 0..4 {
        let y = if clamp < 2 {
            body_y + clamp * 46
        } else {
            h - 114 + (clamp - 2) * 26
        };
        blend_rect(
            surface,
            Rect {
                x: margin,
                y,
                w: (w - margin * 2).max(1),
                h: 18,
            },
            rgb([0x01, 0x06, 0x0D]),
            42,
        );
    }
}

fn blend_disc(surface: &mut DawnSurface<'_>, cx: i32, cy: i32, radius: i32, color: u32, alpha: u8) {
    if radius <= 0 || alpha == 0 || surface.w == 0 || surface.h == 0 {
        return;
    }
    let x0 = (cx - radius).max(0) as usize;
    let y0 = (cy - radius).max(0) as usize;
    let x1 = (cx + radius).min(surface.w as i32 - 1).max(0) as usize;
    let y1 = (cy + radius).min(surface.h as i32 - 1).max(0) as usize;
    let radius_sq = radius * radius;
    for yy in y0..=y1 {
        let dy = yy as i32 - cy;
        let row = yy * surface.w;
        for xx in x0..=x1 {
            let dx = xx as i32 - cx;
            let dist_sq = dx * dx + dy * dy;
            if dist_sq <= radius_sq {
                let falloff = ((radius_sq - dist_sq) * i32::from(alpha) / radius_sq).clamp(0, 255);
                surface.buf[row + xx] = blend_pixel(surface.buf[row + xx], color, falloff as u8);
            }
        }
    }
}

fn draw_full_bleed_header(
    surface: &mut DawnSurface<'_>,
    _state: &DawnZeroStateV1,
    palette: DawnPalette,
) {
    let w = surface.w as i32;
    let y = if surface.h >= 420 { 20 } else { 10 };
    let x = if surface.w >= 960 { 40 } else { 18 };
    blend_rect(
        surface,
        Rect {
            x: x - 16,
            y: y - 10,
            w: (w - (x - 16) * 2).max(1),
            h: 58,
        },
        rgb([0x03, 0x0A, 0x10]),
        168,
    );
    draw_title_text_clipped(surface, Point { x, y }, palette.title, "KAGIROI", 180);
    draw_text_clipped(
        surface,
        Point {
            x: x + 190,
            y: y + 4,
        },
        palette.accent,
        "Desktop",
        80,
    );
    draw_text_clipped(
        surface,
        Point { x, y: y + 30 },
        palette.muted,
        "DisplayOS",
        w - x * 2,
    );
    draw_header_status_pill(
        surface,
        Point {
            x: (w - x - 192).max(x),
            y,
        },
        "2D",
        palette.cyan,
    );
    draw_header_status_pill(
        surface,
        Point {
            x: (w - x - 128).max(x),
            y,
        },
        "3D",
        palette.accent,
    );
    draw_header_status_pill(
        surface,
        Point {
            x: (w - x - 64).max(x),
            y,
        },
        "GPU",
        palette.amber,
    );
    fill_rect(
        surface,
        Rect {
            x,
            y: y + 56,
            w: (w - x * 2).max(1),
            h: 1,
        },
        rgb([0x16, 0x4D, 0x58]),
    );
    if PRODUCT_SURFACE_SHOW_DIAGNOSTIC_RAILS {
        let guest_vk = renderer_engine::guest_native_vulkan_backend_claim_receipt(
            renderer_engine::guest_native_vulkan_backend_claim_input_unavailable(),
        );
        let guest_vk_label = if guest_vk.primary_native_path_proof {
            "GUEST VK"
        } else {
            "GUEST VK PLAN"
        };
        let chips = [
            ("VK HOST", palette.cyan),
            (guest_vk_label, palette.accent),
            ("CPU FALLBACK", palette.amber),
            ("PROOF BOUND", palette.accent),
        ];
        let mut chip_x = x;
        for (label, color) in chips {
            let chip_w = 126;
            fill_rect(
                surface,
                Rect {
                    x: chip_x,
                    y: y + 61,
                    w: chip_w,
                    h: 2,
                },
                rgb(color),
            );
            draw_text_clipped(
                surface,
                Point {
                    x: chip_x,
                    y: y + 67,
                },
                palette.muted,
                label,
                chip_w - 4,
            );
            chip_x += chip_w + 14;
        }
    }
}

fn draw_product_reactor_signature(surface: &mut DawnSurface<'_>, palette: DawnPalette) {
    let w = surface.w as i32;
    if w <= 0 {
        return;
    }
    let x = if surface.w >= 960 { 56 } else { 22 };
    let y = if surface.h >= 420 { 26 } else { 12 };
    blend_rect(
        surface,
        Rect {
            x: x - 18,
            y: y - 12,
            w: (w - (x - 18) * 2).max(1),
            h: 42,
        },
        rgb([0x03, 0x0B, 0x12]),
        118,
    );
    draw_title_text_clipped(surface, Point { x, y }, palette.title, "KAGIROI", 108);
    draw_text_clipped(
        surface,
        Point {
            x: x + 122,
            y: y + 4,
        },
        palette.accent,
        "Dawn Surface",
        132,
    );
    let status_x = (w - x - 188).max(x + 260);
    blend_rect(
        surface,
        Rect {
            x: status_x,
            y: y + 7,
            w: 42,
            h: 2,
        },
        rgb(palette.cyan),
        180,
    );
    draw_text_clipped(
        surface,
        Point {
            x: status_x + 50,
            y: y,
        },
        palette.muted,
        "2D + 3D",
        96,
    );
    blend_rect(
        surface,
        Rect {
            x: status_x + 148,
            y: y + 7,
            w: 42,
            h: 2,
        },
        rgb(palette.amber),
        150,
    );
}

fn draw_product_status_line(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    state: &DawnZeroStateV1,
    palette: DawnPalette,
) {
    if r.w <= 16 || r.h <= 4 {
        return;
    }
    blend_rect(surface, r, rgb([0x04, 0x0C, 0x12]), 156);
    fill_rect(
        surface,
        Rect {
            x: r.x,
            y: r.y,
            w: r.w,
            h: 1,
        },
        rgb(palette.accent),
    );
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 4,
            y: r.y + 5,
        },
        palette.accent,
        "Dawn surface ready",
        r.w - 112,
    );
    let accepted = state
        .steps
        .iter()
        .filter(|step| step.status == DawnStepStatus::Accepted)
        .count();
    let proof_text = if accepted == 0 {
        "local mode"
    } else {
        "evidence bound"
    };
    draw_text_clipped(
        surface,
        Point {
            x: r.x + r.w - 128,
            y: r.y + 5,
        },
        if accepted == 0 {
            palette.muted
        } else {
            palette.accent
        },
        proof_text,
        124,
    );
}

fn draw_header_status_pill(surface: &mut DawnSurface<'_>, pos: Point, label: &str, color: [u8; 3]) {
    blend_rect(
        surface,
        Rect {
            x: pos.x,
            y: pos.y,
            w: 52,
            h: 22,
        },
        rgb([0x04, 0x12, 0x18]),
        184,
    );
    fill_rect(
        surface,
        Rect {
            x: pos.x,
            y: pos.y,
            w: 2,
            h: 22,
        },
        rgb(color),
    );
    draw_text_clipped(
        surface,
        Point {
            x: pos.x + 10,
            y: pos.y + 4,
        },
        color,
        label,
        38,
    );
}

fn draw_product_status_pill(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    label: &str,
    value: &str,
    color: [u8; 3],
) {
    if r.w <= 36 || r.h <= 12 {
        return;
    }
    blend_rect(surface, r, rgb([0x03, 0x0D, 0x14]), 190);
    fill_rect(
        surface,
        Rect {
            x: r.x,
            y: r.y,
            w: r.w,
            h: 2,
        },
        rgb(color),
    );
    let label_w = (r.w * 44 / 100).clamp(48, 78);
    let value_x = r.x + label_w + 18;
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 8,
            y: r.y + 7,
        },
        [0x9A, 0xAC, 0xB4],
        label,
        label_w - 8,
    );
    draw_text_clipped(
        surface,
        Point {
            x: value_x,
            y: r.y + 7,
        },
        color,
        value,
        (r.x + r.w - value_x - 8).max(1),
    );
}

fn draw_product_mode_switch(surface: &mut DawnSurface<'_>, r: Rect, palette: DawnPalette) {
    if r.w <= 64 || r.h <= 16 {
        return;
    }
    let gap = 6;
    let each = (r.w - gap) / 2;
    let two_d = Rect {
        x: r.x,
        y: r.y,
        w: each,
        h: r.h,
    };
    let three_d = Rect {
        x: r.x + each + gap,
        y: r.y,
        w: each,
        h: r.h,
    };
    blend_rect(surface, two_d, rgb([0x05, 0x1A, 0x20]), 220);
    blend_rect(surface, three_d, rgb([0x03, 0x0D, 0x14]), 188);
    fill_rect(
        surface,
        Rect {
            x: two_d.x,
            y: two_d.y,
            w: two_d.w,
            h: 2,
        },
        rgb(palette.accent),
    );
    fill_rect(
        surface,
        Rect {
            x: three_d.x,
            y: three_d.y,
            w: three_d.w,
            h: 2,
        },
        rgb(palette.cyan),
    );
    draw_text_clipped(
        surface,
        Point {
            x: two_d.x + 12,
            y: two_d.y + 8,
        },
        palette.accent,
        "2D",
        two_d.w - 24,
    );
    draw_text_clipped(
        surface,
        Point {
            x: three_d.x + 12,
            y: three_d.y + 8,
        },
        palette.cyan,
        "3D",
        three_d.w - 24,
    );
}
fn draw_full_bleed_reactor(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    state: &DawnZeroStateV1,
    palette: DawnPalette,
    quality: DawnBackgroundQualityV1,
) {
    if r.w <= 16 || r.h <= 16 {
        return;
    }
    let guest_vk = renderer_engine::guest_native_vulkan_backend_claim_receipt(
        renderer_engine::guest_native_vulkan_backend_claim_input_unavailable(),
    );

    if !PRODUCT_SURFACE_SHOW_DIAGNOSTIC_RAILS {
        draw_product_reactor_plane(surface, r, state, palette, guest_vk, quality);
        return;
    }

    let side_w = if r.w >= 900 { 236 } else { 0 };
    let rail_gap = if side_w > 0 { 28 } else { 0 };
    let center = Rect {
        x: r.x + side_w + rail_gap,
        y: r.y + 12,
        w: (r.w - side_w * 2 - rail_gap * 2).max(160),
        h: (r.h - 66).max(110),
    };

    if side_w > 0 {
        draw_status_rail(
            surface,
            Rect {
                x: r.x,
                y: r.y + 12,
                w: side_w,
                h: center.h,
            },
            "CONTROL PLANE",
            &[
                ("RemoteOps", "online"),
                ("KLog2", "primary"),
                ("XChan2", "pending"),
                ("release", "parked"),
            ],
            palette,
        );
        draw_status_rail(
            surface,
            Rect {
                x: center.x + center.w + rail_gap,
                y: r.y + 12,
                w: side_w,
                h: center.h,
            },
            "RENDER PATH",
            &[
                ("host Vulkan", "proven"),
                (
                    "guest Vulkan",
                    if guest_vk.displayos_guest_path_declared {
                        "declared"
                    } else {
                        "missing"
                    },
                ),
                (
                    "loader",
                    if guest_vk.actual_guest_loader_symbols_bound {
                        "ready"
                    } else {
                        "pending"
                    },
                ),
                (
                    "device",
                    if guest_vk.actual_guest_vk_device_created {
                        "ready"
                    } else {
                        "pending"
                    },
                ),
                (
                    "swap/present",
                    if guest_vk.actual_guest_swapchain_created
                        && guest_vk.actual_guest_frame_presented
                    {
                        "ready"
                    } else {
                        "pending"
                    },
                ),
                (
                    "native proof",
                    if guest_vk.primary_native_path_proof {
                        "true"
                    } else {
                        "false"
                    },
                ),
            ],
            palette,
        );
    }

    draw_vulkan_present_mesh(surface, center, guest_vk, palette, quality);
    draw_reactor_lattice(surface, center, state, palette, guest_vk);
    if PRODUCT_SURFACE_SHOW_BOTTOM_DOCK {
        draw_capability_flow(
            surface,
            Rect {
                x: r.x,
                y: r.y + r.h - 38,
                w: r.w,
                h: 28,
            },
            palette,
        );
    }
}

fn draw_product_navigation_rail(surface: &mut DawnSurface<'_>, r: Rect, palette: DawnPalette) {
    if r.w <= 80 || r.h <= 80 {
        return;
    }
    blend_rect(surface, r, rgb([0x03, 0x0D, 0x13]), 198);
    fill_rect(
        surface,
        Rect {
            x: r.x,
            y: r.y,
            w: 2,
            h: r.h,
        },
        rgb(palette.cyan),
    );
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 14,
            y: r.y + 16,
        },
        palette.text,
        "Workspace",
        r.w - 28,
    );
    let items = [
        ("Home", palette.accent),
        ("Apps", palette.cyan),
        ("Proofs", palette.cyan),
        ("Runs", palette.amber),
    ];
    let mut y = r.y + 52;
    for (idx, (label, color)) in items.iter().enumerate() {
        let row = Rect {
            x: r.x + 12,
            y,
            w: r.w - 24,
            h: 30,
        };
        blend_rect(
            surface,
            row,
            if idx == 0 {
                rgb([0x06, 0x18, 0x20])
            } else {
                rgb([0x03, 0x0B, 0x11])
            },
            if idx == 0 { 214 } else { 154 },
        );
        fill_rect(
            surface,
            Rect {
                x: row.x + 8,
                y: row.y + 10,
                w: 6,
                h: 6,
            },
            rgb(*color),
        );
        draw_text_clipped(
            surface,
            Point {
                x: row.x + 24,
                y: row.y + 7,
            },
            if idx == 0 {
                palette.text
            } else {
                palette.muted
            },
            label,
            row.w - 34,
        );
        y += 38;
    }
    let status = Rect {
        x: r.x + 12,
        y: r.y + r.h - 70,
        w: r.w - 24,
        h: 48,
    };
    blend_rect(surface, status, rgb([0x04, 0x12, 0x18]), 204);
    draw_text_clipped(
        surface,
        Point {
            x: status.x + 12,
            y: status.y + 10,
        },
        palette.accent,
        "Ready",
        status.w - 24,
    );
    draw_text_clipped(
        surface,
        Point {
            x: status.x + 12,
            y: status.y + 27,
        },
        palette.muted,
        "local mode",
        status.w - 24,
    );
}

fn draw_product_activity_column(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    state: &DawnZeroStateV1,
    palette: DawnPalette,
    guest_vk: renderer_engine::GuestNativeVulkanBackendClaimReceiptV1,
) {
    if r.w <= 96 || r.h <= 96 {
        return;
    }
    blend_rect(surface, r, rgb([0x03, 0x0D, 0x13]), 198);
    fill_rect(
        surface,
        Rect {
            x: r.x,
            y: r.y,
            w: 2,
            h: r.h,
        },
        rgb(palette.accent),
    );
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 14,
            y: r.y + 16,
        },
        palette.text,
        "Activity",
        r.w - 28,
    );
    let accepted = state
        .steps
        .iter()
        .filter(|step| step.status == DawnStepStatus::Accepted)
        .count();
    let rows = [
        ("Surface", "ready", palette.accent),
        (
            "Render",
            if guest_vk.primary_native_path_proof {
                "native"
            } else {
                "local"
            },
            palette.cyan,
        ),
        (
            "Proof",
            if accepted == 0 { "pending" } else { "bound" },
            palette.amber,
        ),
    ];
    let mut y = r.y + 54;
    for (label, value, color) in rows {
        draw_product_status_pill(
            surface,
            Rect {
                x: r.x + 14,
                y,
                w: r.w - 28,
                h: 30,
            },
            label,
            value,
            color,
        );
        y += 42;
    }
    let note = Rect {
        x: r.x + 14,
        y: r.y + r.h - 90,
        w: r.w - 28,
        h: 64,
    };
    blend_rect(surface, note, rgb([0x04, 0x12, 0x18]), 204);
    draw_text_clipped(
        surface,
        Point {
            x: note.x + 12,
            y: note.y + 12,
        },
        palette.cyan,
        "2D Surface",
        note.w - 24,
    );
    draw_text_clipped(
        surface,
        Point {
            x: note.x + 12,
            y: note.y + 34,
        },
        palette.muted,
        "3D view is separate",
        note.w - 24,
    );
}

fn draw_status_rail(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    title: &str,
    rows: &[(&str, &str)],
    palette: DawnPalette,
) {
    fill_rect(
        surface,
        Rect {
            x: r.x,
            y: r.y,
            w: r.w,
            h: 1,
        },
        rgb(palette.cyan),
    );
    draw_text_clipped(
        surface,
        Point {
            x: r.x,
            y: r.y + 10,
        },
        palette.cyan,
        title,
        r.w,
    );
    let mut y = r.y + 38;
    for (idx, (label, value)) in rows.iter().enumerate() {
        let color = if idx == 1 {
            palette.accent
        } else if idx == rows.len() - 1 {
            palette.amber
        } else {
            palette.cyan
        };
        fill_rect(
            surface,
            Rect {
                x: r.x,
                y,
                w: r.w,
                h: 1,
            },
            rgb([0x16, 0x35, 0x42]),
        );
        fill_rect(
            surface,
            Rect {
                x: r.x,
                y: y + 6,
                w: 5,
                h: 5,
            },
            rgb(color),
        );
        draw_text_clipped(
            surface,
            Point {
                x: r.x + 14,
                y: y + 1,
            },
            palette.text,
            label,
            r.w * 56 / 100,
        );
        draw_text_clipped(
            surface,
            Point {
                x: r.x + r.w * 58 / 100,
                y: y + 1,
            },
            color,
            value,
            r.w * 42 / 100,
        );
        y += 34;
    }
}

fn draw_reactor_lattice(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    state: &DawnZeroStateV1,
    palette: DawnPalette,
    guest_vk: renderer_engine::GuestNativeVulkanBackendClaimReceiptV1,
) {
    if !PRODUCT_SURFACE_SHOW_DIAGNOSTIC_RAILS {
        draw_product_reactor_plane(
            surface,
            r,
            state,
            palette,
            guest_vk,
            DawnBackgroundQualityV1::InputCritical,
        );
        return;
    }

    let cx = r.x + r.w / 2;
    let cy = r.y + r.h / 2;
    for i in 0..7 {
        let inset = i * 18;
        let color = if i % 2 == 0 {
            rgb([0x10, 0x4A, 0x58])
        } else {
            rgb([0x0D, 0x2D, 0x3A])
        };
        draw_line(
            surface,
            Point {
                x: r.x + inset,
                y: r.y + r.h - 8 - inset / 2,
            },
            Point { x: cx, y: r.y + 22 },
            color,
        );
        draw_line(
            surface,
            Point {
                x: r.x + r.w - inset,
                y: r.y + r.h - 8 - inset / 2,
            },
            Point { x: cx, y: r.y + 22 },
            color,
        );
    }

    let core = Point { x: cx, y: cy - 8 };
    let nodes = [
        ("AUTH", cx - r.w / 3, cy - r.h / 5),
        ("UI", cx + r.w / 3, cy - r.h / 5),
        ("GVK", cx - r.w / 4, cy + r.h / 5),
        ("PROOF", cx + r.w / 4, cy + r.h / 5),
        ("LIVE", cx, cy + r.h / 3),
    ];
    for (idx, (_, x, y)) in nodes.iter().enumerate() {
        let color = if idx % 2 == 0 {
            rgb(palette.cyan)
        } else {
            rgb(palette.accent)
        };
        draw_line(surface, core, Point { x: *x, y: *y }, color);
    }
    draw_core_stack(surface, core, palette);
    draw_vulkan_present_badge(surface, r, guest_vk, palette);
    for (idx, (name, x, y)) in nodes.iter().enumerate() {
        let c = if idx == nodes.len() - 1 {
            palette.amber
        } else if idx % 2 == 0 {
            palette.cyan
        } else {
            palette.accent
        };
        draw_node(
            surface,
            Point { x: *x, y: *y },
            name,
            NodeStyle {
                color: c,
                text: palette.text,
                muted: palette.muted,
            },
        );
    }
    draw_text_clear_zone(
        surface,
        Rect {
            x: cx - 112,
            y: cy + 25,
            w: 224,
            h: 44,
        },
        palette.accent,
    );
    draw_text_clipped(
        surface,
        Point {
            x: cx - 92,
            y: cy + 30,
        },
        palette.muted,
        "visual receipt bound",
        192,
    );
    draw_text_clipped(
        surface,
        Point {
            x: cx - 62,
            y: cy + 48,
        },
        palette.accent,
        if state.dawn_complete {
            "complete"
        } else {
            "awaiting proof"
        },
        140,
    );
}

fn draw_product_reactor_plane(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    state: &DawnZeroStateV1,
    palette: DawnPalette,
    guest_vk: renderer_engine::GuestNativeVulkanBackendClaimReceiptV1,
    quality: DawnBackgroundQualityV1,
) {
    if r.w <= 120 || r.h <= 96 {
        return;
    }
    draw_product_lumen_field(surface, r, palette, quality);
    draw_product_depth_lattice(surface, r, palette);

    let horizon = r.y + r.h * 54 / 100;
    let core = Point {
        x: r.x + r.w / 2,
        y: r.y + r.h * 44 / 100,
    };
    draw_product_operating_surface_bands(surface, r, horizon, palette);
    draw_product_reactor_orbit(surface, r, core, palette);
    draw_product_core_mark(surface, core, palette, guest_vk);

    let accepted = state
        .steps
        .iter()
        .filter(|step| step.status == DawnStepStatus::Accepted)
        .count();
    draw_product_mode_shelf(surface, r, accepted, palette, guest_vk);
}

fn draw_product_lumen_field(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    _palette: DawnPalette,
    quality: DawnBackgroundQualityV1,
) {
    let steps = if quality.rich_background_enabled() {
        9
    } else {
        6
    };
    let cx = r.x + r.w / 2;
    let cy = r.y + r.h * 48 / 100;
    for i in (0..steps).rev() {
        let radius = (r.h * (i + 3) / (steps + 5)).max(24);
        let alpha = (16 + i * 7).min(72) as u8;
        let color = if i % 3 == 0 {
            rgb([0x0A, 0x3A, 0x48])
        } else if i % 3 == 1 {
            rgb([0x0B, 0x24, 0x34])
        } else {
            rgb([0x11, 0x25, 0x45])
        };
        blend_disc(
            surface,
            cx + ((i % 3) - 1) * r.w / 18,
            cy + ((i % 2) * 2 - 1) * r.h / 42,
            radius,
            color,
            alpha,
        );
    }
    for band in 0..5 {
        let y = cy - r.h / 6 + band * r.h / 14;
        let w = r.w * (38 + band * 5) / 100;
        blend_rect(
            surface,
            Rect {
                x: cx - w / 2,
                y,
                w,
                h: 1,
            },
            if band % 2 == 0 {
                rgb([0x1D, 0x78, 0x7E])
            } else {
                rgb([0x19, 0x55, 0x46])
            },
            (30 - band * 3).max(12) as u8,
        );
    }
    blend_disc(
        surface,
        cx - r.w * 18 / 100,
        cy - r.h * 3 / 100,
        (r.h * 28 / 100).max(28),
        rgb([0x10, 0x6C, 0x74]),
        34,
    );
    blend_disc(
        surface,
        cx + r.w * 20 / 100,
        cy - r.h * 5 / 100,
        (r.h * 24 / 100).max(26),
        rgb([0x15, 0x5A, 0x48]),
        28,
    );
    blend_disc(
        surface,
        cx,
        cy + r.h * 10 / 100,
        (r.h * 36 / 100).max(38),
        rgb([0x06, 0x22, 0x2C]),
        42,
    );
    blend_rect(
        surface,
        Rect {
            x: cx - r.w * 28 / 100,
            y: cy - r.h * 4 / 100,
            w: r.w * 56 / 100,
            h: 2,
        },
        rgb([0x1C, 0x72, 0x74]),
        72,
    );
}

fn draw_product_glass_field(surface: &mut DawnSurface<'_>, r: Rect, fill_color: u32, edge: u32) {
    if r.w <= 24 || r.h <= 24 {
        return;
    }
    blend_rect(surface, r, fill_color, 126);
    fill_rect(
        surface,
        Rect {
            x: r.x,
            y: r.y,
            w: r.w,
            h: 1,
        },
        edge,
    );
    fill_rect(
        surface,
        Rect {
            x: r.x,
            y: r.y + r.h - 1,
            w: r.w,
            h: 1,
        },
        rgb([0x0C, 0x24, 0x2C]),
    );
    blend_rect(
        surface,
        Rect {
            x: r.x + 8,
            y: r.y + 10,
            w: r.w - 16,
            h: r.h - 20,
        },
        rgb([0x02, 0x0A, 0x10]),
        76,
    );
}

fn draw_product_depth_lattice(surface: &mut DawnSurface<'_>, r: Rect, palette: DawnPalette) {
    let horizon = r.y + r.h * 58 / 100;
    for row in 0..5 {
        let y = horizon + row * (r.h - (horizon - r.y)).max(1) / 9;
        let inset = row * r.w / 34;
        blend_rect(
            surface,
            Rect {
                x: r.x + 26 + inset,
                y,
                w: (r.w - 52 - inset * 2).max(1),
                h: 1,
            },
            rgb([0x0B, 0x2D, 0x36]),
            (28 - row * 4).max(10) as u8,
        );
    }
    for col in 0..7 {
        let x = r.x + 32 + col * (r.w - 64).max(1) / 6;
        blend_rect(
            surface,
            Rect {
                x,
                y: horizon,
                w: 1,
                h: (r.y + r.h - horizon - 22).max(1),
            },
            if col == 3 {
                rgb([0x13, 0x56, 0x5D])
            } else {
                rgb([0x07, 0x22, 0x2B])
            },
            if col == 3 { 26 } else { 14 },
        );
    }
    blend_rect(
        surface,
        Rect {
            x: r.x + r.w / 4,
            y: horizon,
            w: r.w / 2,
            h: 1,
        },
        rgb(palette.accent),
        36,
    );
}

fn draw_product_operating_surface_bands(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    horizon: i32,
    palette: DawnPalette,
) {
    blend_rect(
        surface,
        Rect {
            x: r.x + r.w / 5,
            y: r.y,
            w: r.w * 3 / 5,
            h: 20,
        },
        rgb([0x03, 0x0B, 0x12]),
        42,
    );
    blend_rect(
        surface,
        Rect {
            x: r.x + r.w / 4,
            y: r.y + 1,
            w: r.w / 2,
            h: 1,
        },
        rgb(palette.cyan),
        42,
    );
    blend_rect(
        surface,
        Rect {
            x: r.x + r.w / 3,
            y: r.y + 32,
            w: r.w / 3,
            h: 1,
        },
        rgb([0x16, 0x4A, 0x52]),
        32,
    );
    blend_rect(
        surface,
        Rect {
            x: r.x + r.w / 4,
            y: horizon - 10,
            w: r.w / 2,
            h: 18,
        },
        rgb([0x05, 0x16, 0x1D]),
        36,
    );
}

fn draw_product_reactor_orbit(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    core: Point,
    palette: DawnPalette,
) {
    let halo = (r.h * 27 / 100).max(44);
    blend_disc(surface, core.x, core.y, halo, rgb([0x0C, 0x56, 0x5C]), 38);
    blend_disc(
        surface,
        core.x,
        core.y - halo / 5,
        halo * 2 / 3,
        rgb([0x16, 0x7C, 0x72]),
        24,
    );
    let bands = [
        (r.w * 26 / 100, core.y - r.h * 8 / 100, palette.cyan, 76),
        (r.w * 35 / 100, core.y, palette.accent, 58),
        (r.w * 44 / 100, core.y + r.h * 9 / 100, palette.amber, 46),
    ];
    for (span_w, y, color, alpha) in bands {
        blend_rect(
            surface,
            Rect {
                x: core.x - span_w / 2,
                y,
                w: span_w,
                h: 2,
            },
            rgb(color),
            alpha,
        );
    }
    blend_rect(
        surface,
        Rect {
            x: core.x - r.w * 18 / 100,
            y: core.y + halo / 2,
            w: r.w * 36 / 100,
            h: 14,
        },
        rgb([0x02, 0x08, 0x0F]),
        78,
    );
}

fn draw_product_mode_shelf(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    accepted: usize,
    palette: DawnPalette,
    guest_vk: renderer_engine::GuestNativeVulkanBackendClaimReceiptV1,
) {
    if r.w <= 360 || r.h <= 160 {
        return;
    }
    let shelf_w = (r.w * 58 / 100).clamp(300, 560);
    let shelf = Rect {
        x: r.x + (r.w - shelf_w) / 2,
        y: r.y + r.h - 76,
        w: shelf_w,
        h: 36,
    };
    blend_rect(surface, shelf, rgb([0x03, 0x0C, 0x12]), 122);
    let labels = [
        ("2D", "active", palette.cyan),
        ("3D", "ready", palette.accent),
        (
            "GPU",
            if guest_vk.primary_native_path_proof {
                "native"
            } else {
                "local"
            },
            palette.amber,
        ),
        (
            "proof",
            if accepted == 0 { "local" } else { "bound" },
            palette.accent,
        ),
    ];
    let col_w = shelf.w / labels.len() as i32;
    for (idx, (label, value, color)) in labels.iter().enumerate() {
        let x = shelf.x + idx as i32 * col_w;
        blend_rect(
            surface,
            Rect {
                x: x + 10,
                y: shelf.y + 4,
                w: (col_w - 20).max(16),
                h: 1,
            },
            rgb(*color),
            132,
        );
        let label_w =
            label.len() as i32 * text::font_advance_px(FontRunStyleV1::body(*color)) as i32;
        draw_text_clipped(
            surface,
            Point {
                x: x + 12,
                y: shelf.y + 14,
            },
            *color,
            label,
            label_w + 2,
        );
        let value_x = x + 12 + label_w.max(30) + 12;
        draw_text_clipped(
            surface,
            Point {
                x: value_x,
                y: shelf.y + 14,
            },
            palette.text,
            value,
            x + col_w - 8 - value_x,
        );
    }
}

fn draw_product_mode_portals(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    core: Point,
    accepted: usize,
    palette: DawnPalette,
) {
    let portals = [
        (
            "2D",
            "surface",
            Point {
                x: r.x + r.w * 24 / 100,
                y: r.y + r.h * 38 / 100,
            },
            palette.cyan,
        ),
        (
            "3D",
            "space",
            Point {
                x: r.x + r.w * 76 / 100,
                y: r.y + r.h * 38 / 100,
            },
            palette.accent,
        ),
        (
            "GPU",
            "native",
            Point {
                x: r.x + r.w * 27 / 100,
                y: r.y + r.h * 68 / 100,
            },
            palette.amber,
        ),
        (
            "PROOF",
            if accepted == 0 { "local" } else { "bound" },
            Point {
                x: r.x + r.w * 73 / 100,
                y: r.y + r.h * 68 / 100,
            },
            palette.accent,
        ),
    ];
    for (idx, (_, _, point, color)) in portals.iter().enumerate() {
        let mid = Point {
            x: (core.x + point.x) / 2,
            y: if idx < 2 {
                core.y - r.h / 12
            } else {
                core.y + r.h / 12
            },
        };
        draw_line(surface, core, mid, rgb([0x11, 0x3C, 0x46]));
        draw_line(surface, mid, *point, rgb(*color));
    }
    for (title, value, point, color) in portals {
        draw_product_portal_label(surface, point, title, value, color, palette);
    }
}

fn draw_product_portal_label(
    surface: &mut DawnSurface<'_>,
    center: Point,
    title: &str,
    value: &str,
    color: [u8; 3],
    palette: DawnPalette,
) {
    let r = Rect {
        x: center.x - 70,
        y: center.y - 18,
        w: 140,
        h: 36,
    };
    draw_product_glass_field(surface, r, rgb([0x03, 0x0D, 0x13]), rgb(color));
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 10,
            y: r.y + 7,
        },
        color,
        title,
        54,
    );
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 62,
            y: r.y + 7,
        },
        palette.text,
        value,
        r.w - 72,
    );
}

fn draw_product_reactor_metric(
    surface: &mut DawnSurface<'_>,
    pos: Point,
    label: &str,
    value: &str,
    color: [u8; 3],
    palette: DawnPalette,
) {
    let label_w = ((label.len() as i32) * 8 + 8).clamp(64, 112);
    let value_x = pos.x + label_w + 10;
    let w = label_w + 146;
    fill_rect(
        surface,
        Rect {
            x: pos.x,
            y: pos.y - 5,
            w,
            h: 1,
        },
        rgb(color),
    );
    draw_text_clipped(surface, pos, color, label, label_w);
    draw_text_clipped(
        surface,
        Point {
            x: value_x,
            y: pos.y,
        },
        palette.text,
        value,
        w - label_w - 10,
    );
}

fn draw_product_workspace_lattice(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    palette: DawnPalette,
    guest_vk: renderer_engine::GuestNativeVulkanBackendClaimReceiptV1,
) {
    if r.w <= 120 || r.h <= 96 {
        return;
    }
    let header_h = 58;
    let footer_h = 64;
    blend_rect(
        surface,
        Rect {
            x: r.x,
            y: r.y,
            w: r.w,
            h: r.h,
        },
        rgb([0x04, 0x12, 0x19]),
        206,
    );
    fill_rect(
        surface,
        Rect {
            x: r.x,
            y: r.y,
            w: r.w,
            h: 2,
        },
        rgb(palette.cyan),
    );
    draw_title_text_clipped(
        surface,
        Point {
            x: r.x + 22,
            y: r.y + 18,
        },
        palette.text,
        "Dawn Desktop",
        r.w - 220,
    );
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 24,
            y: r.y + 40,
        },
        palette.muted,
        "2D workspace",
        r.w - 220,
    );
    draw_product_mode_switch(
        surface,
        Rect {
            x: r.x + r.w - 182,
            y: r.y + 16,
            w: 154,
            h: 28,
        },
        palette,
    );

    let viewport = Rect {
        x: r.x + 22,
        y: r.y + header_h + 16,
        w: r.w - 44,
        h: (r.h - header_h - footer_h - 36).max(84),
    };
    blend_rect(surface, viewport, rgb([0x03, 0x0B, 0x11]), 224);
    fill_rect(
        surface,
        Rect {
            x: viewport.x,
            y: viewport.y,
            w: viewport.w,
            h: 2,
        },
        rgb([0x17, 0x66, 0x70]),
    );
    let grid_color = rgb([0x0A, 0x2A, 0x32]);
    for col in 1..5 {
        let x = viewport.x + col * viewport.w / 5;
        fill_rect(
            surface,
            Rect {
                x,
                y: viewport.y + 18,
                w: 1,
                h: viewport.h - 36,
            },
            grid_color,
        );
    }
    for row in 1..4 {
        let y = viewport.y + row * viewport.h / 4;
        fill_rect(
            surface,
            Rect {
                x: viewport.x + 18,
                y,
                w: viewport.w - 36,
                h: 1,
            },
            grid_color,
        );
    }
    let tiles = [
        (
            Rect {
                x: viewport.x + 24,
                y: viewport.y + 28,
                w: viewport.w * 44 / 100,
                h: viewport.h * 36 / 100,
            },
            "Apps",
            "ready",
            palette.cyan,
        ),
        (
            Rect {
                x: viewport.x + viewport.w * 53 / 100,
                y: viewport.y + 28,
                w: viewport.w * 36 / 100,
                h: viewport.h * 36 / 100,
            },
            "Mode",
            "2D active",
            palette.accent,
        ),
        (
            Rect {
                x: viewport.x + 24,
                y: viewport.y + viewport.h * 58 / 100,
                w: viewport.w * 65 / 100,
                h: viewport.h * 26 / 100,
            },
            "Runtime",
            if guest_vk.primary_native_path_proof {
                "native renderer"
            } else {
                "local renderer"
            },
            palette.amber,
        ),
    ];
    for (tile, label, value, color) in tiles {
        draw_product_workspace_tile(surface, tile, label, value, color, palette);
    }

    let footer_y = r.y + r.h - footer_h - 12;
    draw_product_status_pill(
        surface,
        Rect {
            x: r.x + 22,
            y: footer_y,
            w: 132,
            h: 30,
        },
        "Input",
        "<4ms",
        palette.accent,
    );
    draw_product_status_pill(
        surface,
        Rect {
            x: r.x + 166,
            y: footer_y,
            w: 132,
            h: 30,
        },
        "Tier",
        "auto",
        palette.cyan,
    );
    draw_product_status_pill(
        surface,
        Rect {
            x: r.x + 310,
            y: footer_y,
            w: 150,
            h: 30,
        },
        "Renderer",
        if guest_vk.primary_native_path_proof {
            "native"
        } else {
            "local"
        },
        palette.amber,
    );
}

fn draw_product_workspace_tile(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    label: &str,
    value: &str,
    color: [u8; 3],
    palette: DawnPalette,
) {
    if r.w <= 40 || r.h <= 28 {
        return;
    }
    blend_rect(surface, r, rgb([0x05, 0x14, 0x1B]), 216);
    fill_rect(
        surface,
        Rect {
            x: r.x,
            y: r.y,
            w: r.w,
            h: 2,
        },
        rgb(color),
    );
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 12,
            y: r.y + 10,
        },
        color,
        label,
        r.w - 24,
    );
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 12,
            y: r.y + 30,
        },
        palette.text,
        value,
        r.w - 24,
    );
}

fn draw_product_core_mark(
    surface: &mut DawnSurface<'_>,
    core: Point,
    palette: DawnPalette,
    guest_vk: renderer_engine::GuestNativeVulkanBackendClaimReceiptV1,
) {
    let core_color = if guest_vk.primary_native_path_proof {
        palette.cyan
    } else {
        palette.amber
    };
    blend_disc(surface, core.x, core.y, 42, rgb([0x05, 0x1B, 0x23]), 196);
    blend_disc(surface, core.x, core.y, 28, rgb([0x0C, 0x52, 0x58]), 98);
    blend_disc(surface, core.x, core.y, 16, rgb(core_color), 72);
    fill_rect(
        surface,
        Rect {
            x: core.x - 7,
            y: core.y - 7,
            w: 14,
            h: 14,
        },
        rgb(core_color),
    );
    blend_rect(
        surface,
        Rect {
            x: core.x - 1,
            y: core.y - 48,
            w: 2,
            h: 16,
        },
        rgb([0x22, 0xA8, 0xAE]),
        128,
    );
    blend_rect(
        surface,
        Rect {
            x: core.x - 1,
            y: core.y + 32,
            w: 2,
            h: 16,
        },
        rgb([0x22, 0xA8, 0xAE]),
        116,
    );
    blend_rect(
        surface,
        Rect {
            x: core.x - 48,
            y: core.y - 1,
            w: 16,
            h: 2,
        },
        rgb([0x22, 0xA8, 0xAE]),
        118,
    );
    blend_rect(
        surface,
        Rect {
            x: core.x + 32,
            y: core.y - 1,
            w: 16,
            h: 2,
        },
        rgb([0x22, 0xA8, 0xAE]),
        118,
    );
}

fn draw_vulkan_present_mesh(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    guest_vk: renderer_engine::GuestNativeVulkanBackendClaimReceiptV1,
    palette: DawnPalette,
    quality: DawnBackgroundQualityV1,
) {
    if r.w <= 80 || r.h <= 80 {
        return;
    }
    let cx = r.x + r.w / 2;
    let top = r.y + 14;
    let bottom = r.y + r.h - 18;
    let mesh_layers = quality.present_mesh_layers();
    for layer in 0..mesh_layers {
        let y = bottom - layer * (r.h - 48).max(1) / mesh_layers.max(1);
        let inset = layer * r.w / 24;
        let color = if layer % 2 == 0 {
            rgb([0x0C, 0x4C, 0x58])
        } else {
            rgb([0x30, 0x52, 0x42])
        };
        draw_line(
            surface,
            Point { x: r.x + inset, y },
            Point {
                x: r.x + r.w - inset,
                y,
            },
            color,
        );
        if quality.rich_background_enabled() {
            let ray = rgb([0x0A, 0x2F, 0x3A]);
            draw_line(
                surface,
                Point { x: r.x + inset, y },
                Point { x: cx, y: top },
                ray,
            );
            draw_line(
                surface,
                Point {
                    x: r.x + r.w - inset,
                    y,
                },
                Point { x: cx, y: top },
                ray,
            );
        }
    }

    let pulse = if guest_vk.primary_native_path_proof {
        rgb([0x34, 0xCF, 0xD8])
    } else {
        rgb(palette.amber)
    };
    let pulse_count = if quality.rich_background_enabled() {
        10
    } else {
        0
    };
    for i in 0..pulse_count {
        let y = r.y + 64 + i * (r.h - 128).max(1) / (pulse_count - 1).max(1);
        fill_rect(
            surface,
            Rect {
                x: cx - 1,
                y,
                w: 2,
                h: 9,
            },
            pulse,
        );
    }
    let particle_count = quality.present_mesh_particles();
    for i in 0..particle_count {
        let x = r.x + 16 + i * (r.w - 32).max(1) / (particle_count - 1).max(1);
        let y = r.y + r.h - 38 - (i % 9) * 7;
        fill_rect(
            surface,
            Rect { x, y, w: 5, h: 2 },
            if i % 3 == 0 {
                rgb(palette.accent)
            } else {
                rgb([0x2A, 0x97, 0x9E])
            },
        );
    }
}

fn draw_vulkan_present_badge(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    guest_vk: renderer_engine::GuestNativeVulkanBackendClaimReceiptV1,
    palette: DawnPalette,
) {
    let badge_w = 166;
    let x = r.x + r.w - badge_w - 14;
    let y = r.y + 12;
    let status = if guest_vk.actual_guest_swapchain_created && guest_vk.actual_guest_frame_presented
    {
        "swapchain present"
    } else {
        "telemetry pending"
    };
    fill_rect(
        surface,
        Rect {
            x,
            y,
            w: badge_w,
            h: 42,
        },
        rgb([0x06, 0x16, 0x20]),
    );
    fill_rect(
        surface,
        Rect {
            x,
            y,
            w: badge_w,
            h: 2,
        },
        rgb([0x34, 0xCF, 0xD8]),
    );
    fill_rect(
        surface,
        Rect {
            x,
            y: y + 41,
            w: badge_w,
            h: 1,
        },
        rgb(palette.accent),
    );
    draw_text_clipped(
        surface,
        Point { x: x + 8, y: y + 8 },
        [0xA4, 0xF4, 0xFF],
        "VULKAN PRESENT",
        badge_w - 16,
    );
    draw_text_clipped(
        surface,
        Point {
            x: x + 8,
            y: y + 24,
        },
        palette.muted,
        status,
        badge_w - 16,
    );
}

fn draw_text_clear_zone(surface: &mut DawnSurface<'_>, r: Rect, accent: [u8; 3]) {
    if r.w <= 0 || r.h <= 0 {
        return;
    }
    blend_rect(surface, r, rgb([0x02, 0x08, 0x0D]), 212);
    fill_rect(
        surface,
        Rect {
            x: r.x,
            y: r.y,
            w: r.w,
            h: 1,
        },
        rgb(accent),
    );
    fill_rect(
        surface,
        Rect {
            x: r.x,
            y: r.y + r.h - 1,
            w: r.w,
            h: 1,
        },
        rgb([0x12, 0x2F, 0x3B]),
    );
}

fn draw_core_stack(surface: &mut DawnSurface<'_>, core: Point, palette: DawnPalette) {
    let rings = [
        (64, rgb([0x05, 0x16, 0x20])),
        (48, rgb([0x08, 0x28, 0x32])),
        (32, rgb([0x0A, 0x3B, 0x45])),
        (16, rgb([0xD6, 0xA9, 0x43])),
    ];
    for (size, color) in rings {
        fill_rect(
            surface,
            Rect {
                x: core.x - size / 2,
                y: core.y - size / 2,
                w: size,
                h: size,
            },
            color,
        );
        fill_rect(
            surface,
            Rect {
                x: core.x - size / 2,
                y: core.y - size / 2,
                w: size,
                h: 1,
            },
            rgb(palette.accent),
        );
        fill_rect(
            surface,
            Rect {
                x: core.x - size / 2,
                y: core.y + size / 2,
                w: size,
                h: 1,
            },
            rgb(palette.cyan),
        );
    }
}

#[derive(Clone, Copy)]
struct Rect {
    x: i32,
    y: i32,
    w: i32,
    h: i32,
}

struct DawnSurface<'a> {
    buf: &'a mut [u32],
    w: usize,
    h: usize,
}

#[derive(Clone, Copy)]
struct Point {
    x: i32,
    y: i32,
}

#[derive(Clone, Copy)]
struct DawnPalette {
    title: [u8; 3],
    text: [u8; 3],
    muted: [u8; 3],
    accent: [u8; 3],
    cyan: [u8; 3],
    amber: [u8; 3],
}

#[derive(Clone, Copy)]
struct CardStyle {
    fill: u32,
    border: u32,
    accent: u32,
}

fn card_style(material: MaterialPrimitive) -> CardStyle {
    CardStyle {
        fill: rgb(material.surface),
        border: rgb(material.border),
        accent: rgb(material.highlight),
    }
}

#[derive(Clone, Copy)]
struct NodeStyle {
    color: [u8; 3],
    text: [u8; 3],
    muted: [u8; 3],
}

fn sealed_step(label: &'static str, receipt_name: &'static str) -> DawnStepStateV1 {
    visual_step(
        label,
        receipt_name,
        DawnStepStatus::Sealed,
        "guest_structured_phase",
    )
}

fn armed_step(label: &'static str, receipt_name: &'static str) -> DawnStepStateV1 {
    visual_step(
        label,
        receipt_name,
        DawnStepStatus::Armed,
        "guest_structured_phase",
    )
}

fn waiting_step(label: &'static str, receipt_name: &'static str) -> DawnStepStateV1 {
    visual_step(
        label,
        receipt_name,
        DawnStepStatus::Waiting,
        "awaiting_outer_receipt",
    )
}

fn visual_step(
    label: &'static str,
    receipt_name: &'static str,
    status: DawnStepStatus,
    source_state: &'static str,
) -> DawnStepStateV1 {
    DawnStepStateV1 {
        label,
        status,
        binding: DawnReceiptBindingV1 {
            receipt_name,
            source_state,
            source_digest_bound: true,
            same_run_bound: false,
            screenshot_only: false,
            acceptance_eligible: false,
        },
    }
}

fn draw_card(surface: &mut DawnSurface<'_>, r: Rect, style: CardStyle) {
    fill_rect(surface, r, style.fill);
    fill_rect(
        surface,
        Rect {
            x: r.x,
            y: r.y,
            w: r.w,
            h: 1,
        },
        style.border,
    );
    fill_rect(
        surface,
        Rect {
            x: r.x,
            y: r.y + r.h - 1,
            w: r.w,
            h: 1,
        },
        style.border,
    );
    fill_rect(
        surface,
        Rect {
            x: r.x,
            y: r.y,
            w: 1,
            h: r.h,
        },
        style.border,
    );
    fill_rect(
        surface,
        Rect {
            x: r.x + r.w - 1,
            y: r.y,
            w: 1,
            h: r.h,
        },
        style.border,
    );
    fill_rect(
        surface,
        Rect {
            x: r.x + 1,
            y: r.y + 1,
            w: (r.w - 2).max(0),
            h: 2,
        },
        style.accent,
    );
}

fn draw_system_vitals(surface: &mut DawnSurface<'_>, r: Rect, palette: DawnPalette) {
    if r.w <= 16 || r.h <= 16 {
        return;
    }
    let material = material::hologram_panel();
    draw_card(surface, r, card_style(material));
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 10,
            y: r.y + 10,
        },
        material.highlight,
        "SYSTEM VITALS",
        r.w - 20,
    );
    let frame = runtime::frame_pacer_receipt_snapshot();
    let damage = compositor::tile_damage_budget_receipt_snapshot();
    let scanout = compositor::direct_scanout_receipt_snapshot();
    let graphics = compositor::render_graph_v3_effect_receipt_snapshot();
    let vk14_graph = compositor::render_graph_vulkan14_contract_snapshot();
    let scene = scenegraph::dawn2_scene_graph_receipt_snapshot();
    let startup = startup_phase::startup_phase_receipt_snapshot();
    let fps = if frame.target_hz >= 100 {
        "160hz"
    } else {
        "60hz"
    };
    let latency_green_budget = runtime::latency_green_budget_us(frame.present_budget_us);
    let latency = if frame.frame_p95_us == 0 {
        "p95 wait"
    } else if !frame.acceptance_eligible && (frame.frame_p95_us as u64) > latency_green_budget {
        "p95 high"
    } else {
        "p95 ok"
    };
    let dmg = if damage.acceptance_eligible {
        "tile ok"
    } else if damage.degraded_reason == "present_summary_pending" {
        "tile"
    } else {
        "tile!"
    };
    let scn = if scene.acceptance_eligible {
        "scene ok"
    } else {
        "scene!"
    };
    let out = if scanout.direct_scanout_active {
        "out dir"
    } else if scanout.acceptance_eligible {
        "out fb"
    } else {
        "out!"
    };
    let gfx = if vk14_graph.acceptance_eligible {
        "vk14 ok"
    } else if vk14_graph.blocking_reason == "RENDER_GRAPH_V4_PLAN_MISSING" {
        "vk14 wait"
    } else if graphics.acceptance_eligible {
        "fx ok"
    } else if graphics.blocking_reason == "RENDER_GRAPH_V3_PLAN_MISSING" {
        "fx wait"
    } else {
        "fx!"
    };
    let rows = [
        ("BOOT", startup.display_label),
        ("FPS", fps),
        ("LAT", latency),
        ("DMG", dmg),
        ("GFX", gfx),
        ("OUT", out),
        ("SCN", scn),
    ];
    let mut y = r.y + 32;
    for (label, value) in rows {
        if y + 8 > r.y + r.h - 20 {
            break;
        }
        draw_text_clipped(
            surface,
            Point { x: r.x + 10, y },
            palette.muted,
            label,
            r.w - 20,
        );
        draw_text_clipped(
            surface,
            Point { x: r.x + 76, y },
            palette.text,
            value,
            r.w - 86,
        );
        y += 17;
    }
    let bar_y = r.y + r.h - 18;
    if bar_y <= r.y + 32 {
        return;
    }
    fill_rect(
        surface,
        Rect {
            x: r.x + 10,
            y: bar_y,
            w: r.w - 20,
            h: 5,
        },
        rgb(material.surface_alt),
    );
    fill_rect(
        surface,
        Rect {
            x: r.x + 10,
            y: bar_y,
            w: (r.w - 20) * 7 / 10,
            h: 5,
        },
        rgb(palette.accent),
    );
}

fn draw_reactor_graph(surface: &mut DawnSurface<'_>, r: Rect, palette: DawnPalette) {
    if r.w <= 16 || r.h <= 16 {
        return;
    }
    let material = material::deep_space();
    draw_card(surface, r, card_style(material));
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 10,
            y: r.y + 10,
        },
        palette.amber,
        "CENTRAL REACTOR",
        r.w - 20,
    );
    let cx = r.x + r.w / 2;
    let cy = r.y + (r.h * 52 / 100);
    let nodes = [
        ("Core", cx, cy - r.h / 4),
        ("Cap", cx - r.w / 3, cy - r.h / 10),
        ("UI", cx + r.w / 3, cy - r.h / 10),
        ("Proof", cx - r.w / 4, cy + r.h / 6),
        ("Auto", cx + r.w / 4, cy + r.h / 6),
        ("Live", cx, cy + r.h / 3),
    ];
    for i in 1..nodes.len() {
        draw_line(
            surface,
            Point {
                x: nodes[0].1,
                y: nodes[0].2,
            },
            Point {
                x: nodes[i].1,
                y: nodes[i].2,
            },
            rgb([0x1E, 0x6F, 0x7C]),
        );
    }
    draw_line(
        surface,
        Point {
            x: nodes[3].1,
            y: nodes[3].2,
        },
        Point {
            x: nodes[5].1,
            y: nodes[5].2,
        },
        rgb([0x4D, 0xB9, 0xA8]),
    );
    draw_line(
        surface,
        Point {
            x: nodes[4].1,
            y: nodes[4].2,
        },
        Point {
            x: nodes[5].1,
            y: nodes[5].2,
        },
        rgb([0x4D, 0xB9, 0xA8]),
    );
    for (idx, (name, x, y)) in nodes.iter().enumerate() {
        let c = if idx == 0 {
            palette.amber
        } else if idx == 5 {
            palette.accent
        } else {
            palette.cyan
        };
        draw_node(
            surface,
            Point { x: *x, y: *y },
            name,
            NodeStyle {
                color: c,
                text: palette.text,
                muted: palette.muted,
            },
        );
    }
    draw_capability_flow(
        surface,
        Rect {
            x: r.x + 10,
            y: r.y + r.h - 32,
            w: r.w - 20,
            h: 24,
        },
        palette,
    );
}

fn draw_cyberspace_field(surface: &mut DawnSurface<'_>, r: Rect, palette: DawnPalette) {
    if r.w <= 16 || r.h <= 16 {
        return;
    }
    draw_text_clipped(
        surface,
        Point { x: r.x, y: r.y },
        palette.accent,
        "CYBERSPACE RENDERER FIELD",
        r.w,
    );
    draw_text_clipped(
        surface,
        Point {
            x: r.x,
            y: r.y + 18,
        },
        palette.muted,
        "bounded orbit camera | depth-sorted proof graph | screenshot_is_proof=false",
        r.w,
    );

    let cx = r.x + r.w / 2;
    let horizon_y = r.y + r.h / 3 + 16;
    let bottom_y = r.y + r.h - 54;
    let vp = Point {
        x: cx,
        y: horizon_y,
    };
    for idx in 0..13 {
        let x = r.x + 20 + (r.w - 40) * idx / 12;
        draw_line(
            surface,
            Point { x, y: bottom_y },
            vp,
            rgb([0x12, 0x48, 0x57]),
        );
    }
    for depth in 0..9 {
        let y = bottom_y - (bottom_y - horizon_y) * depth / 9;
        let inset = (r.w / 2 - 28) * depth / 9;
        draw_line(
            surface,
            Point {
                x: r.x + 18 + inset,
                y,
            },
            Point {
                x: r.x + r.w - 18 - inset,
                y,
            },
            rgb([0x17, 0x57, 0x67]),
        );
    }

    let panels = [
        (
            "DAWN",
            Rect {
                x: cx - 70,
                y: horizon_y + 34,
                w: 140,
                h: 56,
            },
            palette.amber,
        ),
        (
            "PROOF",
            Rect {
                x: cx - r.w / 3,
                y: horizon_y + 92,
                w: 132,
                h: 50,
            },
            palette.cyan,
        ),
        (
            "RENDER",
            Rect {
                x: cx + r.w / 3 - 132,
                y: horizon_y + 96,
                w: 132,
                h: 50,
            },
            palette.accent,
        ),
        (
            "INPUT",
            Rect {
                x: cx - 210,
                y: bottom_y - 56,
                w: 126,
                h: 46,
            },
            palette.cyan,
        ),
        (
            "RECEIPT",
            Rect {
                x: cx + 84,
                y: bottom_y - 56,
                w: 142,
                h: 46,
            },
            palette.accent,
        ),
    ];
    for idx in 1..panels.len() {
        let from = Point {
            x: panels[0].1.x + panels[0].1.w / 2,
            y: panels[0].1.y + panels[0].1.h / 2,
        };
        let to = Point {
            x: panels[idx].1.x + panels[idx].1.w / 2,
            y: panels[idx].1.y + panels[idx].1.h / 2,
        };
        draw_line(surface, from, to, rgb([0x34, 0x8C, 0x94]));
    }
    for (label, rect, color) in panels {
        draw_cyberspace_panel(surface, rect, label, color, palette);
    }
    draw_capability_flow(
        surface,
        Rect {
            x: r.x + 10,
            y: r.y + r.h - 32,
            w: r.w - 20,
            h: 24,
        },
        palette,
    );
}

fn draw_cyberspace_panel(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    label: &str,
    color: [u8; 3],
    palette: DawnPalette,
) {
    fill_rect(
        surface,
        Rect {
            x: r.x + 8,
            y: r.y + 8,
            w: r.w,
            h: r.h,
        },
        rgb([0x03, 0x0C, 0x14]),
    );
    fill_rect(surface, r, rgb([0x07, 0x14, 0x1D]));
    draw_line(
        surface,
        Point { x: r.x, y: r.y },
        Point {
            x: r.x + r.w,
            y: r.y,
        },
        rgb(color),
    );
    draw_line(
        surface,
        Point { x: r.x, y: r.y },
        Point {
            x: r.x,
            y: r.y + r.h,
        },
        rgb([0x1D, 0x5D, 0x6A]),
    );
    draw_line(
        surface,
        Point {
            x: r.x + r.w,
            y: r.y,
        },
        Point {
            x: r.x + r.w + 8,
            y: r.y + 8,
        },
        rgb([0x1D, 0x5D, 0x6A]),
    );
    draw_line(
        surface,
        Point {
            x: r.x,
            y: r.y + r.h,
        },
        Point {
            x: r.x + 8,
            y: r.y + r.h + 8,
        },
        rgb([0x1D, 0x5D, 0x6A]),
    );
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 10,
            y: r.y + 10,
        },
        palette.text,
        label,
        r.w - 20,
    );
}

fn draw_capability_flow(surface: &mut DawnSurface<'_>, r: Rect, palette: DawnPalette) {
    if r.w <= 20 || r.h <= 4 {
        return;
    }
    let labels = ["intent", "cap", "effect", "rcpt"];
    let gap = 4;
    let segment_w = ((r.w - gap * 3) / 4).max(18);
    let mut x = r.x;
    for (idx, label) in labels.iter().enumerate() {
        let color = if idx == labels.len() - 1 {
            palette.accent
        } else {
            palette.cyan
        };
        fill_rect(
            surface,
            Rect {
                x,
                y: r.y,
                w: segment_w,
                h: r.h,
            },
            rgb([0x0A, 0x1A, 0x24]),
        );
        fill_rect(
            surface,
            Rect {
                x,
                y: r.y,
                w: segment_w,
                h: 2,
            },
            rgb(color),
        );
        draw_text_clipped(
            surface,
            Point {
                x: x + 3,
                y: r.y + 7,
            },
            palette.muted,
            label,
            segment_w - 6,
        );
        x += segment_w + gap;
    }
}

fn draw_node(surface: &mut DawnSurface<'_>, pos: Point, label: &str, style: NodeStyle) {
    fill_rect(
        surface,
        Rect {
            x: pos.x - 5,
            y: pos.y - 5,
            w: 11,
            h: 11,
        },
        rgb(style.color),
    );
    fill_rect(
        surface,
        Rect {
            x: pos.x - 3,
            y: pos.y - 3,
            w: 7,
            h: 7,
        },
        rgb([0x06, 0x0B, 0x10]),
    );
    blend_rect(
        surface,
        Rect {
            x: pos.x - 44,
            y: pos.y + 7,
            w: 88,
            h: 18,
        },
        rgb([0x02, 0x08, 0x0D]),
        192,
    );
    draw_text_clipped(
        surface,
        Point {
            x: pos.x - 40,
            y: pos.y + 10,
        },
        style.text,
        label,
        80,
    );
    let _ = style.muted;
}

fn draw_proof_boundary(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    state: &DawnZeroStateV1,
    palette: DawnPalette,
) {
    if r.w <= 16 || r.h <= 16 {
        return;
    }
    let material = material::proof_surface();
    draw_card(surface, r, card_style(material));
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 10,
            y: r.y + 10,
        },
        material.highlight,
        "PROOF BOUNDARY",
        r.w - 20,
    );
    let metrics = text::metrics_for_size(TextSize::Px12);
    let rows = [
        (ProofIconKind::StructuredReceipt, "visual", "receipt"),
        (ProofIconKind::ScreenshotRejected, "shot", "not proof"),
        (ProofIconKind::DiagnosticFallback, "serial", "diag"),
        (ProofIconKind::ReleaseParked, "release", "false"),
    ];
    let mut y = r.y + 30;
    for (icon_kind, label, value) in rows {
        if y + 8 > r.y + r.h - 16 {
            break;
        }
        draw_proof_icon(
            surface,
            Point { x: r.x + 10, y },
            palette.accent,
            text::proof_icon(icon_kind),
        );
        draw_text_clipped(
            surface,
            Point { x: r.x + 23, y },
            palette.muted,
            label,
            r.w - 33,
        );
        draw_text_clipped(
            surface,
            Point {
                x: r.x + (r.w * 56 / 100).max(72),
                y,
            },
            palette.accent,
            value,
            r.w * 44 / 100 - 12,
        );
        y += metrics.line_height_px as i32 + 3;
    }
    let accepted = state
        .steps
        .iter()
        .filter(|step| step.status == DawnStepStatus::Accepted)
        .count();
    if y + 8 <= r.y + r.h - 8 {
        draw_proof_icon(
            surface,
            Point { x: r.x + 10, y },
            if accepted == 0 {
                palette.amber
            } else {
                palette.accent
            },
            text::proof_icon(if accepted == 0 {
                ProofIconKind::Blocked
            } else {
                ProofIconKind::Accepted
            }),
        );
        draw_text_clipped(
            surface,
            Point { x: r.x + 23, y },
            palette.amber,
            "accepted",
            r.w - 33,
        );
        draw_text_clipped(
            surface,
            Point {
                x: r.x + (r.w * 56 / 100).max(72),
                y,
            },
            palette.text,
            if accepted == 0 { "0/9" } else { ">=1/9" },
            r.w * 44 / 100 - 12,
        );
    }
}

fn draw_blocker_posture(surface: &mut DawnSurface<'_>, r: Rect, palette: DawnPalette) {
    if r.w <= 16 || r.h <= 16 {
        return;
    }
    let material = material::warning_surface();
    draw_card(surface, r, card_style(material));
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 10,
            y: r.y + 10,
        },
        material.highlight,
        "BLOCKER POSTURE",
        r.w - 20,
    );
    let feed = autogenesis_feed::dawn_autogenesis_feed_receipt_snapshot();
    let goal = if feed.acceptance_eligible {
        "goal 11/13"
    } else {
        "feed wait"
    };
    let target = if feed.target_health == "live" {
        "target live"
    } else {
        "target load"
    };
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 10,
            y: r.y + 31,
        },
        palette.accent,
        feed.autopilot_stage_label,
        r.w - 20,
    );
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 10,
            y: r.y + 46,
        },
        palette.text,
        goal,
        r.w - 20,
    );
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 10,
            y: r.y + 61,
        },
        palette.muted,
        target,
        r.w - 20,
    );
    let palette_valid = command_palette::command_palette_receipts_all_valid(
        command_palette::command_palette_entries(),
    );
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 10,
            y: r.y + 78,
        },
        palette.accent,
        if palette_valid {
            "cand diag"
        } else {
            "cand block"
        },
        r.w - 20,
    );
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 10,
            y: r.y + 95,
        },
        palette.muted,
        "rel parked",
        r.w - 20,
    );
}

fn draw_compact_cockpit(surface: &mut DawnSurface<'_>, r: Rect, palette: DawnPalette) {
    draw_card(surface, r, card_style(material::warning_surface()));
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 10,
            y: r.y + 10,
        },
        palette.amber,
        "DAWN 2.0 COMPACT COCKPIT",
        r.w - 20,
    );
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 10,
            y: r.y + 30,
        },
        palette.text,
        "reactor | vitals | proof boundary | blocker",
        r.w - 20,
    );
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 10,
            y: r.y + 47,
        },
        palette.accent,
        "visual_receipt required; screenshot_is_proof=false",
        r.w - 20,
    );
}

fn draw_checklist(
    surface: &mut DawnSurface<'_>,
    r: Rect,
    state: &DawnZeroStateV1,
    palette: DawnPalette,
) {
    draw_card(
        surface,
        r,
        CardStyle {
            fill: rgb([0x09, 0x0F, 0x16]),
            border: rgb([0x20, 0x34, 0x42]),
            accent: rgb(palette.accent),
        },
    );
    draw_text_clipped(
        surface,
        Point {
            x: r.x + 10,
            y: r.y + 10,
        },
        palette.amber,
        "DAWN SEQUENCE",
        r.w - 20,
    );
    let mut y = r.y + 31;
    let step_h = if r.h < 220 { 14 } else { 17 };
    for step in state.steps.iter() {
        if y + 10 > r.y + r.h - 12 {
            break;
        }
        let c = match step.status {
            DawnStepStatus::Accepted | DawnStepStatus::Sealed => palette.accent,
            DawnStepStatus::Armed => [0x4D, 0xD7, 0xE6],
            DawnStepStatus::Waiting | DawnStepStatus::Pending => palette.text,
            DawnStepStatus::Invalid => [0xFF, 0x6B, 0x6B],
        };
        draw_text_clipped(
            surface,
            Point { x: r.x + 10, y },
            c,
            step.status.marker(),
            50,
        );
        draw_text_clipped(surface, Point { x: r.x + 58, y }, c, step.label, r.w - 68);
        y += step_h;
    }
    if y + 18 < r.y + r.h {
        draw_text_clipped(
            surface,
            Point {
                x: r.x + 10,
                y: r.y + r.h - 24,
            },
            palette.muted,
            "visual != acceptance",
            r.w - 20,
        );
    }
}

fn draw_timeline(surface: &mut DawnSurface<'_>, r: Rect, palette: DawnPalette) {
    let labels = [
        "QMP", "KLOG3", "STATE", "ACT", "PATCH", "BOOT", "SCORE", "ROLLBK",
    ];
    let gap = 4;
    let card_w = ((r.w - gap * ((labels.len() as i32) - 1)) / labels.len() as i32).max(32);
    let mut x = r.x;
    for (idx, label) in labels.iter().enumerate() {
        let color = if idx == labels.len() - 1 {
            palette.amber
        } else {
            palette.accent
        };
        fill_rect(
            surface,
            Rect {
                x,
                y: r.y,
                w: card_w,
                h: r.h,
            },
            rgb([0x0B, 0x13, 0x1D]),
        );
        fill_rect(
            surface,
            Rect {
                x,
                y: r.y,
                w: card_w,
                h: 2,
            },
            rgb(color),
        );
        draw_text_clipped(
            surface,
            Point {
                x: x + 5,
                y: r.y + 8,
            },
            palette.muted,
            label,
            card_w - 10,
        );
        x += card_w + gap;
    }
}

fn draw_line(surface: &mut DawnSurface<'_>, from: Point, to: Point, color: u32) {
    let mut x0 = from.x;
    let mut y0 = from.y;
    let dx = (to.x - x0).abs();
    let sx = if x0 < to.x { 1 } else { -1 };
    let dy = -(to.y - y0).abs();
    let sy = if y0 < to.y { 1 } else { -1 };
    let mut err = dx + dy;
    loop {
        fill_rect(
            surface,
            Rect {
                x: x0,
                y: y0,
                w: 2,
                h: 2,
            },
            color,
        );
        if x0 == to.x && y0 == to.y {
            break;
        }
        let e2 = err * 2;
        if e2 >= dy {
            err += dy;
            x0 += sx;
        }
        if e2 <= dx {
            err += dx;
            y0 += sy;
        }
    }
}

#[inline]
fn mix_rgb(a: [u8; 3], b: [u8; 3], t: u8) -> [u8; 3] {
    let t = t as u16;
    let inv = 255u16 - t;
    [
        (((a[0] as u16) * inv + (b[0] as u16) * t) / 255) as u8,
        (((a[1] as u16) * inv + (b[1] as u16) * t) / 255) as u8,
        (((a[2] as u16) * inv + (b[2] as u16) * t) / 255) as u8,
    ]
}

fn draw_text(buf: &mut [u32], w: usize, h: usize, x: i32, y: i32, fg: [u8; 3], text: &str) {
    let style = FontRunStyleV1::body(fg);
    let _ = text::render_text_run_rgba(buf, w, h, x, y, style, text, w as i32 - x);
}

fn draw_text_clipped(
    surface: &mut DawnSurface<'_>,
    pos: Point,
    fg: [u8; 3],
    text: &str,
    max_w: i32,
) {
    if max_w <= 0 {
        return;
    }
    let style = FontRunStyleV1::body(fg);
    let _ = text::render_text_run_rgba(
        surface.buf,
        surface.w,
        surface.h,
        pos.x,
        pos.y,
        style,
        text,
        max_w,
    );
}

fn draw_title_text_clipped(
    surface: &mut DawnSurface<'_>,
    pos: Point,
    fg: [u8; 3],
    text: &str,
    max_w: i32,
) {
    if max_w <= 0 {
        return;
    }
    let mut style = FontRunStyleV1::title(fg);
    style.size = TextSize::Px20;
    let _ = text::render_text_run_rgba(
        surface.buf,
        surface.w,
        surface.h,
        pos.x,
        pos.y,
        style,
        text,
        max_w,
    );
}

fn draw_proof_icon(surface: &mut DawnSurface<'_>, pos: Point, fg: [u8; 3], icon: ProofIconV1) {
    let color = rgb(fg);
    for (ry, rowbits) in icon.bitmap_8x8.iter().enumerate() {
        let mut mask = 0b1000_0000u8;
        for rx in 0..8 {
            if (rowbits & mask) != 0 {
                fill_rect(
                    surface,
                    Rect {
                        x: pos.x + rx,
                        y: pos.y + ry as i32,
                        w: 1,
                        h: 1,
                    },
                    color,
                );
            }
            mask >>= 1;
        }
    }
}

// ---------------------------------------------------------------------------
// Surface damage
//
// The product surface is drawn by `ui::shell`. What remains here is the
// damage vocabulary its refresh reports to the compositor.
// ---------------------------------------------------------------------------

pub const DAWN_DIRTY_MAX_RECTS: usize = 8;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DawnDirtyRectV1 {
    pub x: i32,
    pub y: i32,
    pub w: i32,
    pub h: i32,
}

/// Rectangles (surface-relative) that changed in one shell refresh.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct DawnDirtySetV1 {
    pub rects: [DawnDirtyRectV1; DAWN_DIRTY_MAX_RECTS],
    pub count: usize,
    /// Pixels the refresh rewrote (before rectangle merging).
    pub dirty_px: usize,
}

impl DawnDirtySetV1 {
    pub fn full(w: usize, h: usize) -> Self {
        let mut set = Self::default();
        set.rects[0] = DawnDirtyRectV1 {
            x: 0,
            y: 0,
            w: w.min(i32::MAX as usize) as i32,
            h: h.min(i32::MAX as usize) as i32,
        };
        set.count = 1;
        set.dirty_px = w.saturating_mul(h);
        set
    }

    pub fn as_slice(&self) -> &[DawnDirtyRectV1] {
        &self.rects[..self.count.min(DAWN_DIRTY_MAX_RECTS)]
    }
}
