// The display mode while DisplayOS runs. A DISPLAY event (the host window
// changed size, or a remote viewer asked for one) makes a later poll read the
// device's preferred mode and, when it lies inside the framebuffer reserved at
// boot, show that size. No guest memory is allocated, mapped or released.
//
// The CPU renderer keeps its one scanout resource and its rows as reserved; a
// mode is the part of that resource the scanout shows.
//
// The GPU renderer draws through a pipeline made for one output whose rows are
// exactly as long as it is wide, so a mode is an output of its own: the frame
// in flight and the pipeline of the old output come to an end, an output of
// the new size is made under the other of two ids (its backing is the start of
// the same reserved range), and the pipeline starts again for it with the
// next frame. The scanout keeps showing the old output until that frame is
// drawn, then takes the new one, and only then is the old one released.

/// Whether this display's mode is followed at all. A fixed display (the
/// default, `edid=off`) keeps the size it booted with whatever its window
/// reports, as it always has.
static DISPLAY_MODE_FOLLOWS: AtomicBool = AtomicBool::new(false);
/// DISPLAY events already answered by a poll.
static DISPLAY_MODE_EVENTS_SEEN: AtomicU32 = AtomicU32::new(0);
/// A mode the driver took while it started; the first poll hands it to the UI.
static DISPLAY_MODE_FROM_INIT: AtomicBool = AtomicBool::new(false);

/// DISPLAY events as last counted by a poll of the GPU renderer, and when
/// that count last changed.
static DISPLAY_MODE_EVENTS_HEARD: AtomicU32 = AtomicU32::new(0);
static DISPLAY_MODE_HEARD_MS: AtomicU64 = AtomicU64::new(0);
/// The GPU renderer has heard of a size and has not answered yet.
static DISPLAY_MODE_AWAITED: AtomicBool = AtomicBool::new(false);
/// How long the GPU renderer waits after the last DISPLAY event. A window
/// being dragged asks for a size at every step, and each new output costs a
/// pipeline start; the size the drag comes to rest at is the one taken. The
/// CPU renderer follows every step.
const DISPLAY_MODE_SETTLE_MS: u64 = 120;

/// Whether the request last heard at `heard_ms` has rested long enough.
pub(crate) fn display_mode_settled(heard_ms: u64, now_ms: u64) -> bool {
    now_ms.saturating_sub(heard_ms) >= DISPLAY_MODE_SETTLE_MS
}

/// The output of the GPU renderer for `mode`: its row length and its size in
/// bytes. Its rows hold exactly the pixels of the display.
pub(crate) fn dawn_output_for(mode: (u32, u32)) -> Option<(u32, u32)> {
    let pitch = mode.0.checked_mul(4)?;
    Some((pitch, pitch.checked_mul(mode.1)?))
}

/// The id the next output takes: the one the scanout does not show.
pub(crate) fn next_dawn_output(scanout: u32) -> u32 {
    let [first, second] = virgl_composition::DESKTOP_OUTPUTS;
    if scanout == first { second } else { first }
}

/// The smallest mode taken from the host: the smallest desktop (640 x 400
/// units) at the scale this image is built for. A window being dragged shut
/// asks for sizes no desktop fits; those leave the mode as it is.
const DISPLAY_MODE_MIN: (u32, u32) = libos_common::build_display_scale!().min_display();

/// The mode to show for the device's preferred `requested` size: each side
/// held inside the reservation, or none when the request is unusable.
pub(crate) fn display_mode_within(
    requested: (u32, u32),
    reserved: (u32, u32),
) -> Option<(u32, u32)> {
    if requested.0 < DISPLAY_MODE_MIN.0
        || requested.1 < DISPLAY_MODE_MIN.1
        || reserved.0 < DISPLAY_MODE_MIN.0
        || reserved.1 < DISPLAY_MODE_MIN.1
    {
        return None;
    }
    Some((requested.0.min(reserved.0), requested.1.min(reserved.1)))
}

/// Coverage uses the visible frame as its denominator. Start another sample
/// interval when the mode changes so it cannot contain work from both modes.
fn reset_present_stats_for_mode(width: u32, height: u32) {
    FB_FULL_BYTES.store(u64::from(width) * u64::from(height) * 4, Ordering::Relaxed);
    PRESENT_BYTES_ACCUM.store(0, Ordering::Relaxed);
    PRESENT_RECTS_ACCUM.store(0, Ordering::Relaxed);
    PRESENT_CALLS_ACCUM.store(0, Ordering::Relaxed);
}

impl GpuRuntime {
    /// The visible pixels reserved at boot. A resource row includes alignment
    /// padding, which the desktop and its clients must never expose as pixels.
    fn display_reservation(&self) -> Option<(u32, u32)> {
        let (width, height, _) = self.backing?.layout.dimensions();
        Some((width, height))
    }

    /// The renderers that show another size while they run: the CPU one by
    /// showing a part of its resource, the GPU desktop by a new output.
    fn display_mode_can_change(&self) -> bool {
        !self.split_output()
            && DISPLAY_MODE_FOLLOWS.load(Ordering::Acquire)
            && matches!(
                self.render_path,
                GpuRenderPathV1::Cpu2d | GpuRenderPathV1::DawnBackdrop
            )
            && self.scanout_set
    }

    /// Take `mode` as the size of the output the GPU renderer draws next.
    fn set_dawn_output_geometry(&mut self, mode: (u32, u32)) -> bool {
        let Some((pitch, bytes)) = dawn_output_for(mode) else {
            return false;
        };
        let reserved = self
            .backing
            .map_or(self.fb_bytes as usize, |b| b.layout.framebuffer_bytes());
        if bytes as usize > reserved {
            return false;
        }
        (self.fb_w, self.fb_h) = mode;
        self.fb_pitch = pitch;
        self.fb_bytes = bytes;
        true
    }

    /// The GPU desktop follows the size its display asks for. Returns the new
    /// mode once an output of that size exists; the caller lays the desktop
    /// out again and its next frame starts the pipeline for that output.
    /// Returns `None` with the events left unanswered while a frame is still
    /// with the device or an earlier output waits for its first frame, so a
    /// later poll comes back.
    fn follow_dawn_display(&mut self, events: u32) -> Option<(u32, u32)> {
        // One change at a time: the output made for the last one takes the
        // scanout with its first frame, which the desktop is about to draw.
        if self.output_handover_pending() {
            return None;
        }
        // The frame in flight comes to an end first.
        if self.dawn_flight.is_some() {
            match self.poll_desktop_flight(true) {
                Ok(true) => {}
                Ok(false) => return None,
                Err(error) => return self.dawn_display_failed("frame", error),
            }
        }
        // The session owns the control queue while it lives, so it asks; a
        // display that asks for the size it has leaves everything as it is.
        let requested = if self.virgl_composition.is_some() {
            match self.composition_display_info() {
                Ok(mode) => Some(mode),
                Err(error) => return self.dawn_display_failed("display info", error),
            }
        } else {
            self.display_info_mode()
        };
        // The events are answered from here on, whatever the device said.
        DISPLAY_MODE_EVENTS_SEEN.store(events, Ordering::Release);
        DISPLAY_MODE_AWAITED.store(false, Ordering::Release);
        let requested = requested?;
        let mode = display_mode_within(requested, self.display_reservation()?)?;
        let previous = (self.fb_w, self.fb_h, self.fb_pitch, self.fb_bytes);
        if mode == (previous.0, previous.1) {
            return None;
        }
        // Whatever draws into the old output ends: the session with every
        // resource and object it made. From here the legacy commands are free
        // again, and until the next frame there is no session.
        let started = orchestrator::monotonic_ms();
        if self.virgl_composition.is_some() {
            if let Err(error) = self.cleanup_composition() {
                return self.dawn_display_failed("cleanup", error);
            }
            self.virgl_composition = None;
        }
        self.dawn_pending_damage = None;
        self.dawn_boot_resident = None;
        self.dawn_resident_grains = None;
        forget_dawn_session();
        // The new output takes the id the scanout does not show.
        let shown = self.resource_id;
        self.resource_id = next_dawn_output(shown);
        let made = self.set_dawn_output_geometry(mode)
            && self.cmd_resource_create_2d()
            && self.cmd_resource_attach_backing_1();
        crate::serial_println!(
            "[GUI][GPU] display mode {}x{} -> {}x{} requested={}x{} output={} shown={} events={} ok={} closed_ms={}",
            previous.0,
            previous.1,
            mode.0,
            mode.1,
            requested.0,
            requested.1,
            self.resource_id,
            shown,
            events,
            made,
            orchestrator::monotonic_ms().saturating_sub(started)
        );
        if made {
            return Some(mode);
        }
        // No new output: the next frame draws into the old one again.
        self.resource_id = shown;
        (self.fb_w, self.fb_h, self.fb_pitch, self.fb_bytes) = previous;
        None
    }

    #[cold]
    fn dawn_display_failed(
        &mut self,
        step: &str,
        error: virgl_composition::Error,
    ) -> Option<(u32, u32)> {
        crate::serial_println!(
            "[GUI][GPU] display mode change stopped at {} error={:?}",
            step,
            error
        );
        if let Some(session) = self.virgl_composition.as_mut() {
            session.invalidate(error);
        }
        mark_unhealthy("dawn_display_mode_change_failed");
        None
    }

    /// Observe the preceding frame without waiting inside the shell loop.
    /// Its used entry and frame witness must be consumed before the mode
    /// query can reuse the queue. A synchronous owner keeps the normal
    /// staging check and an outstanding asynchronous owner keeps its buffers.
    fn display_mode_queue_ready(&mut self) -> bool {
        #[cfg(any(test, all(target_arch = "aarch64", target_os = "none")))]
        if repaint_barrier::reset_pending(self) {
            return false;
        }
        if self.composition_blocks_legacy() {
            return false;
        }
        if self.controlq_state.submission().is_some_and(|submission| {
            submission.completion_mode == GpuControlqCompletionModeV1::AsyncPresent
        }) {
            return self.observe_present_async_terminal_once() == PresentAsyncStateV1::Completed
                && self.retire_completed_async_present();
        }
        self.staging_terminal_quiescent()
    }

    /// Point the scanout at `mode`. On a refusal the old mode stays.
    fn set_display_mode(&mut self, mode: (u32, u32)) -> bool {
        let previous = (self.fb_w, self.fb_h);
        (self.fb_w, self.fb_h) = mode;
        if self.cmd_set_scanout() {
            self.scanout_win = 0;
            return true;
        }
        (self.fb_w, self.fb_h) = previous;
        false
    }
}

/// Whether the GPU renderer has heard of a display size it does not show yet.
/// The shell loop comes back without sleeping while this holds, so the
/// request is taken once it has rested.
pub(crate) fn display_mode_awaited() -> bool {
    DISPLAY_MODE_AWAITED.load(Ordering::Acquire) && GPU_HEALTHY.load(Ordering::Acquire)
}

/// Answer DISPLAY events: returns the new mode when the scanout now shows a
/// different size, and the caller lays the desktop out again for it. Cheap
/// when nothing happened (one atomic load).
pub(crate) fn poll_display_mode() -> Option<(u32, u32)> {
    let events = crate::drivers::input::virtio_input::graphics_display_events();
    let from_init = DISPLAY_MODE_FROM_INIT.load(Ordering::Acquire);
    if !from_init && events == DISPLAY_MODE_EVENTS_SEEN.load(Ordering::Acquire) {
        return None;
    }
    if !GPU_HEALTHY.load(Ordering::Acquire) {
        return None;
    }
    let mut lifecycle = GPU_LIFECYCLE.try_lock()?;
    let GpuLifecycleSlotV1::Active { runtime: rt, .. } = &mut *lifecycle else {
        return None;
    };
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    if repaint_barrier::reset_pending(rt) {
        // Leave the DISPLAY event unread. Pass the pending reset to the
        // ordinary presenter only after releasing the lifecycle lock.
        drop(lifecycle);
        let _ = present_damage(&[]);
        return None;
    }
    if from_init {
        DISPLAY_MODE_FROM_INIT.store(false, Ordering::Release);
        return Some((rt.fb_w, rt.fb_h));
    }
    if !rt.display_mode_can_change() {
        DISPLAY_MODE_EVENTS_SEEN.store(events, Ordering::Release);
        return None;
    }
    if rt.render_path == GpuRenderPathV1::DawnBackdrop {
        DISPLAY_MODE_AWAITED.store(true, Ordering::Release);
        let now = orchestrator::monotonic_ms();
        if DISPLAY_MODE_EVENTS_HEARD.swap(events, Ordering::AcqRel) != events {
            DISPLAY_MODE_HEARD_MS.store(now, Ordering::Release);
            return None;
        }
        if !display_mode_settled(DISPLAY_MODE_HEARD_MS.load(Ordering::Acquire), now) {
            return None;
        }
        return rt.follow_dawn_display(events);
    }
    // A frame in flight owns the control queue; ask again on the next poll.
    if !rt.display_mode_queue_ready() {
        return None;
    }
    let requested = rt.display_info_mode()?;
    DISPLAY_MODE_EVENTS_SEEN.store(events, Ordering::Release);
    let reserved = rt.display_reservation()?;
    let mode = display_mode_within(requested, reserved)?;
    if mode == (rt.fb_w, rt.fb_h) {
        return None;
    }
    let previous = (rt.fb_w, rt.fb_h);
    let changed = rt.set_display_mode(mode);
    crate::serial_println!(
        "[GUI][GPU] display mode {}x{} -> {}x{} requested={}x{} reserved={}x{} events={} ok={}",
        previous.0,
        previous.1,
        mode.0,
        mode.1,
        requested.0,
        requested.1,
        reserved.0,
        reserved.1,
        events,
        changed
    );
    changed.then_some(mode)
}

#[cfg(test)]
mod display_mode_tests {
    use super::*;

    #[test]
    fn follows_the_requested_mode_inside_each_reserved_axis() {
        let reservation = (2560, 1440);
        for (request, result) in [
            ((1920, 1080), Some((1920, 1080))),
            ((1024, 768), Some((1024, 768))),
            ((1280, 720), Some((1280, 720))),
            ((3840, 2160), Some(reservation)),
            ((1024, 2000), Some((1024, 1440))),
            ((640, 400), Some((640, 400))),
            ((639, 720), None),
            ((1280, 399), None),
        ] {
            assert_eq!(display_mode_within(request, reservation), result);
        }
        assert!(display_mode_within((1024, 768), (0, 768)).is_none());
        assert!(display_mode_within((1024, 768), (1024, 399)).is_none());
    }

    #[test]
    fn a_gpu_output_has_rows_as_long_as_its_display_and_the_id_the_scanout_does_not_show() {
        assert_eq!(dawn_output_for((1280, 720)), Some((5120, 3_686_400)));
        assert_eq!(dawn_output_for((1366, 768)), Some((5464, 4_196_352)));
        assert_eq!(dawn_output_for((3840, 2160)), Some((15360, 33_177_600)));
        assert!(dawn_output_for((u32::MAX, 2)).is_none());
        assert!(dawn_output_for((65536, 65536)).is_none());
        let [first, second] = virgl_composition::DESKTOP_OUTPUTS;
        assert_ne!(first, second);
        assert_eq!(next_dawn_output(first), second);
        assert_eq!(next_dawn_output(second), first);
        // A request rests before the GPU renderer takes it.
        assert!(!display_mode_settled(1000, 1000));
        assert!(!display_mode_settled(
            1000,
            1000 + DISPLAY_MODE_SETTLE_MS - 1
        ));
        assert!(display_mode_settled(1000, 1000 + DISPLAY_MODE_SETTLE_MS));
        assert!(!display_mode_settled(1000, 900));
    }
}
