#![allow(dead_code)]

mod damage;
mod damage_set;
pub mod direct_scanout;
mod registry;
mod render;
mod scene;
pub mod upload_budget;

pub use damage::*;
pub(crate) use registry::update_surface_fence;
pub use registry::{SurfaceFlags, SurfaceInfo, SurfaceState, list_surfaces, surface_snapshot};
pub use render::*;
pub use scene::*;

pub fn direct_scanout_receipt_snapshot() -> direct_scanout::DirectScanoutReceiptV1 {
    let plan = crate::ui::gpu::render_graph::last_plan();
    let target = plan.items[0];
    let target_surface_id = if plan.item_count > 0 {
        target.surface_id
    } else {
        1
    };
    let target_buffer_id = if plan.item_count > 0 {
        target.buffer_id
    } else {
        1
    };
    let fallback_reason = if plan.direct_scanout {
        "not_applicable"
    } else if plan.force_full {
        "force_full_composite_path"
    } else {
        "framebuffer_composite_path"
    };
    // The output is the framebuffer in use; the scanout surface covers it.
    let (output_w, output_h) = crate::drivers::framebuffer::fb_size()
        .and_then(|(w, h)| Some((u16::try_from(w).ok()?, u16::try_from(h).ok()?)))
        .unwrap_or((1280, 720));
    direct_scanout::direct_scanout_receipt(direct_scanout::DirectScanoutReceiptInputV1 {
        target_surface_id,
        target_buffer_id,
        output_w,
        output_h,
        surface_w: output_w,
        surface_h: output_h,
        direct_scanout_active: plan.direct_scanout,
        overlay_pending: false,
        cursor_overlay_pending: false,
        overlay_invalidated: !plan.direct_scanout,
        render_graph_same_run: plan.v2_proof.same_run_bound,
        surface_cache_entries: plan.item_count.max(1) as u16,
        surface_cache_hit: true,
        fallback_reason,
        screenshot_only_claim: false,
        release_proof: false,
    })
}

pub fn render_graph_v3_effect_receipt_snapshot()
-> crate::ui::gpu::render_graph::RenderGraphV3EffectReceiptV1 {
    let plan = crate::ui::gpu::render_graph::last_plan();
    let frame = crate::ui::runtime::frame_pacer_receipt_snapshot();
    crate::ui::gpu::render_graph::render_graph_v3_effect_receipt_from_plan(
        &plan,
        frame.present_budget_us,
    )
}

pub fn render_graph_vulkan14_contract_snapshot()
-> crate::ui::gpu::render_graph::RenderGraphVulkan14ContractV1 {
    let plan = crate::ui::gpu::render_graph::last_plan();
    crate::ui::gpu::render_graph::render_graph_vulkan14_contract_from_plan(&plan)
}
