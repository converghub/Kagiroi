static INIT_FAIL_LOGGED: AtomicBool = AtomicBool::new(false);
static PRESENT_CALLS: AtomicU32 = AtomicU32::new(0);
static PRESENT_FAILS: AtomicU32 = AtomicU32::new(0);
static PRESENT_FAIL_LOGGED: AtomicBool = AtomicBool::new(false);
static PRESENT_BYTES_ACCUM: AtomicU64 = AtomicU64::new(0);
static PRESENT_RECTS_ACCUM: AtomicU64 = AtomicU64::new(0);
static PRESENT_CALLS_ACCUM: AtomicU64 = AtomicU64::new(0);
static FB_FULL_BYTES: AtomicU64 = AtomicU64::new(0);
static GPU_HEALTHY: AtomicBool = AtomicBool::new(true);
static GPU_UNHEALTHY_LOGGED: AtomicBool = AtomicBool::new(false);
static SET_SCANOUT_CALLS: AtomicU32 = AtomicU32::new(0);
static SURFACE_ZERO_COPY_BLOCK_LOGS: AtomicU32 = AtomicU32::new(0);
static SURF_SCANOUT_FAILS: AtomicU32 = AtomicU32::new(0);
static RUNTIME_BUSY_LOGS: AtomicU32 = AtomicU32::new(0);

#[derive(Clone, Copy)]
pub struct PresentStats {
    pub calls: u64,
    pub bytes: u64,
    pub rects: u64,
    pub full_bytes: u64,
}

pub fn take_present_stats() -> PresentStats {
    PresentStats {
        calls: PRESENT_CALLS_ACCUM.swap(0, Ordering::Relaxed),
        bytes: PRESENT_BYTES_ACCUM.swap(0, Ordering::Relaxed),
        rects: PRESENT_RECTS_ACCUM.swap(0, Ordering::Relaxed),
        full_bytes: FB_FULL_BYTES.load(Ordering::Relaxed),
    }
}

struct GpuRuntimeGuardV1 {
    lifecycle: crate::util::sync::MutexGuard<'static, GpuLifecycleSlotV1>,
}

impl core::ops::Deref for GpuRuntimeGuardV1 {
    type Target = GpuRuntime;

    fn deref(&self) -> &Self::Target {
        match &*self.lifecycle {
            GpuLifecycleSlotV1::Active { runtime, .. } => runtime,
            _ => unreachable!("GpuRuntimeGuardV1 is only constructed for Active"),
        }
    }
}

impl core::ops::DerefMut for GpuRuntimeGuardV1 {
    fn deref_mut(&mut self) -> &mut Self::Target {
        match &mut *self.lifecycle {
            GpuLifecycleSlotV1::Active { runtime, .. } => runtime,
            _ => unreachable!("GpuRuntimeGuardV1 is only constructed for Active"),
        }
    }
}

#[inline(always)]
fn try_lock_runtime(tag: &'static str) -> Option<GpuRuntimeGuardV1> {
    // Avoid unbounded spins if another GPU path is wedged.
    let start_ms = orchestrator::monotonic_ms();
    let mut spins = 0u32;
    loop {
        if let Some(guard) = GPU_LIFECYCLE.try_lock() {
            if matches!(&*guard, GpuLifecycleSlotV1::Active { .. }) {
                return Some(GpuRuntimeGuardV1 { lifecycle: guard });
            }
            return None;
        }
        spins = spins.wrapping_add(1);
        if spins >= 128 || orchestrator::monotonic_ms().saturating_sub(start_ms) > 2 {
            let n = RUNTIME_BUSY_LOGS.fetch_add(1, Ordering::Relaxed) + 1;
            if n <= 4 || n.is_power_of_two() {
                crate::serial_println!("[GUI][GPU] runtime lock busy tag={}", tag);
            }
            return None;
        }
        core::hint::spin_loop();
    }
}

pub fn is_healthy() -> bool {
    GPU_HEALTHY.load(Ordering::Acquire)
}

pub fn is_active() -> bool {
    matches!(&*GPU_LIFECYCLE.lock(), GpuLifecycleSlotV1::Active { .. })
}

pub fn scanout_is_framebuffer() -> bool {
    let Some(guard) = try_lock_runtime("scanout_is_framebuffer") else {
        return false;
    };
    guard.scanout_is_framebuffer()
}

pub fn scanout_surface_win() -> Option<u16> {
    let guard = try_lock_runtime("scanout_surface_win")?;
    if guard.scanout_win == 0 {
        None
    } else {
        Some(guard.scanout_win)
    }
}

pub fn set_scanout_framebuffer() -> bool {
    let Some(mut guard) = try_lock_runtime("scanout_framebuffer") else {
        return false;
    };
    let rt = &mut *guard;
    // An output waiting for its first frame takes the scanout by itself.
    if rt.scanout_is_framebuffer() || rt.output_handover_pending() {
        return true;
    }
    if !rt.cmd_set_scanout() {
        return false;
    }
    rt.scanout_win = 0;
    crate::serial_println!(
        "[GUI][GPU] scanout=fb w={} h={}",
        rt.scanout_w,
        rt.scanout_h
    );
    true
}

pub fn set_scanout_surface(
    win_id: u16,
    ptr: *const u32,
    stride_px: usize,
    w: usize,
    h: usize,
) -> bool {
    let call = SET_SCANOUT_CALLS.fetch_add(1, Ordering::Relaxed);
    if ptr.is_null() || stride_px == 0 || w == 0 || h == 0 {
        if call < 4 {
            crate::serial_println!(
                "[GUI][GPU] set_scanout_surface call={} win={} ptr_ok=0 stride={} w={} h={}",
                call + 1,
                win_id,
                stride_px,
                w,
                h
            );
        }
        return false;
    }
    let Some(mut guard) = try_lock_runtime("scanout_surface") else {
        return false;
    };
    let rt = &mut *guard;
    if call < 4 {
        crate::serial_println!(
            "[GUI][GPU] set_scanout_surface call={} win={} ptr_ok=1 stride={} w={} h={} scanout_set={} scanout_fb={}",
            call + 1,
            win_id,
            stride_px,
            w,
            h,
            rt.scanout_set as u8,
            rt.scanout_is_framebuffer() as u8
        );
    }
    if !rt.scanout_set {
        return false;
    }
    if !rt.scanout_is_framebuffer() {
        return false;
    }
    let blocker = match require_surface_zero_copy_attach_receipt() {
        Err(blocker) => blocker,
        Ok(()) => return false,
    };
    let n = SURF_SCANOUT_FAILS.fetch_add(1, Ordering::Relaxed);
    if n < 4 || n.is_power_of_two() {
        crate::serial_println!(
            "[GUI][GPU] set_scanout_surface status=blocked blocking_reason={} win={} w={} h={} stride={}",
            blocker.blocking_reason(),
            win_id,
            w,
            h,
            stride_px
        );
    }
    false
}

fn mark_unhealthy(tag: &str) {
    let was_healthy = GPU_HEALTHY.swap(false, Ordering::AcqRel);
    clear_flight_receipts();
    if was_healthy && !GPU_UNHEALTHY_LOGGED.swap(true, Ordering::AcqRel) {
        crate::serial_println!("[GUI][GPU] unhealthy tag={}", tag);
    }
}

fn reset_health() {
    GPU_HEALTHY.store(true, Ordering::Release);
    GPU_UNHEALTHY_LOGGED.store(false, Ordering::Release);
    PRESENT_FAILS.store(0, Ordering::Release);
    PRESENT_FAIL_LOGGED.store(false, Ordering::Release);
}
