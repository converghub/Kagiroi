//! CPU-composited PCI output. Keep the original DMA registration and IRQ
//! owner alive. Only the device-side replica can be thrown away.
use super::*;
use crate::drivers::input::virtio_input;
use GpuRollbackStepV1 as Stop;

use repaint_barrier::READY_DEVICE as ACTIVE;

// A failed command can be an unknown effect. Restrict this path to an
// ordinary framebuffer with a single presentation queue and no 3D state.
fn eligible(rt: &GpuRuntime) -> bool {
    rt.scanout_set && repaint_barrier::can_repaint(rt)
}

// Called only while the GPU lifecycle lock pins the PCI window.
fn status(rt: &GpuRuntime) -> u8 {
    // SAFETY: the retained PCI transport is exclusively operated by this driver.
    unsafe { ptr::read_volatile(addr_of!((*rt.common).device_status)) }
}

pub(super) use repaint_barrier::reset_pending as needs_rebuild;

fn check_layout(rt: &GpuRuntime) -> Result<abi::pci_irq::Entry, Stop> {
    if !rt.scanout_set {
        return Err(Stop::PublicationInvariant);
    }
    check_registered(rt)
}

// Identical ownership and geometry before the initial stop and before
// any stop of the replacement queue, including a partially replayed one.
fn check_registered(rt: &GpuRuntime) -> Result<abi::pci_irq::Entry, Stop> {
    let no = Stop::PublicationInvariant;
    let Some(backing) = rt.backing else {
        return Err(no);
    };
    let Some(c) = rt.lifecycle_custody.as_ref() else {
        return Err(no);
    };
    let GpuInterruptCustodyV1::Bound { entry } = c.interrupt else {
        return Err(no);
    };
    let (width, height, pitch) = backing.layout.dimensions();
    let ring = layout_vring(backing.queue_cpu(), backing.queue_dma());
    if !repaint_barrier::can_repaint(rt)
        // A timed out control queue is not eligible for ordinary use.
        // Require the full owner here and check its exact state in capture.
        || !c.is_runtime_owned()
        || !matches!(c.device,GpuDevicePointerCustodyV1::Pci{common} if common==rt.common as usize)
        || !c
            .backing_mapping
            .as_ref()
            .is_some_and(|m| m.confirmed && !m.borrowed)
        || !c
            .config_mapping
            .as_ref()
            .is_some_and(|m| m.confirmed && m.borrowed)
        || c.device_reset_receipt.is_some()
        || c.device_reset_observation.is_some()
        || c.queue_stop_receipt.is_some()
        || c.transport.is_none()
        || (rt.base_uva, rt.base_phys) != (backing.queue_cpu(), backing.queue_dma())
        || (rt.fb_base_uva, rt.fb_base_phys) != (backing.cpu_base, backing.dma_base)
        || rt.queue_size != GPU_QUEUE_SIZE
        || ring
            != (
                rt.desc_uva,
                rt.avail_uva,
                rt.used_uva,
                rt.req_uva,
                rt.resp_uva,
                rt.req_phys,
                rt.resp_phys,
            )
        || backing.layout.queue_offset() + 4096 * VRING_PAGES != backing.layout.total_pages() * 4096
        || backing.layout.framebuffer_bytes() != rt.fb_bytes as usize
        || pitch != rt.fb_pitch
        || rt.fb_w > width
        || rt.fb_h > height
        || !scanout_extent_fits(width, height, pitch, rt.fb_bytes)
        || !scanout_extent_fits(rt.fb_w, rt.fb_h, rt.fb_pitch, rt.fb_bytes)
        || rt.fb_bpp != 4
        || (rt.scanout_w, rt.scanout_h) != (rt.fb_w, rt.fb_h)
    {
        return Err(no);
    }
    Ok(entry)
}

fn forget_queue(
    rt: &mut GpuRuntime,
    irq: abi::pci_irq::Entry,
    boundary: &repaint_barrier::Boundary,
) -> Result<(), Stop> {
    if !rt.hand_controlq_into_close_custody() {
        return Err(Stop::ControlqCustodyMissing);
    }
    let c = rt
        .lifecycle_custody
        .as_mut()
        .ok_or(Stop::ControlqCustodyMissing)?;
    c.stop_queue_exact()?;
    let mut error = Stop::InterruptRetire;
    // SAFETY: the used index is in the checked ring; take the address only.
    let used = unsafe { addr_of!((*rt.used_uva).idx) };
    virtio_input::reset_graphics_used(irq, used as usize, || {
        if let Err(e) = c.reset_device_exact() {
            error = e;
            return false;
        }
        if !boundary.confirmed(c) {
            error = Stop::DeviceResetReadback;
            return false;
        }
        fence(Ordering::SeqCst);
        // SAFETY: the typed reset and queue readbacks exclude any further
        // device access. The sampler is excluded by the IRQ borrow mutex.
        // The original owner retains the whole verified DMA mapping.
        unsafe {
            ptr::write_bytes(rt.base_uva as *mut u8, 0, 4096 * VRING_PAGES);
            fence(Ordering::SeqCst);
            ptr::read_volatile(used) == 0 && ptr::read_volatile(addr_of!((*rt.avail_uva).idx)) == 0
        }
    })
    .map_err(|_| error)?;
    rt.driver_avail_idx = 0;
    rt.last_used_idx = 0;
    rt.scanout_set = false;
    rt.present_async_pending = None;
    PRESENT_ASYNC_COMPLETION_POLLS.store(0, Ordering::Release);
    Ok(())
}

// Bring up only the same registered endpoint. Do not stop or start the
// PCI bus master and do not change any IOVA, IRQ, or framebuffer mapping.
fn new_queue(rt: &mut GpuRuntime) -> Result<u8, Stop> {
    let no = Stop::PublicationInvariant;
    if status(rt) != 0 {
        return Err(Stop::DeviceResetReadback);
    }
    let c = rt.lifecycle_custody.as_mut().ok_or(no)?;
    let common = rt.common;
    // SAFETY: the same exclusive, confirmed PCI window remains mapped.
    let config = unsafe { ptr::read_volatile(addr_of!((*common).config_generation)) };
    // Any subsequent teardown must reset this *new* queue separately.
    c.device_reset_receipt = None;
    c.device_reset_observation = None;
    c.device_mutated = true;
    let accepted =
        negotiate_after_pci_reset(common, c.has_registered_dma_authority(), rt.render_path);
    if accepted != Some(rt.negotiated_features) {
        return Err(no);
    }
    virtio_input::confirm_graphics_irq().map_err(|_| Stop::InterruptRetire)?;
    c.mark_queue_configured();
    if setup_queue(
        common,
        rt.base_uva as u64,
        rt.base_phys,
        rt.desc_uva as u64,
        rt.avail_uva as u64,
        rt.used_uva as u64,
    ) != rt.queue_size
    {
        return Err(no);
    }
    // SAFETY: setup selected the control queue in the pinned window.
    let off = unsafe { ptr::read_volatile(addr_of!((*common).queue_notify_off)) };
    if super::super::transport::validate_pci_notify_address_v1(
        rt.notify_base as usize,
        rt.notify_len as usize,
        off,
        rt.notify_mult,
    )
    .is_err()
        || unsafe { ptr::read_volatile(addr_of!((*common).config_generation)) } != config
        || !c.is_pre_runtime_ready()
    {
        return Err(no);
    }
    set_status(common, VIRTIO_STATUS_DRIVER_OK);
    fence(Ordering::SeqCst);
    // SAFETY: lifecycle custody still pins the PCI configuration mapping.
    let initial = unsafe { ptr::read_volatile(addr_of!((*common).device_status)) };
    if initial != ACTIVE && !repaint_barrier::requested(initial) {
        return Err(no);
    }
    rt.controlq_state = c
        .hand_controlq_to_runtime()
        .ok_or(Stop::ControlqCustodyMissing)?;
    if !c.is_runtime_owned() {
        return Err(Stop::ControlqCustodyMissing);
    }
    Ok(initial)
}

fn full(rt: &GpuRuntime) -> VirtioGpuRect {
    VirtioGpuRect {
        x: 0,
        y: 0,
        width: rt.fb_w,
        height: rt.fb_h,
    }
}

enum ReplayResult {
    Complete,
    Unconfirmed(repaint_barrier::Replay),
}

fn replay_frame(
    rt: &mut GpuRuntime,
    replay: repaint_barrier::Replay,
) -> Result<ReplayResult, Stop> {
    let no = Stop::PublicationInvariant;
    let damage = full(rt);
    // The visible mode can be a proper subrectangle of the resource.
    // Recreate the original reservation. A preferred mode is only a
    // request and can change again before the next DISPLAY event.
    rt.display_info_mode().ok_or(no)?;
    let replay = replay.accept(rt).ok_or(no)?;
    let (_, reserved_h) = rt.display_reservation().ok_or(no)?;
    let shown_h = core::mem::replace(&mut rt.fb_h, reserved_h);
    let made = rt.cmd_resource_create_2d();
    rt.fb_h = shown_h;
    if !made {
        return Err(no);
    }
    let replay = replay.accept(rt).ok_or(no)?;
    if !rt.cmd_resource_attach_backing_1() {
        return Err(no);
    }
    let replay = replay.accept(rt).ok_or(no)?;
    if !rt.cmd_set_scanout() {
        return Err(no);
    }
    let replay = replay.accept(rt).ok_or(no)?;
    if !rt.copy_framebuffer_damage_to_staging(damage) {
        return Err(no);
    }
    if !rt.cmd_transfer_to_host_rect_with_budget(damage, SUBMIT_SPIN_LIMIT) {
        return Ok(ReplayResult::Unconfirmed(replay));
    }
    let replay = replay.accept(rt).ok_or(no)?;
    if !rt.cmd_resource_flush_with_budget(rt.resource_id, damage, SUBMIT_SPIN_LIMIT) {
        return Ok(ReplayResult::Unconfirmed(replay));
    }
    if !replay
        .accept(rt)
        .is_some_and(repaint_barrier::Replay::complete)
        || !rt.staging_terminal_quiescent()
        || !rt.lifecycle_consistent_active(rt.lifecycle_generation)
        || status(rt) != ACTIVE
    {
        return Err(no);
    }
    Ok(ReplayResult::Complete)
}

fn preflight(rt: &GpuRuntime, owner: u64) -> Result<abi::pci_irq::Entry, Stop> {
    if owner == 0
        || owner != rt.lifecycle_generation
        || owner != GPU_LIFECYCLE_NEXT_GENERATION.load(Ordering::Acquire)
    {
        return Err(Stop::PublicationInvariant);
    }
    let entry = check_layout(rt)?;
    virtio_input::confirm_graphics_irq().map_err(|_| Stop::InterruptRetire)?;
    Ok(entry)
}

fn recover(rt: &mut GpuRuntime, owner: u64) -> Result<(), Stop> {
    let entry = preflight(rt, owner)?;
    let boundary =
        repaint_barrier::Boundary::capture(rt, owner).ok_or(Stop::ControlqCustodyMissing)?;
    forget_queue(rt, entry, &boundary)?;
    let replay = {
        let c = rt
            .lifecycle_custody
            .as_ref()
            .ok_or(Stop::ControlqCustodyMissing)?;
        boundary.stopped(rt, c).ok_or(Stop::DeviceResetReadback)?
    };
    let seen = new_queue(rt)?;
    // The idle and pending cases share one *linear* right to stop a
    // second queue. Never reinterpret a lost reply as an aborted effect.
    let interrupted =
        repaint_barrier::recheck(seen, status(rt)).ok_or(Stop::DeviceResetReadback)?;
    let retry = if interrupted {
        let c = rt
            .lifecycle_custody
            .as_ref()
            .ok_or(Stop::ControlqCustodyMissing)?;
        Some(
            replay
                .stop_again(rt, c)
                .ok_or(Stop::ControlqCustodyMissing)?,
        )
    } else {
        if status(rt) != ACTIVE {
            return Err(Stop::DeviceResetReadback);
        }
        match replay_frame(rt, replay)? {
            ReplayResult::Complete => None,
            ReplayResult::Unconfirmed(prefix) => {
                let c = rt
                    .lifecycle_custody
                    .as_ref()
                    .ok_or(Stop::ControlqCustodyMissing)?;
                Some(
                    prefix
                        .stop_outstanding(rt, c)
                        .ok_or(Stop::ControlqCustodyMissing)?,
                )
            }
        }
    };
    if let Some(boundary) = retry {
        if check_registered(rt)? != entry {
            return Err(Stop::InterruptRetire);
        }
        virtio_input::confirm_graphics_irq().map_err(|_| Stop::InterruptRetire)?;
        forget_queue(rt, entry, &boundary)?;
        let c = rt
            .lifecycle_custody
            .as_ref()
            .ok_or(Stop::ControlqCustodyMissing)?;
        let fresh = boundary.stopped(rt, c).ok_or(Stop::DeviceResetReadback)?;
        if new_queue(rt)? != ACTIVE || status(rt) != ACTIVE {
            return Err(Stop::DeviceResetReadback);
        }
        if check_registered(rt)? != entry {
            return Err(Stop::InterruptRetire);
        }
        if !matches!(replay_frame(rt, fresh)?, ReplayResult::Complete) {
            return Err(Stop::ControlqCustodyMissing);
        }
    }
    virtio_input::confirm_graphics_irq().map_err(|_| Stop::InterruptRetire)?;
    if status(rt) != ACTIVE {
        return Err(Stop::PublicationInvariant);
    }
    Ok(())
}

fn attempt(guard: &mut GpuRuntimeGuardV1, call: u32) -> bool {
    let generation = match &*guard.lifecycle {
        GpuLifecycleSlotV1::Active { generation, .. } => *generation,
        _ => return false,
    };
    match recover(guard, generation) {
        Ok(()) => {
            // Count the new synchronous flush exactly once. The old
            // abandoned notification does not certify a displayed frame.
            let frame = full(guard);
            PRESENT_BYTES_ACCUM.fetch_add(
                u64::from(frame.width) * u64::from(frame.height) * 4,
                Ordering::Relaxed,
            );
            PRESENT_RECTS_ACCUM.fetch_add(1, Ordering::Relaxed);
            PRESENT_CALLS_ACCUM.fetch_add(1, Ordering::Relaxed);
            PRESENT_FAILS.store(0, Ordering::Relaxed);
            GPU_HEALTHY.store(true, Ordering::Release);
            completed_cpu_frame(guard, Some(frame), call);
            true
        }
        Err(reason) => quarantine(guard, reason),
    }
}

fn quarantine(guard: &mut GpuRuntimeGuardV1, reason: Stop) -> bool {
    let generation = match &*guard.lifecycle {
        GpuLifecycleSlotV1::Active { generation, .. } => *generation,
        _ => return false,
    };
    if guard
        .lifecycle_custody
        .as_ref()
        .is_some_and(|c| matches!(&c.controlq, GpuControlqCloseCustodyV1::HandedToRuntime))
    {
        let _ = guard.hand_controlq_into_close_custody();
    }
    let custody = guard.take_quarantine_custody();
    *guard.lifecycle = GpuLifecycleSlotV1::Quarantined(GpuRollbackQuarantinedV1 {
        generation,
        reason,
        custody,
    });
    mark_gpu_lifecycle_unavailable("gpu_reset_not_confirmed");
    false
}

/// Hardware reset, NEEDS_RESET, or a bounded wait ended on the otherwise
/// active device. Do not consume a late used entry, release a page, or
/// treat that deadline as completion of the interrupted command.
pub(super) fn hardware(guard: &mut GpuRuntimeGuardV1, call: u32) -> Option<bool> {
    needs_rebuild(guard).then(|| attempt(guard, call))
}

/// One synchronous attempt under the current guard. A failed replay
/// quarantines the owner. Its commands never re-enter present_damage.
pub(super) fn after_timeout(guard: &mut GpuRuntimeGuardV1, call: u32) -> Option<bool> {
    (repaint_barrier::timeout(&guard.controlq_state) && needs_rebuild(guard))
        .then(|| attempt(guard, call))
}
