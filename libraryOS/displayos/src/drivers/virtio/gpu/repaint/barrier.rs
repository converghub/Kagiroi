// One intact Cpu2d owner. A deadline is permission to *try* stopping
// a known request, never completion or permission to reuse a descriptor.
// This part of the protocol reads only private CPU-side receipts.
use super::*;

const COMMANDS: [u32; 6] = [
    VIRTIO_GPU_CMD_GET_DISPLAY_INFO,
    VIRTIO_GPU_CMD_RESOURCE_CREATE_2D,
    VIRTIO_GPU_CMD_RESOURCE_ATTACH_BACKING,
    VIRTIO_GPU_CMD_SET_SCANOUT,
    VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D,
    VIRTIO_GPU_CMD_RESOURCE_FLUSH,
];

// Only the modern PCI CPU framebuffer has a replay path. A pending
// reset owns the old used ring, even if a DISPLAY event is also pending.
const RESET_NEEDED: u8 = 64;
pub(super) const READY_DEVICE: u8 = VIRTIO_STATUS_ACKNOWLEDGE
    | VIRTIO_STATUS_DRIVER
    | VIRTIO_STATUS_FEATURES_OK
    | VIRTIO_STATUS_DRIVER_OK;

pub(super) fn requested(s: u8) -> bool {
    matches!(s, 0 | RESET_NEEDED) || s == (READY_DEVICE | RESET_NEEDED)
}

pub(super) fn can_repaint(rt: &GpuRuntime) -> bool {
    rt.render_path == GpuRenderPathV1::Cpu2d
        && !rt.use_mmio_notify
        && !rt.common.is_null()
        && rt.virgl_clear.is_none()
        && rt.virgl_composition.is_none()
        && rt.scanout_is_framebuffer()
}

pub(super) fn reset_pending(rt: &GpuRuntime) -> bool {
    if !can_repaint(rt) || !rt.scanout_set {
        return false;
    }
    // SAFETY: a runtime that offers the CPU PCI path retains its mapped
    // common configuration for the whole locked observation.
    let status = unsafe { ptr::read_volatile(addr_of!((*rt.common).device_status)) };
    requested(status) || (status == READY_DEVICE && timeout(&rt.controlq_state))
}

// Sample immediately after DRIVER_OK and again just before the first
// command. A reset seen at either boundary consumes this same retry.
// Unknown status combinations never authorize a command or another attempt.
pub(super) fn recheck(first: u8, latest: u8) -> Option<bool> {
    match (first, latest) {
        (READY_DEVICE, READY_DEVICE) => Some(false),
        (a, b) if (a == READY_DEVICE || requested(a)) && (b == READY_DEVICE || requested(b)) => {
            Some(true)
        }
        _ => None,
    }
}

pub(super) fn timeout(state: &GpuControlqStateV1) -> bool {
    matches!(
        state,
        GpuControlqStateV1::Indeterminate {
            reason: GpuControlqFailureV1::TerminalCompletionUnconfirmed
                | GpuControlqFailureV1::AsyncBoundedCompletionUnconfirmed,
            ..
        }
    )
}

/// Scheduled animation ticks count as chances to observe a pending
/// PCI scanout, even when there are no other dirty rectangles. Short
/// explicit waits and mode probes use their own timing rules.
pub(super) fn animation(rt: &mut GpuRuntime) -> PresentAsyncStateV1 {
    if !rt.use_mmio_notify
        && rt.render_path == GpuRenderPathV1::Cpu2d
        && rt.scanout_set
        && rt.scanout_is_framebuffer()
        && rt.virgl_clear.is_none()
        && rt.virgl_composition.is_none()
    {
        rt.poll_present_async_completion()
    } else {
        rt.observe_present_async_terminal_once()
    }
}

fn notified(rt: &GpuRuntime, tx: &GpuControlqTransactionV1) -> bool {
    let s = &tx.submission;
    let Some(notify) = tx.notify_receipt else {
        return false;
    };
    s.lifecycle_generation == rt.lifecycle_generation
        && s.fence_id == rt.controlq_last_owned_fence_id
        && s.fence_id == rt.controlq_next_fence_id
        && s.avail_idx == rt.driver_avail_idx
        && s.expected_used_idx == s.avail_idx
        && s.expected_head_id == 0
        && GpuRuntime::expected_response_class(s.request_type) == Some(s.response_class)
        && s.expected_response_type == s.response_class.success_type()
        && (tx.async_frame_digest.is_none()
            || s.completion_mode == GpuControlqCompletionModeV1::AsyncPresent)
        && notify.transport == GpuQueueNotifyTransportV1::PciModern
        && notify.queue_index == 0
        && notify
            .byte_offset
            .checked_add(2)
            .is_some_and(|end| end <= rt.notify_len as usize)
}

// Require the transaction, the consumed entry and the exact wire class.
// An explicit device error is never a successful reconstruction step.
fn terminal(rt: &GpuRuntime) -> Option<&GpuControlqSubmissionV1> {
    let GpuControlqStateV1::Completed {
        transaction,
        response_type,
    } = &rt.controlq_state
    else {
        return None;
    };
    let s = &transaction.submission;
    let u = transaction.used_receipt.as_ref()?;
    (notified(rt, transaction)
        && u.lifecycle_generation == s.lifecycle_generation
        && u.used_idx == s.expected_used_idx
        && u.used_idx == rt.last_used_idx
        && u.head_id == s.expected_head_id
        && u.fence_id == s.fence_id
        && u.response_type == *response_type
        && u.response_type == s.expected_response_type
        && Some(u.len) == s.response_class.exact_used_len(u.response_type))
    .then_some(s)
}

fn outstanding(rt: &GpuRuntime, tx: &GpuControlqTransactionV1) -> bool {
    notified(rt, tx)
        && tx.used_receipt.is_none()
        && rt.last_used_idx.wrapping_add(1) == rt.driver_avail_idx
        && match tx.submission.completion_mode {
            GpuControlqCompletionModeV1::Synchronous => matches!(
                tx.submission.request_type,
                VIRTIO_GPU_CMD_TRANSFER_TO_HOST_2D | VIRTIO_GPU_CMD_RESOURCE_FLUSH
            ),
            GpuControlqCompletionModeV1::AsyncPresent => {
                tx.submission.request_type == VIRTIO_GPU_CMD_RESOURCE_FLUSH
            }
        }
}

// A diagnostic must reserve its full fence interval *before* the
// first notification. Each successful restart leaves the same one
// spare fence as Boundary::capture.
pub(super) fn can_inject(high: u64, extra: Option<u32>) -> bool {
    let cost = match extra {
        None => 8,
        Some(1) => 8 + 5,
        Some(2) => 8 + 6,
        _ => return false,
    };
    high != 0 && high.checked_add(cost).is_some()
}

pub(super) struct Boundary {
    owner: u64,
    prior: u64,
    occupied: bool,
    renewed: bool,
    layout: (u64, u64, u64),
}

impl Boundary {
    pub(super) fn capture(rt: &GpuRuntime, owner: u64) -> Option<Self> {
        let prior = rt.controlq_last_owned_fence_id;
        if owner == 0
            || rt.lifecycle_generation != owner
            || prior == 0
            || prior != rt.controlq_next_fence_id
            || prior.checked_add(COMMANDS.len() as u64 + 1).is_none()
            || rt.use_mmio_notify
            || rt.render_path != GpuRenderPathV1::Cpu2d
            || !rt.scanout_set
            || !rt.scanout_is_framebuffer()
        {
            return None;
        }
        use GpuControlqCompletionModeV1::{AsyncPresent, Synchronous};
        use GpuControlqFailureV1::{
            AsyncBoundedCompletionUnconfirmed, TerminalCompletionUnconfirmed,
        };
        let accepted = match &rt.controlq_state {
            GpuControlqStateV1::Idle => rt.driver_avail_idx == rt.last_used_idx,
            GpuControlqStateV1::Completed { .. } => {
                terminal(rt).is_some_and(|s| COMMANDS.contains(&s.request_type))
            }
            GpuControlqStateV1::NotifySubmitted(tx) => {
                tx.submission.completion_mode == AsyncPresent && outstanding(rt, tx)
            }
            GpuControlqStateV1::Indeterminate {
                transaction: Some(tx),
                reason,
            } => {
                matches!(
                    (*reason, tx.submission.completion_mode),
                    (TerminalCompletionUnconfirmed, Synchronous)
                        | (AsyncBoundedCompletionUnconfirmed, AsyncPresent)
                ) && outstanding(rt, tx)
            }
            _ => false,
        };
        accepted.then_some(Self {
            owner,
            prior,
            occupied: rt.controlq_state.transaction().is_some(),
            renewed: false,
            layout: (rt.base_phys, rt.fb_base_phys, rt.negotiated_features),
        })
    }

    // Called only after this custody's stop, reset, sampler exclusion and
    // ring clearing. The old submission may have affected the display.
    pub(super) fn stopped(self, rt: &GpuRuntime, c: &GpuLifecycleCustodyV1) -> Option<Replay> {
        (self.confirmed(c)
            && rt.lifecycle_generation == self.owner
            && (rt.base_phys, rt.fb_base_phys, rt.negotiated_features) == self.layout
            && rt.controlq_last_owned_fence_id == self.prior
            && rt.controlq_next_fence_id == self.prior
            && rt.driver_avail_idx == 0
            && rt.last_used_idx == 0
            && !rt.scanout_set
            && rt.present_async_pending.is_none()
            && matches!(
                rt.controlq_state,
                GpuControlqStateV1::Invalidated {
                    transaction: None,
                    reason: GpuControlqFailureV1::HandedToCloseCustody
                }
            ))
        .then_some(Replay {
            before: self,
            matched: 0,
        })
    }

    // This readback is required even if every software counter suggests that
    // the hardware was idle. Reset precedes queue disable on modern PCI.
    pub(super) fn confirmed(&self, c: &GpuLifecycleCustodyV1) -> bool {
        !c.device_mutated
            && !c.queue_configured
            && c.device_reset_receipt == Some(GpuDeviceResetReceiptV1::PciResetReadbackZero)
            && c.queue_stop_receipt
                == Some(GpuQueueStopReceiptV1::PciDisabledAfterDeviceResetReadbackZero)
            && matches!(
                c.device_reset_observation,
                Some(GpuResetZeroObservationV1::ObservedZero {
                    transport: GpuResetZeroTransportV1::PciModern,
                    polls: 1..=GPU_RESET_ZERO_OBSERVATION_POLLS_V1,
                })
            )
            && matches!(&c.controlq,
            GpuControlqCloseCustodyV1::Owned(GpuControlqStateV1::Invalidated {
                reason: GpuControlqFailureV1::DeviceResetReceipt, transaction
            }) if transaction.is_some() == self.occupied && transaction.as_ref().is_none_or(|tx| {
                tx.submission.lifecycle_generation == self.owner
                  && tx.submission.fence_id == self.prior
            }))
    }
}

// The lifecycle remains the same. The queue epoch is the interval *above*
// the old high-water mark, never the 16-bit cursors which restart at zero.
// Consume this value at each step so an error cannot skip a command.
pub(super) struct Replay {
    before: Boundary,
    matched: usize,
}

impl Replay {
    /// Consume the fresh, unused queue once. No stop receipt from the
    /// previous queue may survive negotiation, even on the same address.
    pub(super) fn stop_again(self, rt: &GpuRuntime, c: &GpuLifecycleCustodyV1) -> Option<Boundary> {
        let b = self.before;
        (!b.renewed
            && self.matched == 0
            && rt.lifecycle_generation == b.owner
            && rt.controlq_last_owned_fence_id == b.prior
            && rt.controlq_next_fence_id == b.prior
            && (rt.base_phys, rt.fb_base_phys, rt.negotiated_features) == b.layout
            && rt.driver_avail_idx == 0
            && rt.last_used_idx == 0
            && !rt.scanout_set
            && rt.scanout_is_framebuffer()
            && !rt.use_mmio_notify
            && rt.render_path == GpuRenderPathV1::Cpu2d
            && rt.virgl_clear.is_none()
            && rt.virgl_composition.is_none()
            && rt.present_async_pending.is_none()
            && matches!(rt.controlq_state, GpuControlqStateV1::Idle)
            && c.queue_configured
            && c.device_mutated
            && matches!(c.controlq, GpuControlqCloseCustodyV1::HandedToRuntime)
            && c.device_reset_receipt.is_none()
            && c.queue_stop_receipt.is_none()
            && c.device_reset_observation.is_none())
        .then_some(Boundary {
            occupied: false,
            renewed: true,
            ..b
        })
    }

    /// Retry a failed reconstruction only if its exact next synchronous
    /// frame command was notified and never consumed. This spends the same
    /// single retry as stop_again. A stale reset receipt, an explicit
    /// failure response or any other prefix leaves the queue quarantined.
    pub(super) fn stop_outstanding(
        self,
        rt: &GpuRuntime,
        c: &GpuLifecycleCustodyV1,
    ) -> Option<Boundary> {
        let old = self.before;
        if old.renewed
            || !reset_pending(rt)
            || !matches!(self.matched, 4 | 5)
            || old.layout != (rt.base_phys, rt.fb_base_phys, rt.negotiated_features)
            || !rt.scanout_set
            || rt.virgl_clear.is_some()
            || rt.virgl_composition.is_some()
            || rt.present_async_pending.is_some()
            || !c.queue_configured
            || !c.device_mutated
            || !matches!(c.controlq, GpuControlqCloseCustodyV1::HandedToRuntime)
            || c.device_reset_receipt.is_some()
            || c.device_reset_observation.is_some()
            || c.queue_stop_receipt.is_some()
        {
            return None;
        }
        let GpuControlqStateV1::Indeterminate {
            transaction: Some(tx),
            reason: GpuControlqFailureV1::TerminalCompletionUnconfirmed,
        } = &rt.controlq_state
        else {
            return None;
        };
        let s = &tx.submission;
        if s.completion_mode != GpuControlqCompletionModeV1::Synchronous
            || s.request_type != COMMANDS[self.matched]
            || usize::from(rt.last_used_idx) != self.matched
            || usize::from(rt.driver_avail_idx) != self.matched + 1
            || s.fence_id != old.prior.checked_add(self.matched as u64 + 1)?
        {
            return None;
        }
        // Revalidate the full owner, high-water mark, notify, cursor,
        // response class, missing receipt and head before advancing.
        let current = Boundary::capture(rt, old.owner)?;
        Some(Boundary {
            renewed: true,
            ..current
        })
    }

    pub(super) fn accept(mut self, rt: &GpuRuntime) -> Option<Self> {
        let expected = *COMMANDS.get(self.matched)?;
        let s = terminal(rt)?;
        self.matched += 1;
        if s.request_type != expected
            || s.completion_mode != GpuControlqCompletionModeV1::Synchronous
            || s.lifecycle_generation != self.before.owner
            || s.avail_idx as usize != self.matched
            || s.fence_id != self.before.prior.checked_add(self.matched as u64)?
        {
            return None;
        }
        Some(self)
    }

    pub(super) fn complete(self) -> bool {
        self.matched == COMMANDS.len()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    include!("barrier_tests.rs");
}
