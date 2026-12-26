// Edge-triggered structured observations of the bound input path in every
// build, emitted into the Display KLog2 as `AppEffectObserved` ("IN" 3..=5).
// They read state the pump already owns, never change driver state and are
// diagnostics only (`acceptance_eligible=false`): a host verifier may turn
// them into a typed failure, never into a pass.
//
// - device disabled: the pump stopped a Running device (`disable_runtime`).
// - pending stall: a Running bound device's used ring stayed ahead of the
//   driver's consumer index for `INPUT_PENDING_STALL_MS` while the pump kept
//   running. It separates "keys never reached the ring", "the ring advanced
//   but no delivery was processed" (line state BOUND) and "REARM kept being
//   refused" (line state DEFERRED_REARM).
// - pending cleared: the same episode ended; `flags` carries its length.
//
// Each observation requests its own snapshot freeze: under deferred
// completion nothing else is guaranteed to publish it.
//
// Payload: `line_seq` = used_idx | last_used_idx << 16 | avail_idx << 32 |
// (line state & 0xffff) << 48; `status_code` = line state bits or disabled
// reason code; `target_entity_id` = device index; `flags` = busy refusals or
// the episode length in ms.

/// "IN" 3: a Running device was disabled by the pump.
pub(crate) const INPUT_DEVICE_DISABLED_EFFECT: u32 = 0x494e_0003;
/// "IN" 4: used-ring work stayed unconsumed while the pump ran.
pub(crate) const INPUT_PENDING_STALL_EFFECT: u32 = 0x494e_0004;
/// "IN" 5: the stall episode ended.
pub(crate) const INPUT_PENDING_CLEARED_EFFECT: u32 = 0x494e_0005;
const INPUT_PENDING_STALL_MS: u64 = 1_000;
const OBSERVED_DEVICES: usize = 8;

/// Start of the current pending episode per device (0 = none) and whether
/// its stall was reported.
static PENDING_SINCE_MS: [AtomicU64; OBSERVED_DEVICES] =
    [const { AtomicU64::new(0) }; OBSERVED_DEVICES];
static PENDING_REPORTED: [AtomicBool; OBSERVED_DEVICES] =
    [const { AtomicBool::new(false) }; OBSERVED_DEVICES];

fn pack_ring_view(used_idx: u16, last_used_idx: u16, avail_idx: u16, line_state: u32) -> u64 {
    u64::from(used_idx)
        | (u64::from(last_used_idx) << 16)
        | (u64::from(avail_idx) << 32)
        | (u64::from(line_state & 0xffff) << 48)
}

fn emit_input_path_observation(view: u64, effect: u32, status: u32, device: u32, flags: u32) {
    crate::trace::klog2::emit_app_effect_observed(view, effect, status, device, flags);
    crate::trace::klog2::request_artifact_stream_snapshot_freeze();
}

fn line_state_of(rt: &InputRuntime) -> (u32, u64) {
    match rt.bound_irq {
        Some(irq) => (
            BOUND_IRQS[irq.slot].diag_state_bits(),
            BOUND_IRQS[irq.slot].busy_refusals(),
        ),
        None => (0, 0),
    }
}

/// Called by `disable_runtime` for a device that was Running.
fn observe_device_disabled(rt: &InputRuntime, reason: &'static str) {
    let (line_state, _) = line_state_of(rt);
    emit_input_path_observation(
        pack_ring_view(0, rt.last_used_idx, 0, line_state),
        INPUT_DEVICE_DISABLED_EFFECT,
        libos_common::vinput_diagnostic::disabled_reason_code(reason),
        rt.dev_idx as u32,
        rt.bound_irq.map_or(0, |irq| irq.slot as u32 + 1),
    );
}

/// Called once per pump for every device, with the RUNTIME guard held.
fn observe_pending(rt: &InputRuntime, now_ms: u64) {
    let Some(index) = (rt.dev_idx < OBSERVED_DEVICES).then_some(rt.dev_idx) else {
        return;
    };
    if rt.lifecycle != InputDeviceLifecycleV1::Running
        || rt.bound_irq.is_none()
        || rt.used_uva.is_null()
        || rt.avail_uva.is_null()
    {
        PENDING_SINCE_MS[index].store(0, Ordering::Relaxed);
        PENDING_REPORTED[index].store(false, Ordering::Relaxed);
        return;
    }
    invalidate_used_header(rt);
    device_rmb();
    let used_idx = unsafe { u16::from_le(ptr::read_volatile(addr_of!((*rt.used_uva).idx))) };
    let since = PENDING_SINCE_MS[index].load(Ordering::Relaxed);
    if used_idx == rt.last_used_idx {
        if since != 0 && PENDING_REPORTED[index].swap(false, Ordering::Relaxed) {
            let (line_state, _) = line_state_of(rt);
            let avail_idx =
                unsafe { u16::from_le(ptr::read_volatile(addr_of!((*rt.avail_uva).idx))) };
            emit_input_path_observation(
                pack_ring_view(used_idx, rt.last_used_idx, avail_idx, line_state),
                INPUT_PENDING_CLEARED_EFFECT,
                line_state,
                rt.dev_idx as u32,
                now_ms.saturating_sub(since).min(u64::from(u32::MAX)) as u32,
            );
        }
        PENDING_SINCE_MS[index].store(0, Ordering::Relaxed);
        return;
    }
    if since == 0 {
        PENDING_SINCE_MS[index].store(now_ms.max(1), Ordering::Relaxed);
        return;
    }
    if now_ms.saturating_sub(since) < INPUT_PENDING_STALL_MS
        || PENDING_REPORTED[index].swap(true, Ordering::Relaxed)
    {
        return;
    }
    let (line_state, busy) = line_state_of(rt);
    let avail_idx = unsafe { u16::from_le(ptr::read_volatile(addr_of!((*rt.avail_uva).idx))) };
    emit_input_path_observation(
        pack_ring_view(used_idx, rt.last_used_idx, avail_idx, line_state),
        INPUT_PENDING_STALL_EFFECT,
        line_state,
        rt.dev_idx as u32,
        busy.min(u64::from(u32::MAX)) as u32,
    );
}
