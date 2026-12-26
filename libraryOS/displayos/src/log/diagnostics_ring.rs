use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};

use crate::util::sync::Mutex;

use crate::LibOsFlavor;
use crate::namespace_registry;
use crate::orchestrator;
use crate::runtime::progress;
#[cfg(not(target_arch = "aarch64"))]
use crate::syscall;
use kagiroi_compat_rt as lc_display_diag_ring;
use libos_common::bootinfo::BootInfo;
use libos_common::cap::Capability;
#[cfg(not(target_arch = "aarch64"))]
use libos_common::cap::Perm;
use libos_common::eventtx;
use libos_common::telemetry_ring as ring;

static DIAG_RING_READY: AtomicBool = AtomicBool::new(false);
static DIAG_RING_CLAIMED: AtomicBool = AtomicBool::new(false);
static DIAG_RING_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static DIAG_RING_JSONL_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static DIAG_RING_LAST_SEQ: AtomicU64 = AtomicU64::new(0);
static DIAG_RING_LAST_MS: AtomicU64 = AtomicU64::new(0);
/// When the ring was last looked into: what was heard is as old as it was
/// then, however long this process did not get to look.
static DIAG_RING_LAST_POLL_MS: AtomicU64 = AtomicU64::new(0);
static DIAG_RING_LAST_WAYLAND_HINT_SEQ: AtomicU64 = AtomicU64::new(0);
static DIAG_RING_POP_ERR_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static DIAG_RING_HINT_SKIP_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static DIAG_RING_STALL_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static DIAG_PROGRESS_LAST_MS: AtomicU64 = AtomicU64::new(0);
static DIAG_PROGRESS_LOG_COUNT: AtomicU32 = AtomicU32::new(0);
static DIAG_DOORBELL_RATE: AtomicU32 = AtomicU32::new(0);
static DIAG_DOORBELL_BURST: AtomicU32 = AtomicU32::new(0);
static DIAG_DOORBELL_EVENT_ID: AtomicU32 = AtomicU32::new(0);

const DIAG_PROGRESS_MIN_INTERVAL_MS: u64 = 40;
const DIAG_PROGRESS_MIN_INTERVAL_SINGLE_MS: u64 = 250;
const DIAG_RING_STALL_LIMIT_MS: u64 = 500;

static DIAG_RING_CAPS: Mutex<Option<[Capability; ring::TELEMETRY_RING_PAGE_COUNT]>> =
    Mutex::new(None);
static DIAG_DOORBELL_CAP: Mutex<Option<Capability>> = Mutex::new(None);

#[derive(Clone, Copy, Debug)]
pub(crate) struct DiagnosticsDoorbellSnapshot {
    pub(crate) rate: u32,
    pub(crate) burst: u32,
    pub(crate) event_id: u32,
    pub(crate) ready: bool,
}

pub(crate) fn diagnostics_doorbell_snapshot() -> DiagnosticsDoorbellSnapshot {
    DiagnosticsDoorbellSnapshot {
        rate: DIAG_DOORBELL_RATE.load(Ordering::Acquire),
        burst: DIAG_DOORBELL_BURST.load(Ordering::Acquire),
        event_id: DIAG_DOORBELL_EVENT_ID.load(Ordering::Acquire),
        ready: DIAG_RING_READY.load(Ordering::Acquire),
    }
}

pub(crate) fn init_for_display(boot_info_ptr: *const BootInfo) -> libos_common::Result<()> {
    if DIAG_RING_READY.load(Ordering::Acquire) {
        return Ok(());
    }

    let caps = unsafe { ring::select_ring_caps_from_bootinfo(boot_info_ptr) }?;
    // This consumer initializes the queue once. Do not publish a ready
    // header or claim ownership of a prefix of the delegated window.
    #[cfg(target_arch = "aarch64")]
    super::diagnostics_map::install(&caps)?;
    #[cfg(not(target_arch = "aarch64"))]
    for (idx, cap) in caps.iter().enumerate() {
        let vaddr = ring::TELEMETRY_RING_BASE_UVA + idx * ring::TELEMETRY_RING_PAGE_SIZE;
        syscall::exo_page_map(None, cap, vaddr, Perm::R | Perm::W)?;
    }
    ring::mark_mapped();

    #[cfg(target_arch = "aarch64")]
    if !unsafe {
        libos_common::hello_hotload::initialize_diagnostics_page(
            ring::HELLO_HOTLOAD_DIAGNOSTICS_PAGE_UVA,
        )
    } {
        return Err(libos_common::Error::InvalidArgument);
    }

    let layout_v2 = ring::TelemetryRingLayoutV2::new();
    ring::init_consumer_header_v2(ring::TELEMETRY_RING_BASE_UVA, layout_v2);
    let _ = ring::diag_flags_sync(ring::TELEMETRY_RING_BASE_UVA);
    {
        let hdr = unsafe { &*ring::header_ptr_v2(ring::TELEMETRY_RING_BASE_UVA) };
        if hdr.magic != ring::TELEMETRY_RING_MAGIC
            || hdr.version != ring::TELEMETRY_RING_VERSION_V2
            || hdr.entry_stride != layout_v2.entry_stride as u32
            || hdr.entry_count == 0
        {
            let meta = abi::bootchk::BootchkRingMeta {
                base_uva: ring::TELEMETRY_RING_BASE_UVA as u64,
                base_kva: 0,
                magic: hdr.magic as u64,
                version: hdr.version,
                entry_count: hdr.entry_count,
                stride: hdr.entry_stride,
                head: hdr.head.load(Ordering::Acquire),
                tail: hdr.tail.load(Ordering::Acquire),
                seq: hdr.seq.load(Ordering::Acquire),
                latch: 0,
                canary_hdr: 0,
                canary_tail: 0,
                owner_pid: crate::DISPLAYOS_PID,
                expected_magic: ring::TELEMETRY_RING_MAGIC as u64,
                expected_version: ring::TELEMETRY_RING_VERSION_V2,
                expected_count: layout_v2.entry_count,
                expected_stride: layout_v2.entry_stride as u32,
                head_status: 0,
                tail_status: 0,
            };
            crate::serial_println!(
                "{}",
                abi::bootchk::BootchkRingError {
                    id: "telemetry_ring",
                    reason: "header",
                    meta
                }
            );
            let _ = lc_display_diag_ring::exo_abort();
            loop {
                core::hint::spin_loop();
            }
        }
    }

    let mut doorbell = Capability::default();
    let rate = libos_common::kxps_generated::CH_DIAGNOSTICS_TO_DISPLAY.doorbell_rate;
    let burst = libos_common::kxps_generated::CH_DIAGNOSTICS_TO_DISPLAY.doorbell_burst;
    DIAG_DOORBELL_RATE.store(rate, Ordering::Release);
    DIAG_DOORBELL_BURST.store(burst, Ordering::Release);
    match eventtx::event_create(&mut doorbell, rate, burst, crate::DISPLAYOS_PID) {
        Ok(()) => {
            ring::publish_doorbell_cap(ring::TELEMETRY_RING_BASE_UVA, &doorbell);
            *DIAG_DOORBELL_CAP.lock() = Some(doorbell);
            DIAG_DOORBELL_EVENT_ID.store(eventtx::event_id_of(&doorbell), Ordering::Release);
            crate::serial_println!(
                "[DIAG][telemetry] ring doorbell ready rate={} burst={} event_id={}",
                rate,
                burst,
                eventtx::event_id_of(&doorbell)
            );
        }
        Err(err) => {
            crate::serial_println!(
                "[DIAG][telemetry] ring doorbell create failed err={:?}",
                err
            );
        }
    }

    *DIAG_RING_CAPS.lock() = Some(caps);
    DIAG_RING_READY.store(true, Ordering::Release);
    DIAG_RING_CLAIMED.store(true, Ordering::Release);
    crate::serial_println!(
        "[DIAG][telemetry] ring init ok pages={}",
        ring::TELEMETRY_RING_PAGE_COUNT
    );
    Ok(())
}

pub(crate) fn grant_to(pid: u32) -> libos_common::Result<()> {
    if !DIAG_RING_READY.load(Ordering::Acquire) {
        return Err(libos_common::Error::NotFound);
    }
    if !DIAG_RING_CLAIMED.load(Ordering::Acquire) {
        return Err(libos_common::Error::NotFound);
    }
    let caps = DIAG_RING_CAPS.lock();
    let Some(caps) = caps.as_ref() else {
        return Err(libos_common::Error::NotFound);
    };
    for cap in caps.iter() {
        lc_display_diag_ring::exo_grant(pid, cap)?;
    }
    if let Some(cap) = *DIAG_DOORBELL_CAP.lock() {
        lc_display_diag_ring::exo_grant(pid, &cap)?;
    }
    crate::serial_println!("[DIAG][telemetry] ring grant ok pid={}", pid);
    Ok(())
}

pub(crate) fn update_diagnostics_doorbell(rate: u32, burst: u32) -> libos_common::Result<u32> {
    if !DIAG_RING_READY.load(Ordering::Acquire) {
        return Err(libos_common::Error::NotFound);
    }
    if !ring::ring_ready(ring::TELEMETRY_RING_BASE_UVA) {
        return Err(libos_common::Error::NotFound);
    }
    let mut doorbell = Capability::default();
    eventtx::event_create(&mut doorbell, rate, burst, crate::DISPLAYOS_PID)?;
    ring::publish_doorbell_cap(ring::TELEMETRY_RING_BASE_UVA, &doorbell);
    *DIAG_DOORBELL_CAP.lock() = Some(doorbell);
    DIAG_DOORBELL_RATE.store(rate, Ordering::Release);
    DIAG_DOORBELL_BURST.store(burst, Ordering::Release);
    let event_id = eventtx::event_id_of(&doorbell);
    DIAG_DOORBELL_EVENT_ID.store(event_id, Ordering::Release);
    Ok(event_id)
}

fn take_wayland_expected_app_id_hint(ops: &ring::OpsStatusV1) -> Option<(u64, &str)> {
    let (seq, app_id) = ops.wayland_hint()?;
    let last_seq = DIAG_RING_LAST_WAYLAND_HINT_SEQ.load(Ordering::Acquire);
    if seq <= last_seq {
        return None;
    }
    Some((seq, app_id))
}

pub(crate) fn poll(now_ms: u64) {
    if !namespace_registry::contains_flavor(LibOsFlavor::Diagnostics) {
        // Orchestrator boot-spawn 直後は namespace registry が遅れて更新されることがある。
        // その間も diagnostics を最低限駆動しつつ、ring が既に利用可能なら drain を継続する。
        maybe_drive_diagnostics(now_ms);
    }
    if !DIAG_RING_READY.load(Ordering::Acquire) {
        maybe_drive_diagnostics(now_ms);
        return;
    }
    if !ring::ring_ready(ring::TELEMETRY_RING_BASE_UVA) {
        maybe_drive_diagnostics(now_ms);
        return;
    }

    DIAG_RING_LAST_POLL_MS.store(now_ms, Ordering::Release);
    let layout_v1 = ring::TelemetryRingLayout::new();
    let layout_v2 = ring::TelemetryRingLayoutV2::new();
    let mut drained = 0u32;
    for _ in 0..4 {
        let mut frame = ring::TelemetryFrameV2::default();
        let version = ring::pop_frame_any(
            ring::TELEMETRY_RING_BASE_UVA,
            layout_v1,
            layout_v2,
            &mut frame,
        );
        let version = match version {
            Ok(v) => v,
            Err(ring::TelemetryRingError::Empty) => break,
            Err(err) => {
                log_ring_pop_err(err);
                break;
            }
        };
        drained += 1;
        #[cfg(all(target_arch = "aarch64", target_os = "none"))]
        if version == ring::TelemetryRingVersion::V2 {
            crate::runtime::reader_stream::diagnostics::received(&frame);
        }
        DIAG_RING_LAST_SEQ.store(frame.seq, Ordering::Release);
        orchestrator::record_diagnostics_heartbeat(now_ms);
        crate::drivers::framebuffer::hud_set_diag_mono_ms(frame.monotonic_ms);
        if version == ring::TelemetryRingVersion::V2
            && (frame.flags & ring::TelemetryFrameFlags::OPS.bits()) != 0
        {
            crate::drivers::framebuffer::hud_set_ops_status(&frame.ops);
            if let Some((seq, app_id)) = take_wayland_expected_app_id_hint(&frame.ops) {
                crate::serial_println!(
                    "[WAYLAND][DBUS] expected_app_id diag_hint seq={} app_id={}",
                    seq,
                    app_id
                );
                crate::runtime::tasks::wayland_runtime_notify_expected_app_id(app_id);
                DIAG_RING_LAST_WAYLAND_HINT_SEQ.store(seq, Ordering::Release);
            } else {
                log_wayland_hint_skip(classify_wayland_hint_skip(&frame.ops), version, &frame);
            }
        } else {
            let reason = if version != ring::TelemetryRingVersion::V2 {
                "legacy_v1"
            } else {
                "ops_flag_missing"
            };
            log_wayland_hint_skip(reason, version, &frame);
            crate::drivers::framebuffer::hud_clear_ops_status();
        }

        let log_ticket = DIAG_RING_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        #[cfg(feature = "self-host-service-trial")]
        if version == ring::TelemetryRingVersion::V2
            && (log_ticket < 8 || log_ticket.is_power_of_two())
        {
            crate::trace::klog2::emit_service_trial_telemetry(&frame);
        }
        if log_ticket < 8 || log_ticket.is_power_of_two() {
            let doorbell_total = if (frame.flags & ring::TelemetryFrameFlags::DOORBELL.bits()) != 0
            {
                frame.doorbell.signals_total
            } else {
                0
            };
            crate::serial_println!(
                "[DIAG][telemetry] ring pop seq={} version={} flags=0x{:x} ticks={} active={} doorbell_total={} drops={}",
                frame.seq,
                ring_version_label(version),
                frame.flags,
                frame.telemetry.scheduler_ticks,
                frame.proc_header.active_count,
                doorbell_total,
                ring::drops_total(ring::TELEMETRY_RING_BASE_UVA)
            );
        }

        let jsonl_ticket = DIAG_RING_JSONL_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
        if jsonl_ticket < 8 || jsonl_ticket.is_power_of_two() {
            let json = ring::telemetry_frame_to_jsonl(&frame);
            crate::serial_println!("[DIAG][telemetry][jsonl] {}", json);
        }
    }

    if drained > 0 {
        DIAG_RING_LAST_MS.store(now_ms, Ordering::Release);
    }

    if drained == 0 {
        let last_ms = DIAG_RING_LAST_MS.load(Ordering::Acquire);
        if last_ms != 0 {
            let delta = now_ms.wrapping_sub(last_ms);
            if delta >= DIAG_RING_STALL_LIMIT_MS {
                let ticket = DIAG_RING_STALL_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
                if ticket < 8 || ticket.is_power_of_two() {
                    crate::serial_println!(
                        "[DIAG][telemetry] ring stall delta_ms={} last_seq={}",
                        delta,
                        DIAG_RING_LAST_SEQ.load(Ordering::Acquire)
                    );
                }
            }
        }
        maybe_drive_diagnostics(now_ms);
    }
}

/// How old DiagnosticsOS's last telemetry frame was when the ring was last
/// looked into: `None` without a ring, `Some(None)` before the first frame.
pub(crate) fn frame_age_ms() -> Option<Option<u64>> {
    if !DIAG_RING_READY.load(Ordering::Acquire) {
        return None;
    }
    let last = DIAG_RING_LAST_MS.load(Ordering::Acquire);
    let polled = DIAG_RING_LAST_POLL_MS.load(Ordering::Acquire);
    Some((last != 0).then(|| polled.saturating_sub(last)))
}

pub(crate) fn last_seq() -> u64 {
    DIAG_RING_LAST_SEQ.load(Ordering::Acquire)
}

fn log_ring_pop_err(err: ring::TelemetryRingError) {
    let reason = match err {
        ring::TelemetryRingError::NotReady => "NotReady",
        ring::TelemetryRingError::Full => "Full",
        ring::TelemetryRingError::Invalid => "Invalid",
        ring::TelemetryRingError::Empty => return,
    };
    let ticket = DIAG_RING_POP_ERR_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
    if ticket >= 8 && !ticket.is_power_of_two() {
        return;
    }
    crate::serial_println!("[DIAG][telemetry] ring pop err={}", reason);
}

fn log_wayland_hint_skip(
    reason: &'static str,
    version: ring::TelemetryRingVersion,
    frame: &ring::TelemetryFrameV2,
) {
    let ticket = DIAG_RING_HINT_SKIP_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
    if ticket >= 8 && !ticket.is_power_of_two() {
        return;
    }
    crate::serial_println!(
        "[WAYLAND][DBUS] expected_app_id diag_hint skip reason={} seq={} version={} flags=0x{:x} hint_seq={} last_hint_seq={}",
        reason,
        frame.seq,
        ring_version_label(version),
        frame.flags,
        frame.ops.wayland_hint_seq,
        DIAG_RING_LAST_WAYLAND_HINT_SEQ.load(Ordering::Acquire)
    );
}

fn classify_wayland_hint_skip(ops: &ring::OpsStatusV1) -> &'static str {
    if ops.wayland_hint_seq == 0 {
        return "hint_missing";
    }
    if ops.wayland_hint().is_none() {
        return "hint_invalid";
    }
    "stale_hint"
}

fn ring_version_label(version: ring::TelemetryRingVersion) -> &'static str {
    match version {
        ring::TelemetryRingVersion::V1 => "v1",
        ring::TelemetryRingVersion::V2 => "v2",
    }
}

fn maybe_drive_diagnostics(now_ms: u64) {
    let single_core = libos_common::scheduler::default_affinity_mask().count_ones() <= 1;
    if single_core && namespace_registry::contains_flavor(LibOsFlavor::Diagnostics) {
        // single-core では diagnostics への明示 progress drive が UI 復帰停止を誘発しやすい。
        // diagnostics 自身の reservation に任せ、Display 側からの能動駆動は止める。
        return;
    }
    let min_interval_ms = if single_core {
        DIAG_PROGRESS_MIN_INTERVAL_SINGLE_MS
    } else {
        DIAG_PROGRESS_MIN_INTERVAL_MS
    };
    let last = DIAG_PROGRESS_LAST_MS.load(Ordering::Acquire);
    if last != 0 && now_ms.wrapping_sub(last) < min_interval_ms {
        return;
    }
    DIAG_PROGRESS_LAST_MS.store(now_ms, Ordering::Release);
    let pid = namespace_registry::DIAGNOSTICSOS_RESERVED_PID;
    let _ = progress::request_progress(
        progress::ProgressTarget::Service(progress::ServiceId::Diagnostics),
        progress::ProgressAction::ServiceKick,
        min_interval_ms,
        progress::ProgressReason::from_legacy("diag_ring"),
        "diag_ring",
    );
    let ticket = DIAG_PROGRESS_LOG_COUNT.fetch_add(1, Ordering::Relaxed);
    if ticket < 4 || ticket.is_power_of_two() {
        crate::serial_println!("[DIAG] service_kick pid={} min_ms={}", pid, min_interval_ms);
    }
}
