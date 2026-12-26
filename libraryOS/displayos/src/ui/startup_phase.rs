use core::sync::atomic::{AtomicU8, AtomicU64, Ordering};

pub const STARTUP_PHASE_SCHEMA: &str = "kagiroi.displayos.startup_phase_receipt.v1";

pub const PHASE_BOOT_ENTRY: u8 = 0;
pub const PHASE_FRAMEBUFFER_READY: u8 = 1;
pub const PHASE_FIRST_PAINT: u8 = 2;
pub const PHASE_INTERACTIVE_READY: u8 = 3;
pub const PHASE_SYSTEM_INIT: u8 = 4;
pub const PHASE_INPUT_READY: u8 = 5;
pub const PHASE_GPU_READY: u8 = 6;
pub const PHASE_STORAGE_QUEUED: u8 = 7;
pub const PHASE_READY: u8 = 8;
pub const PHASE_BLOCKED: u8 = 9;

static CURRENT_PHASE: AtomicU8 = AtomicU8::new(PHASE_BOOT_ENTRY);
static FIRST_SEEN_MS: [AtomicU64; 10] = [
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
    AtomicU64::new(0),
];
static BLOCKING_REASON_ID: AtomicU8 = AtomicU8::new(0);
static BOOTSTRAP_STEP_INDEX: AtomicU8 = AtomicU8::new(0);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StartupPhaseReceiptV1 {
    pub schema: &'static str,
    pub phase_id: u8,
    pub phase_label: &'static str,
    pub display_label: &'static str,
    pub blocking_reason: &'static str,
    pub first_paint_ms: u64,
    pub interactive_ready_ms: u64,
    pub gpu_ready_ms: u64,
    pub storage_queued_ms: u64,
    pub ready_ms: u64,
    pub bootstrap_step_index: u8,
    pub hud_visible_until_ready: bool,
    pub diagnostic_only: bool,
    pub development_evidence_only: bool,
    pub screenshot_is_proof: bool,
    pub serial_log_is_proof: bool,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

pub const STARTUP_PHASE_COUNT: usize = PHASE_BLOCKED as usize + 1;

/// When each phase was first reached, in milliseconds since power on; zero
/// for a phase that has not been reached.
pub fn startup_first_seen_ms() -> [u64; STARTUP_PHASE_COUNT] {
    core::array::from_fn(|phase| FIRST_SEEN_MS[phase].load(Ordering::Acquire))
}

/// Counter origin of this boot. Read once: the counter itself keeps running
/// when QEMU resets the guest, even when the first boot lasted under 10 s.
pub fn boot_base_ms() -> u64 {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        static ORIGIN: AtomicU64 = AtomicU64::new(u64::MAX);
        let cached = ORIGIN.load(Ordering::Acquire);
        if cached != u64::MAX {
            return cached;
        }
        if let Ok(origin) = kagiroi_rt::sys::syscall6(
            abi::syscall::SYS_EXO_PROC_STATS,
            0,
            0,
            0,
            abi::proc::PROC_STATS_MODE_BOOT_ORIGIN_V1 as usize,
            0,
            0,
        ) {
            ORIGIN.store(origin as u64, Ordering::Release);
            return origin as u64;
        }
    }
    // Older kernels and host renderers know only when this display started.
    first_display_tick(&startup_first_seen_ms())
}

/// A counter reading as time since this boot: what a person reads as "how
/// long after the start". Zero stays "not reached"; a reading of this boot is
/// at least 1 ms. After `restart` the counter runs on from the boot before.
pub fn since_boot_ms(at_ms: u64, base_ms: u64) -> u64 {
    match at_ms {
        0 => 0,
        at => at.saturating_sub(base_ms).max(1),
    }
}

pub(crate) fn first_display_tick(first_seen_ms: &[u64]) -> u64 {
    first_seen_ms
        .iter()
        .copied()
        .filter(|seen| *seen != 0)
        .min()
        .unwrap_or(0)
}

pub fn mark_phase(phase: u8, now_ms: u64) {
    let phase = phase.min(PHASE_BLOCKED);
    CURRENT_PHASE.store(phase, Ordering::Release);
    if let Some(slot) = FIRST_SEEN_MS.get(phase as usize) {
        if slot
            .compare_exchange(0, now_ms, Ordering::AcqRel, Ordering::Acquire)
            .is_ok()
        {
            crate::serial_println!(
                "[DISPLAYOS][STARTUP] phase={} now_ms={} step={}",
                phase_label(phase),
                now_ms,
                BOOTSTRAP_STEP_INDEX.load(Ordering::Acquire)
            );
        }
    }
}

pub fn mark_blocked(reason: StartupBlockerReason, now_ms: u64) {
    BLOCKING_REASON_ID.store(reason as u8, Ordering::Release);
    mark_phase(PHASE_BLOCKED, now_ms);
}

pub fn set_bootstrap_step_index(step: u8) {
    BOOTSTRAP_STEP_INDEX.store(step, Ordering::Release);
}

pub fn startup_phase_receipt_snapshot() -> StartupPhaseReceiptV1 {
    let phase_id = CURRENT_PHASE.load(Ordering::Acquire);
    let blocking_reason = blocking_reason_label(BLOCKING_REASON_ID.load(Ordering::Acquire));
    StartupPhaseReceiptV1 {
        schema: STARTUP_PHASE_SCHEMA,
        phase_id,
        phase_label: phase_label(phase_id),
        display_label: phase_display_label(phase_id),
        blocking_reason,
        first_paint_ms: first_seen(PHASE_FIRST_PAINT),
        interactive_ready_ms: first_seen(PHASE_INTERACTIVE_READY),
        gpu_ready_ms: first_seen(PHASE_GPU_READY),
        storage_queued_ms: first_seen(PHASE_STORAGE_QUEUED),
        ready_ms: first_seen(PHASE_READY),
        bootstrap_step_index: BOOTSTRAP_STEP_INDEX.load(Ordering::Acquire),
        hud_visible_until_ready: startup_phase_hud_auto_visible(),
        diagnostic_only: true,
        development_evidence_only: true,
        screenshot_is_proof: false,
        serial_log_is_proof: false,
        acceptance_eligible: phase_id == PHASE_READY && blocking_reason == "not_applicable",
        release_proof: false,
    }
}

pub fn startup_phase_hud_auto_visible() -> bool {
    CURRENT_PHASE.load(Ordering::Acquire) != PHASE_READY
}

fn first_seen(phase: u8) -> u64 {
    FIRST_SEEN_MS
        .get(phase as usize)
        .map(|slot| slot.load(Ordering::Acquire))
        .unwrap_or(0)
}

pub fn phase_label(phase: u8) -> &'static str {
    match phase {
        PHASE_BOOT_ENTRY => "boot_entry",
        PHASE_FRAMEBUFFER_READY => "framebuffer_ready",
        PHASE_FIRST_PAINT => "first_paint",
        PHASE_INTERACTIVE_READY => "interactive_ready",
        PHASE_SYSTEM_INIT => "system_init",
        PHASE_INPUT_READY => "input_ready",
        PHASE_GPU_READY => "gpu_ready",
        PHASE_STORAGE_QUEUED => "storage_queued",
        PHASE_READY => "ready",
        PHASE_BLOCKED => "blocked",
        _ => "unknown",
    }
}

fn phase_display_label(phase: u8) -> &'static str {
    match phase {
        PHASE_BOOT_ENTRY => "boot",
        PHASE_FRAMEBUFFER_READY => "fb",
        PHASE_FIRST_PAINT => "paint",
        PHASE_INTERACTIVE_READY => "ui",
        PHASE_SYSTEM_INIT => "sys",
        PHASE_INPUT_READY => "input",
        PHASE_GPU_READY => "gpu",
        PHASE_STORAGE_QUEUED => "stor",
        PHASE_READY => "ready",
        PHASE_BLOCKED => "block",
        _ => "unknown",
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StartupBlockerReason {
    NotApplicable = 0,
    VirtioProbeFailed = 1,
    RendererInitUnavailable = 2,
    StorageBootstrapQueued = 3,
}

fn blocking_reason_label(reason: u8) -> &'static str {
    match reason {
        0 => "not_applicable",
        1 => "virtio_probe_failed",
        2 => "renderer_init_unavailable",
        3 => "storage_bootstrap_queued",
        _ => "unknown_startup_blocker",
    }
}
