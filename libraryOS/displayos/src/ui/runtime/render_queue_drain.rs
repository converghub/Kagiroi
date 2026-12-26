fn drain_render_budgeted<F: FnMut(RenderRequest)>(max_requests: usize, mut f: F) -> usize {
    if max_requests == 0 {
        return 0;
    }
    let mut qs = QUEUES.lock();
    if qs.render.is_empty() {
        // キューが空なのに pending が残るケースを回収
        RENDER_PENDING.store(false, Ordering::Release);
        RENDER_PENDING_SINCE_MS.store(0, Ordering::Relaxed);
        return 0;
    }
    let mut drained = 0usize;
    while drained < max_requests {
        let Some(req) = qs.render.dequeue() else {
            RENDER_PENDING.store(false, Ordering::Release);
            RENDER_PENDING_SINCE_MS.store(0, Ordering::Relaxed);
            return drained;
        };
        RENDER_DRAIN.fetch_add(1, Ordering::Relaxed);
        drained = drained.saturating_add(1);
        let remaining = !qs.render.is_empty();
        if remaining {
            RENDER_PENDING.store(true, Ordering::Release);
        } else {
            RENDER_PENDING.store(false, Ordering::Release);
            RENDER_PENDING_SINCE_MS.store(0, Ordering::Relaxed);
        }
        drop(qs);
        let prev_reason = set_current_render_reason(req.reason);
        f(req);
        restore_current_render_reason(prev_reason);
        qs = QUEUES.lock();
    }
    if qs.render.is_empty() {
        RENDER_PENDING.store(false, Ordering::Release);
        RENDER_PENDING_SINCE_MS.store(0, Ordering::Relaxed);
    } else {
        RENDER_PENDING.store(true, Ordering::Release);
    }
    drained
}
