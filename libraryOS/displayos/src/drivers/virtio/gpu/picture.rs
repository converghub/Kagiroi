// What the display shows, for a picture of it (`runtime::picture`).

impl GpuRuntime {
    /// The output the GPU drew comes back into the memory it was made with:
    /// the frame in flight ends first, then the session reads its output.
    /// False while that cannot be done now.
    fn read_output_back(&mut self) -> bool {
        use virgl_composition::Phase;
        if self.dawn_flight.is_some() && !matches!(self.poll_desktop_flight(true), Ok(true)) {
            return false;
        }
        let Some(session) = self.virgl_composition.as_mut() else {
            return false;
        };
        let c = session.pipeline.config();
        if c.backing_bytes != self.fb_bytes
            || (c.output_width, c.output_height, c.output_stride)
                != (self.fb_w, self.fb_h, self.fb_pitch)
            || session.pipeline.phase() != Phase::Ready
            || session.pipeline.begin_picture().is_err()
            || self.run_composition_command().is_err()
        {
            return false;
        }
        let session = self.virgl_composition.as_mut().unwrap();
        // Like the question of the display's size, it is no part of a frame.
        session.shared_detached = session.last_terminal.map(|t| t.queue.fence_id);
        fence(Ordering::Acquire);
        session.pipeline.phase() == Phase::Ready
    }
}

/// The `part` (x, y, width, height; `None`: all) of what the display shows.
/// `None` when it cannot be read now.
pub(crate) fn picture(
    part: Option<(i32, i32, i32, i32)>,
) -> Option<crate::runtime::picture_core::Picture> {
    let taken = |base: usize, bytes: usize, size: (u32, u32), pitch: u32| {
        // SAFETY: `base` is the mapped memory of the display, `bytes` long.
        // Nothing else of DisplayOS draws while this borrows it: its tasks
        // run one after another.
        let screen = unsafe { core::slice::from_raw_parts(base as *const u8, bytes) };
        crate::runtime::picture_core::Picture::taken(
            screen,
            (size.0 as usize, size.1 as usize),
            pitch as usize,
            part,
        )
    };
    let mut lifecycle = GPU_LIFECYCLE.try_lock()?;
    if let GpuLifecycleSlotV1::Active { runtime: rt, .. } = &mut *lifecycle
        && rt.virgl_composition.is_some()
    {
        if !GPU_HEALTHY.load(Ordering::Acquire) || !rt.read_output_back() {
            return None;
        }
        return taken(
            rt.fb_base_uva,
            rt.fb_bytes as usize,
            (rt.fb_w, rt.fb_h),
            rt.fb_pitch,
        );
    }
    let info = framebuffer::fb_info().filter(|info| info.bpp == 32)?;
    let base = framebuffer::fb_base_uva()?;
    let bytes = info.pitch as usize * info.height as usize;
    taken(base, bytes, (info.width, info.height), info.pitch)
}
