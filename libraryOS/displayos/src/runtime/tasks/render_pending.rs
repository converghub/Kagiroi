/// Cold boot also advances storage and service discovery. Between their
/// bounded steps, admit a pending boot material update using the normal frame
/// clock and receipt. Both resources and input remain owned by the compositor.
pub(crate) fn service_dawn_boot_frame() {
    if !crate::drivers::virtio_gpu::dawn_boot_active() {
        return;
    }
    if crate::drivers::virtio_gpu::poll_dawn_desktop() {
        ui::compositor::mark_dirty_tag("virgl_deferred_damage");
    }
    if crate::drivers::virtio_gpu::dawn_frame_in_flight() {
        return;
    }
    let pacer = ui_runtime::frame_pacer();
    if !pacer
        .admission(
            crate::runtime::tasks::hud_tsc_reliable(),
            ui_runtime::rdtsc(),
            crate::orchestrator::frame_clock_ms(),
        )
        .allows_work(true, false)
    {
        return;
    }
    if !ui_runtime::render_pending() {
        ui_runtime::request_render(ui_runtime::RenderRequest::dirty("dawn-boot-clock"));
    }
    drain_render_pending_once("dawn-boot-clock");
}

/// render_pending が立ったまま待機に入らないよう、1回だけ drain して present を進める。
pub(crate) fn drain_render_pending_once(label: &'static str) {
    const RENDER_DRAIN_ONCE_BUDGET: usize = 1;
    ui_runtime::log_render_pending_stall(label);
    let snap = ui_runtime::snapshot();
    if !snap.render_pending && snap.render_len == 0 {
        static SKIP_LOG: AtomicU32 = AtomicU32::new(0);
        let n = SKIP_LOG.fetch_add(1, AtomicOrdering::Relaxed);
        if !gpu_perf_visual_quiet_mode() && (n < 8 || n.is_power_of_two()) {
            crate::serial_println!(
                "[GUI][DRAIN] skip label={} pending=0 draws={} pres={}",
                label,
                ui::compositor::draw_call_count(),
                ui::compositor::present_count()
            );
        }
        return;
    }
    if !snap.render_pending && snap.render_len > 0 {
        if !gpu_perf_visual_quiet_mode() {
            crate::serial_println!(
                "[GUI][DRAIN] label={} reason=forced-nonpending len={} draws={} pres={}",
                label,
                snap.render_len,
                ui::compositor::draw_call_count(),
                ui::compositor::present_count()
            );
        }
    }
    let drained = ui_runtime::drain_render_admitted(|req| {
        if req.force_full {
            ui::compositor::force_full_next_tag(req.reason);
        }
        ui::compositor::draw_admitted();
        // HUD を重ねて可視化
        drivers::framebuffer::hud_render();
        {
            static DRAIN_LOG: AtomicU32 = AtomicU32::new(0);
            let n = DRAIN_LOG.fetch_add(1, AtomicOrdering::Relaxed);
            if !gpu_perf_visual_quiet_mode() && (n < 8 || n.is_power_of_two()) {
                crate::serial_println!(
                    "[GUI][DRAIN] label={} reason={} draws={} presents={}",
                    label,
                    req.reason,
                    ui::compositor::draw_call_count(),
                    ui::compositor::present_count()
                );
            }
        }
    });
    if drained >= RENDER_DRAIN_ONCE_BUDGET && ui_runtime::render_pending() {
        static BUDGET_LOG: AtomicU32 = AtomicU32::new(0);
        let n = BUDGET_LOG.fetch_add(1, AtomicOrdering::Relaxed);
        if !gpu_perf_visual_quiet_mode() && (n < 8 || n.is_power_of_two()) {
            crate::serial_println!(
                "[GUI][DRAIN] budget label={} drained={} remaining_len={}",
                label,
                drained,
                ui_runtime::snapshot().render_len
            );
        }
    }
}
