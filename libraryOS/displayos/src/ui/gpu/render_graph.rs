#![allow(dead_code)]

use crate::drivers::framebuffer::ClipRect;
use abi::gsp::{GspAlphaMode, GspRenderItem, GspTransform};
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use spin::Mutex;

pub const MAX_GRAPH_ITEMS: usize = 32;
pub const MAX_GRAPH_DAMAGE: usize = 16;
pub const RENDER_GRAPH_SCHEMA_V2: &str = "kagiroi.render_graph.v2";
pub const RENDER_GRAPH_SCHEMA_V3: &str = "kagiroi.render_graph.v3";
pub const RENDER_GRAPH_SCHEMA_V4: &str = "kagiroi.render_graph.v4";
pub const RENDER_GRAPH_SCHEMA_V5: &str = "kagiroi.render_graph.v5";
pub const RENDER_TASK_WITNESS_SCHEMA_V1: &str = "kagiroi.render_task_witness.v1";
pub const RENDER_GRAPH_V3_EFFECT_RECEIPT_SCHEMA_V1: &str =
    "kagiroi.displayos.render_graph_v3_effect_receipt.v1";
pub const RENDER_GRAPH_VULKAN14_CONTRACT_SCHEMA_V1: &str =
    "kagiroi.displayos.render_graph_vulkan14_contract.v1";
pub const RENDER_GRAPH_V5_ENGINE_RECEIPT_SCHEMA_V1: &str =
    "kagiroi.displayos.render_graph_v5_engine_receipt.v1";
pub const RENDER_GRAPH_V5_EXECUTION_RECEIPT_SCHEMA_V1: &str =
    "kagiroi.displayos.render_graph_v5_execution_receipt.v1";

const EFFECT_MODE_OFF: u32 = 0;
const EFFECT_MODE_LOW: u32 = 1;
const EFFECT_MODE_HIGH: u32 = 2;
const PASS_COMPOSE: u32 = 1 << 0;
const PASS_COLOR_MANAGED: u32 = 1 << 1;
const PASS_GPU_EFFECTS: u32 = 1 << 2;
const PASS_SCENE3D: u32 = 1 << 3;
const MAX_VULKAN14_TILE_AREA_PX: u32 = 512 * 512;
const PASS_V5_LAYOUT: u32 = 1 << 0;
const PASS_V5_MATERIAL_RESOLVE: u32 = 1 << 1;
const PASS_V5_DESKTOP_2D: u32 = 1 << 2;
const PASS_V5_CYBERSPACE_3D: u32 = 1 << 3;
const PASS_V5_TRANSITION: u32 = 1 << 4;
const PASS_V5_COLOR_MANAGE: u32 = 1 << 5;
const PASS_V5_PRESENT: u32 = 1 << 6;
pub const PASS_V5_REQUIRED_MASK: u32 = PASS_V5_LAYOUT
    | PASS_V5_MATERIAL_RESOLVE
    | PASS_V5_DESKTOP_2D
    | PASS_V5_CYBERSPACE_3D
    | PASS_V5_TRANSITION
    | PASS_V5_COLOR_MANAGE
    | PASS_V5_PRESENT;

const ZERO_ITEM: GspRenderItem = GspRenderItem {
    surface_id: 0,
    buffer_id: 0,
    dst_x: 0,
    dst_y: 0,
    dst_w: 0,
    dst_h: 0,
    z: 0,
    transform: GspTransform::Identity as u32,
    alpha_mode: GspAlphaMode::None as u32,
    reserved0: 0,
};

const ZERO_RECT: ClipRect = ClipRect {
    x: 0,
    y: 0,
    w: 0,
    h: 0,
};

#[derive(Clone, Copy)]
pub struct RenderTaskWitness {
    pub run_id: u64,
    pub task_id: u32,
    pub surface_id: u64,
    pub buffer_id: u64,
    pub gsp_frame_id: u64,
    pub surf_epoch: u64,
    pub prepare_order: u32,
    pub execute_order: u32,
    pub commit_order: u32,
    pub direct_scanout: bool,
    pub same_run: bool,
    pub accepted: bool,
}

impl RenderTaskWitness {
    pub const fn empty() -> Self {
        Self {
            run_id: 0,
            task_id: 0,
            surface_id: 0,
            buffer_id: 0,
            gsp_frame_id: 0,
            surf_epoch: 0,
            prepare_order: 0,
            execute_order: 0,
            commit_order: 0,
            direct_scanout: false,
            same_run: false,
            accepted: false,
        }
    }
}

#[derive(Clone, Copy)]
pub struct RenderGraphV2Proof {
    pub task_count: u32,
    pub accepted_count: u32,
    pub prepare_in_order: bool,
    pub execute_unique: bool,
    pub commit_in_order: bool,
    pub same_run_bound: bool,
    pub accepted: bool,
    pub primary_blocker: &'static str,
}

impl RenderGraphV2Proof {
    pub const fn empty() -> Self {
        Self {
            task_count: 0,
            accepted_count: 0,
            prepare_in_order: true,
            execute_unique: true,
            commit_in_order: true,
            same_run_bound: true,
            accepted: true,
            primary_blocker: "not_applicable",
        }
    }
}

#[derive(Clone, Copy)]
pub struct RenderGraphPlan {
    pub run_id: u64,
    pub item_count: usize,
    pub damage_count: usize,
    pub direct_scanout: bool,
    pub force_full: bool,
    pub pass_mask: u32,
    pub colorspace: u32,
    pub hdr_eotf: u32,
    pub effect_mode: u32,
    pub scene3d_mode: u32,
    pub native_ui: bool,
    pub v2_proof: RenderGraphV2Proof,
    pub witnesses: [RenderTaskWitness; MAX_GRAPH_ITEMS],
    pub items: [GspRenderItem; MAX_GRAPH_ITEMS],
    pub damage: [ClipRect; MAX_GRAPH_DAMAGE],
}

impl RenderGraphPlan {
    pub const fn empty() -> Self {
        Self {
            run_id: 0,
            item_count: 0,
            damage_count: 0,
            direct_scanout: false,
            force_full: false,
            pass_mask: 0,
            colorspace: 0,
            hdr_eotf: 0,
            effect_mode: 0,
            scene3d_mode: 0,
            native_ui: false,
            v2_proof: RenderGraphV2Proof::empty(),
            witnesses: [RenderTaskWitness::empty(); MAX_GRAPH_ITEMS],
            items: [ZERO_ITEM; MAX_GRAPH_ITEMS],
            damage: [ZERO_RECT; MAX_GRAPH_DAMAGE],
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderGraphV3EffectReceiptInputV1 {
    pub run_id: u64,
    pub item_count: u16,
    pub damage_count: u16,
    pub pass_mask: u32,
    pub colorspace: u32,
    pub hdr_eotf: u32,
    pub effect_mode: u32,
    pub scene3d_mode: u32,
    pub native_ui: bool,
    pub direct_scanout: bool,
    pub force_full: bool,
    pub damage_inflate_px: u16,
    pub effect_budget_us: u64,
    pub frame_budget_us: u64,
    pub render_task_same_run: bool,
    pub render_task_acceptance: bool,
    pub screenshot_only_claim: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderGraphV3EffectReceiptV1 {
    pub schema: &'static str,
    pub graph_schema: &'static str,
    pub run_id: u64,
    pub item_count: u16,
    pub damage_count: u16,
    pub pass_mask: u32,
    pub colorspace: u32,
    pub hdr_eotf: u32,
    pub effect_mode: u32,
    pub scene3d_mode: u32,
    pub native_ui: bool,
    pub direct_scanout: bool,
    pub force_full: bool,
    pub compose_pass_present: bool,
    pub gpu_effect_pass_present: bool,
    pub color_managed_pass_present: bool,
    pub scene3d_pass_present: bool,
    pub damage_inflate_px: u16,
    pub effect_budget_us: u64,
    pub frame_budget_us: u64,
    pub damage_budget_bounded: bool,
    pub frame_budget_bounded: bool,
    pub render_task_same_run: bool,
    pub render_task_acceptance: bool,
    pub screenshot_is_proof: bool,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
    pub blocking_reason: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderGraphVulkan14ContractInputV1 {
    pub run_id: u64,
    pub item_count: u16,
    pub damage_count: u16,
    pub pass_mask: u32,
    pub color_attachment_count: u8,
    pub depth_attachment_count: u8,
    pub transient_attachment_count: u8,
    pub tile_pass_count: u16,
    pub max_tile_area_px: u32,
    pub dynamic_rendering: bool,
    pub explicit_sync: bool,
    pub timeline_semaphore: bool,
    pub descriptor_indexing: bool,
    pub descriptor_digest_bound: bool,
    pub tile_damage_bound: bool,
    pub native_ui_pass: bool,
    pub render_task_same_run: bool,
    pub render_task_acceptance: bool,
    pub legacy_renderpass_required: bool,
    pub implicit_global_barrier: bool,
    pub host_only_claim: bool,
    pub screenshot_only_claim: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderGraphVulkan14ContractV1 {
    pub schema: &'static str,
    pub graph_schema: &'static str,
    pub api_model: &'static str,
    pub renderpass_model: &'static str,
    pub sync_model: &'static str,
    pub descriptor_model: &'static str,
    pub run_id: u64,
    pub item_count: u16,
    pub damage_count: u16,
    pub pass_mask: u32,
    pub color_attachment_count: u8,
    pub depth_attachment_count: u8,
    pub transient_attachment_count: u8,
    pub tile_pass_count: u16,
    pub max_tile_area_px: u32,
    pub compose_pass_present: bool,
    pub dynamic_rendering: bool,
    pub explicit_sync: bool,
    pub timeline_semaphore: bool,
    pub descriptor_indexing: bool,
    pub descriptor_digest_bound: bool,
    pub tile_damage_bound: bool,
    pub native_ui_pass: bool,
    pub render_task_same_run: bool,
    pub render_task_acceptance: bool,
    pub legacy_renderpass_required: bool,
    pub implicit_global_barrier: bool,
    pub host_only_claim: bool,
    pub screenshot_is_proof: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub blocking_reason: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderGraphV5EngineInputV1 {
    pub run_id: u64,
    pub item_count: u16,
    pub damage_count: u16,
    pub pass_mask: u32,
    pub design_tokens_digest_bound: bool,
    pub scene_graph_digest_bound: bool,
    pub material_resolve_bound: bool,
    pub product_surface_default: bool,
    pub diagnostic_surface_hidden: bool,
    pub font_system_bound: bool,
    pub font_alpha_blended: bool,
    pub glyph_metrics_stable: bool,
    pub cyberspace_renderer_bound: bool,
    pub visual_qa_bound: bool,
    pub gpu_path_bound: bool,
    pub cpu_fallback_bound: bool,
    pub cpu_fallback_overclaim: bool,
    pub screenshot_only_claim: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderGraphV5EngineReceiptV1 {
    pub schema: &'static str,
    pub graph_schema: &'static str,
    pub run_id: u64,
    pub item_count: u16,
    pub damage_count: u16,
    pub pass_mask: u32,
    pub layout_pass_present: bool,
    pub material_resolve_pass_present: bool,
    pub desktop_2d_pass_present: bool,
    pub cyberspace_3d_pass_present: bool,
    pub transition_pass_present: bool,
    pub color_manage_pass_present: bool,
    pub present_pass_present: bool,
    pub design_tokens_digest_bound: bool,
    pub scene_graph_digest_bound: bool,
    pub material_resolve_bound: bool,
    pub product_surface_default: bool,
    pub diagnostic_surface_hidden: bool,
    pub font_system_bound: bool,
    pub font_alpha_blended: bool,
    pub glyph_metrics_stable: bool,
    pub cyberspace_renderer_bound: bool,
    pub visual_qa_bound: bool,
    pub gpu_path_bound: bool,
    pub cpu_fallback_bound: bool,
    pub screenshot_is_proof: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub blocking_reason: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderGraphV5ExecutionInputV1 {
    pub run_id: u64,
    pub pass_mask: u32,
    pub pass_count: u8,
    pub dependency_edge_count: u8,
    pub resource_count: u8,
    pub barrier_count: u8,
    pub command_buffer_bound: bool,
    pub resource_lifetime_bound: bool,
    pub barrier_order_bound: bool,
    pub damage_scope_bound: bool,
    pub backend_split_bound: bool,
    pub telemetry_bound: bool,
    pub screenshot_only_claim: bool,
    pub release_proof: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RenderGraphV5ExecutionReceiptV1 {
    pub schema: &'static str,
    pub graph_schema: &'static str,
    pub run_id: u64,
    pub pass_mask: u32,
    pub pass_count: u8,
    pub dependency_edge_count: u8,
    pub resource_count: u8,
    pub barrier_count: u8,
    pub all_required_passes_present: bool,
    pub command_buffer_bound: bool,
    pub resource_lifetime_bound: bool,
    pub barrier_order_bound: bool,
    pub damage_scope_bound: bool,
    pub backend_split_bound: bool,
    pub telemetry_bound: bool,
    pub screenshot_is_proof: bool,
    pub release_proof: bool,
    pub acceptance_eligible: bool,
    pub blocking_reason: &'static str,
}

static LAST_PLAN: Mutex<RenderGraphPlan> = Mutex::new(RenderGraphPlan::empty());
static GRAPH_FRAMES: AtomicU64 = AtomicU64::new(0);
static GRAPH_LAST_ITEM_COUNT: AtomicU32 = AtomicU32::new(0);
static GRAPH_LAST_DAMAGE_COUNT: AtomicU32 = AtomicU32::new(0);
static GRAPH_LAST_DIRECT: AtomicBool = AtomicBool::new(false);
static GRAPH_LAST_FORCE_FULL: AtomicBool = AtomicBool::new(false);
static GRAPH_LAST_PASS_MASK: AtomicU32 = AtomicU32::new(0);
static GRAPH_LAST_COLORSPACE: AtomicU32 = AtomicU32::new(0);
static GRAPH_LAST_HDR_EOTF: AtomicU32 = AtomicU32::new(0);
static GRAPH_LAST_ACCEPTED_TASKS: AtomicU32 = AtomicU32::new(0);
static GRAPH_LAST_BLOCKER: AtomicU32 = AtomicU32::new(0);
static GRAPH_WITNESS_LOGS: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy)]
pub struct RenderGraphPipeline {
    pub pass_mask: u32,
    pub colorspace: u32,
    pub hdr_eotf: u32,
    pub effect_mode: u32,
    pub scene3d_mode: u32,
    pub native_ui: bool,
}

impl RenderGraphPipeline {
    pub const fn empty() -> Self {
        Self {
            pass_mask: 0,
            colorspace: 0,
            hdr_eotf: 0,
            effect_mode: 0,
            scene3d_mode: 0,
            native_ui: false,
        }
    }
}

pub fn compose_plan(
    items: &[GspRenderItem],
    damage: &[ClipRect],
    direct_scanout: bool,
    force_full: bool,
    pipeline: RenderGraphPipeline,
) -> RenderGraphPlan {
    let mut plan = RenderGraphPlan::empty();
    let item_count = items.len().min(MAX_GRAPH_ITEMS);
    for (idx, item) in items.iter().take(item_count).enumerate() {
        plan.items[idx] = *item;
    }
    let damage_count = damage.len().min(MAX_GRAPH_DAMAGE);
    for (idx, rect) in damage.iter().take(damage_count).enumerate() {
        plan.damage[idx] = *rect;
    }
    plan.item_count = item_count;
    plan.damage_count = damage_count;
    plan.direct_scanout = direct_scanout;
    plan.force_full = force_full;
    plan.pass_mask = pipeline.pass_mask;
    plan.colorspace = pipeline.colorspace;
    plan.hdr_eotf = pipeline.hdr_eotf;
    plan.effect_mode = pipeline.effect_mode;
    plan.scene3d_mode = pipeline.scene3d_mode;
    plan.native_ui = pipeline.native_ui;
    plan.v2_proof = validate_witnesses(&plan.witnesses[..plan.item_count], false);
    plan
}

pub fn publish_plan(plan: &RenderGraphPlan) {
    let mut plan = *plan;
    plan.run_id = GRAPH_FRAMES.load(Ordering::Relaxed).wrapping_add(1).max(1);
    plan.witnesses = build_witnesses(
        plan.run_id,
        &plan.items[..plan.item_count],
        plan.direct_scanout,
    );
    plan.v2_proof = validate_witnesses(&plan.witnesses[..plan.item_count], false);
    *LAST_PLAN.lock() = plan;
    GRAPH_FRAMES.fetch_add(1, Ordering::Relaxed);
    GRAPH_LAST_ITEM_COUNT.store(plan.item_count as u32, Ordering::Relaxed);
    GRAPH_LAST_DAMAGE_COUNT.store(plan.damage_count as u32, Ordering::Relaxed);
    GRAPH_LAST_DIRECT.store(plan.direct_scanout, Ordering::Relaxed);
    GRAPH_LAST_FORCE_FULL.store(plan.force_full, Ordering::Relaxed);
    GRAPH_LAST_PASS_MASK.store(plan.pass_mask, Ordering::Relaxed);
    GRAPH_LAST_COLORSPACE.store(plan.colorspace, Ordering::Relaxed);
    GRAPH_LAST_HDR_EOTF.store(plan.hdr_eotf, Ordering::Relaxed);
    GRAPH_LAST_ACCEPTED_TASKS.store(plan.v2_proof.accepted_count, Ordering::Relaxed);
    GRAPH_LAST_BLOCKER.store(
        blocker_code(plan.v2_proof.primary_blocker),
        Ordering::Relaxed,
    );
}

pub fn last_plan() -> RenderGraphPlan {
    *LAST_PLAN.lock()
}

pub fn bind_gsp_frame(frame_id: u64, items: &[GspRenderItem]) -> RenderGraphV2Proof {
    let mut plan = LAST_PLAN.lock();
    let count = plan.item_count.min(MAX_GRAPH_ITEMS);
    for witness in plan.witnesses.iter_mut().take(count) {
        let matched = items.iter().any(|item| {
            item.surface_id == witness.surface_id && item.buffer_id == witness.buffer_id
        });
        if matched {
            witness.gsp_frame_id = frame_id;
            witness.same_run = witness.run_id != 0
                && witness.surf_epoch == witness.run_id
                && witness.surface_id == witness.buffer_id;
            witness.accepted = witness.same_run;
        }
    }
    plan.v2_proof = validate_witnesses(&plan.witnesses[..count], true);
    GRAPH_LAST_ACCEPTED_TASKS.store(plan.v2_proof.accepted_count, Ordering::Relaxed);
    GRAPH_LAST_BLOCKER.store(
        blocker_code(plan.v2_proof.primary_blocker),
        Ordering::Relaxed,
    );
    log_witness_if_needed(&plan);
    plan.v2_proof
}

pub fn stats_snapshot() -> (u64, u32, u32, bool, bool, u32, u32, u32) {
    (
        GRAPH_FRAMES.load(Ordering::Relaxed),
        GRAPH_LAST_ITEM_COUNT.load(Ordering::Relaxed),
        GRAPH_LAST_DAMAGE_COUNT.load(Ordering::Relaxed),
        GRAPH_LAST_DIRECT.load(Ordering::Relaxed),
        GRAPH_LAST_FORCE_FULL.load(Ordering::Relaxed),
        GRAPH_LAST_PASS_MASK.load(Ordering::Relaxed),
        GRAPH_LAST_COLORSPACE.load(Ordering::Relaxed),
        GRAPH_LAST_HDR_EOTF.load(Ordering::Relaxed),
    )
}

pub fn v2_stats_snapshot() -> (u64, u32, u32, &'static str) {
    (
        GRAPH_FRAMES.load(Ordering::Relaxed),
        GRAPH_LAST_ITEM_COUNT.load(Ordering::Relaxed),
        GRAPH_LAST_ACCEPTED_TASKS.load(Ordering::Relaxed),
        blocker_name(GRAPH_LAST_BLOCKER.load(Ordering::Relaxed)),
    )
}

pub fn render_graph_v3_effect_receipt(
    input: RenderGraphV3EffectReceiptInputV1,
) -> RenderGraphV3EffectReceiptV1 {
    let plan_bound = input.run_id != 0 && input.item_count > 0;
    let effect_mode_valid = input.effect_mode <= EFFECT_MODE_HIGH;
    let compose_pass_present = input.pass_mask & PASS_COMPOSE != 0;
    let gpu_effect_pass_present = input.pass_mask & PASS_GPU_EFFECTS != 0;
    let color_managed_pass_present = input.pass_mask & PASS_COLOR_MANAGED != 0;
    let scene3d_pass_present = input.pass_mask & PASS_SCENE3D != 0;
    let effect_pass_ok = input.effect_mode == EFFECT_MODE_OFF || gpu_effect_pass_present;
    let damage_budget_bounded =
        input.damage_count as usize <= MAX_GRAPH_DAMAGE && input.damage_inflate_px <= 16;
    let frame_budget_bounded = input.frame_budget_us > 0
        && input.effect_budget_us > 0
        && input.effect_budget_us <= input.frame_budget_us;
    let accepted = plan_bound
        && effect_mode_valid
        && compose_pass_present
        && effect_pass_ok
        && damage_budget_bounded
        && frame_budget_bounded
        && input.render_task_same_run
        && !input.screenshot_only_claim
        && !input.release_proof;
    let blocking_reason = if accepted {
        "not_applicable"
    } else if !plan_bound {
        "RENDER_GRAPH_V3_PLAN_MISSING"
    } else if !effect_mode_valid {
        "RENDER_GRAPH_V3_EFFECT_MODE_INVALID"
    } else if !compose_pass_present {
        "RENDER_GRAPH_V3_COMPOSE_PASS_MISSING"
    } else if !effect_pass_ok {
        "RENDER_GRAPH_V3_EFFECT_PASS_MISSING"
    } else if !damage_budget_bounded {
        "RENDER_GRAPH_V3_DAMAGE_BUDGET_UNBOUNDED"
    } else if !frame_budget_bounded {
        "RENDER_GRAPH_V3_FRAME_BUDGET_EXCEEDED"
    } else if !input.render_task_same_run {
        "RENDER_GRAPH_V3_SAME_RUN_MISSING"
    } else if input.screenshot_only_claim {
        "RENDER_GRAPH_V3_SCREENSHOT_ONLY"
    } else if input.release_proof {
        "RENDER_GRAPH_V3_RELEASE_PROOF_OVERCLAIM"
    } else {
        "RENDER_GRAPH_V3_EFFECT_RECEIPT_INVALID"
    };
    RenderGraphV3EffectReceiptV1 {
        schema: RENDER_GRAPH_V3_EFFECT_RECEIPT_SCHEMA_V1,
        graph_schema: RENDER_GRAPH_SCHEMA_V3,
        run_id: input.run_id,
        item_count: input.item_count,
        damage_count: input.damage_count,
        pass_mask: input.pass_mask,
        colorspace: input.colorspace,
        hdr_eotf: input.hdr_eotf,
        effect_mode: input.effect_mode,
        scene3d_mode: input.scene3d_mode,
        native_ui: input.native_ui,
        direct_scanout: input.direct_scanout,
        force_full: input.force_full,
        compose_pass_present,
        gpu_effect_pass_present,
        color_managed_pass_present,
        scene3d_pass_present,
        damage_inflate_px: input.damage_inflate_px,
        effect_budget_us: input.effect_budget_us,
        frame_budget_us: input.frame_budget_us,
        damage_budget_bounded,
        frame_budget_bounded,
        render_task_same_run: input.render_task_same_run,
        render_task_acceptance: input.render_task_acceptance,
        screenshot_is_proof: false,
        acceptance_eligible: accepted,
        release_proof: false,
        blocking_reason,
    }
}

pub fn render_graph_v3_effect_receipt_from_plan(
    plan: &RenderGraphPlan,
    frame_budget_us: u64,
) -> RenderGraphV3EffectReceiptV1 {
    let damage_inflate_px = effect_inflate_px_for_mode(plan.effect_mode);
    let effect_budget_us = effect_budget_us(
        plan.effect_mode,
        plan.item_count as u16,
        plan.damage_count as u16,
    );
    render_graph_v3_effect_receipt(RenderGraphV3EffectReceiptInputV1 {
        run_id: plan.run_id,
        item_count: plan.item_count as u16,
        damage_count: plan.damage_count as u16,
        pass_mask: plan.pass_mask,
        colorspace: plan.colorspace,
        hdr_eotf: plan.hdr_eotf,
        effect_mode: plan.effect_mode,
        scene3d_mode: plan.scene3d_mode,
        native_ui: plan.native_ui,
        direct_scanout: plan.direct_scanout,
        force_full: plan.force_full,
        damage_inflate_px,
        effect_budget_us,
        frame_budget_us,
        render_task_same_run: plan.v2_proof.same_run_bound,
        render_task_acceptance: plan.v2_proof.accepted,
        screenshot_only_claim: false,
        release_proof: false,
    })
}

pub fn render_graph_vulkan14_contract(
    input: RenderGraphVulkan14ContractInputV1,
) -> RenderGraphVulkan14ContractV1 {
    let plan_bound = input.run_id != 0 && input.item_count > 0;
    let compose_pass_present = input.pass_mask & PASS_COMPOSE != 0;
    let attachment_bound = input.color_attachment_count > 0;
    let tile_pass_bound = input.damage_count > 0
        && input.tile_pass_count > 0
        && input.max_tile_area_px > 0
        && input.max_tile_area_px <= MAX_VULKAN14_TILE_AREA_PX;
    let accepted = plan_bound
        && compose_pass_present
        && attachment_bound
        && input.dynamic_rendering
        && input.explicit_sync
        && input.timeline_semaphore
        && input.descriptor_indexing
        && input.descriptor_digest_bound
        && input.tile_damage_bound
        && tile_pass_bound
        && input.native_ui_pass
        && input.render_task_same_run
        && input.render_task_acceptance
        && !input.legacy_renderpass_required
        && !input.implicit_global_barrier
        && !input.host_only_claim
        && !input.screenshot_only_claim
        && !input.release_proof;
    let blocking_reason = if accepted {
        "not_applicable"
    } else if !plan_bound {
        "RENDER_GRAPH_V4_PLAN_MISSING"
    } else if !compose_pass_present {
        "RENDER_GRAPH_V4_COMPOSE_PASS_MISSING"
    } else if !attachment_bound {
        "RENDER_GRAPH_V4_COLOR_ATTACHMENT_MISSING"
    } else if !input.dynamic_rendering {
        "RENDER_GRAPH_V4_DYNAMIC_RENDERING_MISSING"
    } else if input.legacy_renderpass_required {
        "RENDER_GRAPH_V4_LEGACY_RENDERPASS_REQUIRED"
    } else if !input.explicit_sync {
        "RENDER_GRAPH_V4_EXPLICIT_SYNC_MISSING"
    } else if !input.timeline_semaphore {
        "RENDER_GRAPH_V4_TIMELINE_SEMAPHORE_MISSING"
    } else if input.implicit_global_barrier {
        "RENDER_GRAPH_V4_IMPLICIT_GLOBAL_BARRIER"
    } else if !input.descriptor_indexing {
        "RENDER_GRAPH_V4_DESCRIPTOR_INDEXING_MISSING"
    } else if !input.descriptor_digest_bound {
        "RENDER_GRAPH_V4_DESCRIPTOR_DIGEST_MISSING"
    } else if !input.tile_damage_bound || !tile_pass_bound {
        "RENDER_GRAPH_V4_TILE_DAMAGE_UNBOUNDED"
    } else if !input.native_ui_pass {
        "RENDER_GRAPH_V4_NATIVE_UI_PASS_MISSING"
    } else if !input.render_task_same_run {
        "RENDER_GRAPH_V4_SAME_RUN_MISSING"
    } else if !input.render_task_acceptance {
        "RENDER_GRAPH_V4_RENDER_TASK_NOT_ACCEPTED"
    } else if input.host_only_claim {
        "RENDER_GRAPH_V4_HOST_ONLY_CLAIM"
    } else if input.screenshot_only_claim {
        "RENDER_GRAPH_V4_SCREENSHOT_ONLY"
    } else if input.release_proof {
        "RENDER_GRAPH_V4_RELEASE_PROOF_OVERCLAIM"
    } else {
        "RENDER_GRAPH_V4_CONTRACT_INVALID"
    };
    RenderGraphVulkan14ContractV1 {
        schema: RENDER_GRAPH_VULKAN14_CONTRACT_SCHEMA_V1,
        graph_schema: RENDER_GRAPH_SCHEMA_V4,
        api_model: "vulkan_1_4_explicit_dynamic_rendering",
        renderpass_model: "dynamic_rendering_no_legacy_renderpass",
        sync_model: "explicit_timeline_semaphore",
        descriptor_model: "descriptor_indexing_digest_bound",
        run_id: input.run_id,
        item_count: input.item_count,
        damage_count: input.damage_count,
        pass_mask: input.pass_mask,
        color_attachment_count: input.color_attachment_count,
        depth_attachment_count: input.depth_attachment_count,
        transient_attachment_count: input.transient_attachment_count,
        tile_pass_count: input.tile_pass_count,
        max_tile_area_px: input.max_tile_area_px,
        compose_pass_present,
        dynamic_rendering: input.dynamic_rendering,
        explicit_sync: input.explicit_sync,
        timeline_semaphore: input.timeline_semaphore,
        descriptor_indexing: input.descriptor_indexing,
        descriptor_digest_bound: input.descriptor_digest_bound,
        tile_damage_bound: input.tile_damage_bound,
        native_ui_pass: input.native_ui_pass,
        render_task_same_run: input.render_task_same_run,
        render_task_acceptance: input.render_task_acceptance,
        legacy_renderpass_required: input.legacy_renderpass_required,
        implicit_global_barrier: input.implicit_global_barrier,
        host_only_claim: input.host_only_claim,
        screenshot_is_proof: false,
        release_proof: false,
        acceptance_eligible: accepted,
        blocking_reason,
    }
}

pub fn render_graph_vulkan14_contract_from_plan(
    plan: &RenderGraphPlan,
) -> RenderGraphVulkan14ContractV1 {
    render_graph_vulkan14_contract(RenderGraphVulkan14ContractInputV1 {
        run_id: plan.run_id,
        item_count: plan.item_count as u16,
        damage_count: plan.damage_count as u16,
        pass_mask: plan.pass_mask,
        color_attachment_count: if plan.item_count > 0 { 1 } else { 0 },
        depth_attachment_count: if plan.scene3d_mode > 0 { 1 } else { 0 },
        transient_attachment_count: if plan.effect_mode > EFFECT_MODE_OFF {
            1
        } else {
            0
        },
        tile_pass_count: plan.damage_count as u16,
        max_tile_area_px: max_tile_area_px(plan),
        dynamic_rendering: true,
        explicit_sync: true,
        timeline_semaphore: true,
        descriptor_indexing: true,
        descriptor_digest_bound: plan.v2_proof.accepted,
        tile_damage_bound: !plan.force_full && plan.damage_count > 0,
        native_ui_pass: plan.native_ui,
        render_task_same_run: plan.v2_proof.same_run_bound,
        render_task_acceptance: plan.v2_proof.accepted,
        legacy_renderpass_required: false,
        implicit_global_barrier: false,
        host_only_claim: false,
        screenshot_only_claim: false,
        release_proof: false,
    })
}

pub fn render_graph_v5_engine_receipt(
    input: RenderGraphV5EngineInputV1,
) -> RenderGraphV5EngineReceiptV1 {
    let plan_bound = input.run_id != 0;
    let layout_pass_present = input.pass_mask & PASS_V5_LAYOUT != 0;
    let material_resolve_pass_present = input.pass_mask & PASS_V5_MATERIAL_RESOLVE != 0;
    let desktop_2d_pass_present = input.pass_mask & PASS_V5_DESKTOP_2D != 0;
    let cyberspace_3d_pass_present = input.pass_mask & PASS_V5_CYBERSPACE_3D != 0;
    let transition_pass_present = input.pass_mask & PASS_V5_TRANSITION != 0;
    let color_manage_pass_present = input.pass_mask & PASS_V5_COLOR_MANAGE != 0;
    let present_pass_present = input.pass_mask & PASS_V5_PRESENT != 0;
    let all_required_passes_present =
        (input.pass_mask & PASS_V5_REQUIRED_MASK) == PASS_V5_REQUIRED_MASK;
    let accepted = plan_bound
        && all_required_passes_present
        && input.design_tokens_digest_bound
        && input.scene_graph_digest_bound
        && input.material_resolve_bound
        && input.product_surface_default
        && input.diagnostic_surface_hidden
        && input.font_system_bound
        && input.font_alpha_blended
        && input.glyph_metrics_stable
        && input.cyberspace_renderer_bound
        && input.visual_qa_bound
        && input.gpu_path_bound
        && input.cpu_fallback_bound
        && !input.cpu_fallback_overclaim
        && !input.screenshot_only_claim
        && !input.release_proof;
    let blocking_reason = if accepted {
        "not_applicable"
    } else if !plan_bound {
        "RENDER_GRAPH_V5_PLAN_MISSING"
    } else if !layout_pass_present {
        "RENDER_GRAPH_V5_LAYOUT_PASS_MISSING"
    } else if !material_resolve_pass_present {
        "RENDER_GRAPH_V5_MATERIAL_RESOLVE_PASS_MISSING"
    } else if !desktop_2d_pass_present {
        "RENDER_GRAPH_V5_DESKTOP_2D_PASS_MISSING"
    } else if !cyberspace_3d_pass_present {
        "RENDER_GRAPH_V5_CYBERSPACE_3D_PASS_MISSING"
    } else if !transition_pass_present {
        "RENDER_GRAPH_V5_TRANSITION_PASS_MISSING"
    } else if !color_manage_pass_present {
        "RENDER_GRAPH_V5_COLOR_MANAGE_PASS_MISSING"
    } else if !present_pass_present {
        "RENDER_GRAPH_V5_PRESENT_PASS_MISSING"
    } else if !input.design_tokens_digest_bound {
        "RENDER_GRAPH_V5_DESIGN_TOKENS_DIGEST_MISSING"
    } else if !input.scene_graph_digest_bound {
        "RENDER_GRAPH_V5_SCENE_GRAPH_DIGEST_MISSING"
    } else if !input.material_resolve_bound {
        "RENDER_GRAPH_V5_MATERIAL_RESOLVE_UNBOUND"
    } else if !input.product_surface_default {
        "RENDER_GRAPH_V5_PRODUCT_SURFACE_NOT_DEFAULT"
    } else if !input.diagnostic_surface_hidden {
        "RENDER_GRAPH_V5_DIAGNOSTIC_SURFACE_LEAKED"
    } else if !input.font_system_bound || !input.font_alpha_blended || !input.glyph_metrics_stable {
        "RENDER_GRAPH_V5_FONT_SYSTEM_UNBOUND"
    } else if !input.cyberspace_renderer_bound {
        "RENDER_GRAPH_V5_CYBERSPACE_RENDERER_UNBOUND"
    } else if !input.visual_qa_bound {
        "RENDER_GRAPH_V5_VISUAL_QA_UNBOUND"
    } else if !input.gpu_path_bound {
        "RENDER_GRAPH_V5_GPU_PATH_UNBOUND"
    } else if !input.cpu_fallback_bound || input.cpu_fallback_overclaim {
        "RENDER_GRAPH_V5_CPU_FALLBACK_OVERCLAIM"
    } else if input.screenshot_only_claim {
        "RENDER_GRAPH_V5_SCREENSHOT_ONLY"
    } else if input.release_proof {
        "RENDER_GRAPH_V5_RELEASE_PROOF_OVERCLAIM"
    } else {
        "RENDER_GRAPH_V5_ENGINE_INVALID"
    };
    RenderGraphV5EngineReceiptV1 {
        schema: RENDER_GRAPH_V5_ENGINE_RECEIPT_SCHEMA_V1,
        graph_schema: RENDER_GRAPH_SCHEMA_V5,
        run_id: input.run_id,
        item_count: input.item_count,
        damage_count: input.damage_count,
        pass_mask: input.pass_mask,
        layout_pass_present,
        material_resolve_pass_present,
        desktop_2d_pass_present,
        cyberspace_3d_pass_present,
        transition_pass_present,
        color_manage_pass_present,
        present_pass_present,
        design_tokens_digest_bound: input.design_tokens_digest_bound,
        scene_graph_digest_bound: input.scene_graph_digest_bound,
        material_resolve_bound: input.material_resolve_bound,
        product_surface_default: input.product_surface_default,
        diagnostic_surface_hidden: input.diagnostic_surface_hidden,
        font_system_bound: input.font_system_bound,
        font_alpha_blended: input.font_alpha_blended,
        glyph_metrics_stable: input.glyph_metrics_stable,
        cyberspace_renderer_bound: input.cyberspace_renderer_bound,
        visual_qa_bound: input.visual_qa_bound,
        gpu_path_bound: input.gpu_path_bound,
        cpu_fallback_bound: input.cpu_fallback_bound,
        screenshot_is_proof: false,
        release_proof: false,
        acceptance_eligible: accepted,
        blocking_reason,
    }
}

pub fn render_graph_v5_execution_receipt(
    input: RenderGraphV5ExecutionInputV1,
) -> RenderGraphV5ExecutionReceiptV1 {
    let all_required_passes_present =
        (input.pass_mask & PASS_V5_REQUIRED_MASK) == PASS_V5_REQUIRED_MASK;
    let accepted = input.run_id != 0
        && all_required_passes_present
        && input.pass_count >= 7
        && input.dependency_edge_count >= 6
        && input.resource_count >= 4
        && input.barrier_count >= 4
        && input.command_buffer_bound
        && input.resource_lifetime_bound
        && input.barrier_order_bound
        && input.damage_scope_bound
        && input.backend_split_bound
        && input.telemetry_bound
        && !input.screenshot_only_claim
        && !input.release_proof;
    let blocking_reason = if accepted {
        "not_applicable"
    } else if input.run_id == 0 {
        "RENDER_GRAPH_V5_EXECUTION_RUN_MISSING"
    } else if !all_required_passes_present || input.pass_count < 7 {
        "RENDER_GRAPH_V5_EXECUTION_PASS_INCOMPLETE"
    } else if input.dependency_edge_count < 6 {
        "RENDER_GRAPH_V5_EXECUTION_DEPENDENCY_INCOMPLETE"
    } else if input.resource_count < 4 || !input.resource_lifetime_bound {
        "RENDER_GRAPH_V5_EXECUTION_RESOURCE_LIFETIME_UNBOUND"
    } else if input.barrier_count < 4 || !input.barrier_order_bound {
        "RENDER_GRAPH_V5_EXECUTION_BARRIER_UNBOUND"
    } else if !input.command_buffer_bound {
        "RENDER_GRAPH_V5_EXECUTION_COMMAND_BUFFER_UNBOUND"
    } else if !input.damage_scope_bound {
        "RENDER_GRAPH_V5_EXECUTION_DAMAGE_SCOPE_UNBOUND"
    } else if !input.backend_split_bound {
        "RENDER_GRAPH_V5_EXECUTION_BACKEND_SPLIT_UNBOUND"
    } else if !input.telemetry_bound {
        "RENDER_GRAPH_V5_EXECUTION_TELEMETRY_UNBOUND"
    } else if input.screenshot_only_claim {
        "RENDER_GRAPH_V5_EXECUTION_SCREENSHOT_ONLY"
    } else if input.release_proof {
        "RENDER_GRAPH_V5_EXECUTION_RELEASE_PROOF_OVERCLAIM"
    } else {
        "RENDER_GRAPH_V5_EXECUTION_INVALID"
    };
    RenderGraphV5ExecutionReceiptV1 {
        schema: RENDER_GRAPH_V5_EXECUTION_RECEIPT_SCHEMA_V1,
        graph_schema: RENDER_GRAPH_SCHEMA_V5,
        run_id: input.run_id,
        pass_mask: input.pass_mask,
        pass_count: input.pass_count,
        dependency_edge_count: input.dependency_edge_count,
        resource_count: input.resource_count,
        barrier_count: input.barrier_count,
        all_required_passes_present,
        command_buffer_bound: input.command_buffer_bound,
        resource_lifetime_bound: input.resource_lifetime_bound,
        barrier_order_bound: input.barrier_order_bound,
        damage_scope_bound: input.damage_scope_bound,
        backend_split_bound: input.backend_split_bound,
        telemetry_bound: input.telemetry_bound,
        screenshot_is_proof: false,
        release_proof: false,
        acceptance_eligible: accepted,
        blocking_reason,
    }
}

pub const fn effect_inflate_px_for_mode(effect_mode: u32) -> u16 {
    match effect_mode {
        EFFECT_MODE_LOW => 6,
        EFFECT_MODE_HIGH => 14,
        _ => 0,
    }
}

pub fn effect_budget_us(effect_mode: u32, item_count: u16, damage_count: u16) -> u64 {
    let item_cost = match effect_mode {
        EFFECT_MODE_LOW => 45,
        EFFECT_MODE_HIGH => 120,
        _ => 8,
    };
    let inflate_cost = effect_inflate_px_for_mode(effect_mode) as u64 * 4;
    let items = (item_count as u64).max(1);
    let damage = (damage_count as u64).max(1);
    items
        .saturating_mul(item_cost)
        .saturating_add(damage.saturating_mul(inflate_cost))
}

fn max_tile_area_px(plan: &RenderGraphPlan) -> u32 {
    let mut max_area = 0u32;
    for rect in plan.damage.iter().take(plan.damage_count) {
        let width = rect.w.max(0) as u32;
        let height = rect.h.max(0) as u32;
        max_area = max_area.max(width.saturating_mul(height));
    }
    max_area
}

fn build_witnesses(
    run_id: u64,
    items: &[GspRenderItem],
    direct_scanout: bool,
) -> [RenderTaskWitness; MAX_GRAPH_ITEMS] {
    let mut witnesses = [RenderTaskWitness::empty(); MAX_GRAPH_ITEMS];
    let count = items.len().min(MAX_GRAPH_ITEMS);
    for (idx, item) in items.iter().take(count).enumerate() {
        let execute_order = if direct_scanout {
            idx as u32
        } else {
            count.saturating_sub(idx + 1) as u32
        };
        witnesses[idx] = RenderTaskWitness {
            run_id,
            task_id: idx as u32 + 1,
            surface_id: item.surface_id,
            buffer_id: item.buffer_id,
            gsp_frame_id: 0,
            surf_epoch: run_id,
            prepare_order: idx as u32,
            execute_order,
            commit_order: idx as u32,
            direct_scanout,
            same_run: false,
            accepted: false,
        };
    }
    witnesses
}

fn validate_witnesses(
    witnesses: &[RenderTaskWitness],
    require_gsp_frame: bool,
) -> RenderGraphV2Proof {
    if witnesses.is_empty() {
        return RenderGraphV2Proof::empty();
    }
    let mut proof = RenderGraphV2Proof {
        task_count: witnesses.len() as u32,
        accepted_count: 0,
        prepare_in_order: true,
        execute_unique: true,
        commit_in_order: true,
        same_run_bound: true,
        accepted: false,
        primary_blocker: "GSP_FRAME_PENDING",
    };
    let mut seen_execute = 0u64;
    for (idx, witness) in witnesses.iter().enumerate() {
        if witness.prepare_order != idx as u32 {
            proof.prepare_in_order = false;
        }
        if witness.commit_order != idx as u32 {
            proof.commit_in_order = false;
        }
        if witness.execute_order as usize >= witnesses.len() {
            proof.execute_unique = false;
        } else {
            let bit = 1u64 << witness.execute_order;
            if seen_execute & bit != 0 {
                proof.execute_unique = false;
            }
            seen_execute |= bit;
        }
        let same_run = witness.run_id != 0
            && witness.surf_epoch == witness.run_id
            && witness.surface_id == witness.buffer_id
            && (!require_gsp_frame || witness.gsp_frame_id != 0);
        if !same_run {
            proof.same_run_bound = false;
        }
        if witness.accepted && same_run {
            proof.accepted_count = proof.accepted_count.saturating_add(1);
        }
    }
    proof.primary_blocker = if !proof.prepare_in_order {
        "RENDER_PREPARE_ORDER_VIOLATION"
    } else if !proof.execute_unique {
        "RENDER_EXECUTE_ORDER_DUPLICATE"
    } else if !proof.commit_in_order {
        "RENDER_COMMIT_ORDER_VIOLATION"
    } else if !proof.same_run_bound {
        "RENDER_TASK_SAME_RUN_MISSING"
    } else if proof.accepted_count != proof.task_count {
        "RENDER_TASK_ACCEPTANCE_MISSING"
    } else {
        "not_applicable"
    };
    proof.accepted = proof.primary_blocker == "not_applicable";
    proof
}

fn log_witness_if_needed(plan: &RenderGraphPlan) {
    let idx = GRAPH_WITNESS_LOGS.fetch_add(1, Ordering::Relaxed) + 1;
    if idx > 8 && !idx.is_power_of_two() {
        return;
    }
    crate::serial_println!(
        "[GUI][GPU] render_task_witness schema={} graph_schema={} run_id={} tasks={} accepted={} blocker={} direct_scanout={} pass_mask=0x{:x}",
        RENDER_TASK_WITNESS_SCHEMA_V1,
        RENDER_GRAPH_SCHEMA_V2,
        plan.run_id,
        plan.v2_proof.task_count,
        plan.v2_proof.accepted_count,
        plan.v2_proof.primary_blocker,
        plan.direct_scanout as u8,
        plan.pass_mask
    );
}

fn blocker_code(blocker: &str) -> u32 {
    match blocker {
        "not_applicable" => 0,
        "GSP_FRAME_PENDING" => 1,
        "RENDER_PREPARE_ORDER_VIOLATION" => 2,
        "RENDER_EXECUTE_ORDER_DUPLICATE" => 3,
        "RENDER_COMMIT_ORDER_VIOLATION" => 4,
        "RENDER_TASK_SAME_RUN_MISSING" => 5,
        "RENDER_TASK_ACCEPTANCE_MISSING" => 6,
        _ => u32::MAX,
    }
}

fn blocker_name(code: u32) -> &'static str {
    match code {
        0 => "not_applicable",
        1 => "GSP_FRAME_PENDING",
        2 => "RENDER_PREPARE_ORDER_VIOLATION",
        3 => "RENDER_EXECUTE_ORDER_DUPLICATE",
        4 => "RENDER_COMMIT_ORDER_VIOLATION",
        5 => "RENDER_TASK_SAME_RUN_MISSING",
        6 => "RENDER_TASK_ACCEPTANCE_MISSING",
        _ => "RENDER_TASK_UNKNOWN_BLOCKER",
    }
}
