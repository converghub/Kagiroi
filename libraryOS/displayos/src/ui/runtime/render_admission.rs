/// Every normal render-queue entry uses the same current clock admission and
/// one-job budget. Rejected admission leaves both queue and marks untouched.
pub fn drain_render_admitted<F: FnMut(RenderRequest)>(f: F) -> usize {
    if crate::drivers::virtio_gpu::dawn_frame_in_flight() {
        if crate::drivers::virtio_gpu::poll_dawn_desktop() {
            crate::ui::compositor::mark_dirty_tag("virgl_deferred_damage");
        }
        if crate::drivers::virtio_gpu::dawn_frame_in_flight() {
            return 0;
        }
    }
    let pacer = frame_pacer();
    let admission = pacer.admission(
        crate::runtime::tasks::hud_tsc_reliable(),
        rdtsc(),
        crate::orchestrator::frame_clock_ms(),
    );
    let snap = snapshot();
    if !admission.allows_work(snap.render_pending || snap.render_len != 0, false) {
        return 0;
    }
    let drained = drain_render_budgeted(1, f);
    if drained != 0 {
        pacer.mark_completed(rdtsc(), crate::orchestrator::frame_clock_ms());
    }
    drained
}
