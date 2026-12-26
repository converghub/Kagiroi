#![cfg_attr(test, feature(custom_test_frameworks))]
#![cfg_attr(not(test), no_std)]

#[cfg(test)]
extern crate std;

pub mod event;
#[cfg(all(
    feature = "resident-images",
    target_os = "none",
    target_arch = "aarch64"
))]
pub mod resident;
pub use event::{
    EVENT_TYPE_ABORT, EVENT_TYPE_ABORT_OVERFLOW, EVENT_TYPE_IRQ, EVENT_TYPE_PGF,
    EVENT_TYPE_RECLAIM, EventRing, ExoEvent, IRQ_KEYBOARD,
};
pub mod artifact_stream;
pub mod block;
pub mod bootinfo;
pub mod cap;
pub mod control_retirement_probe;
pub mod control_retirement_snapshot;
pub mod control_retirement_transport;
pub mod cowfs;
pub mod diagnostic_text;
pub mod diagnostic_turn;
pub mod diagnostics;
pub mod display_scale;
pub mod display_size;
pub mod dma;
pub mod episode_fingerprint;
pub mod eventtx;
pub mod flow_telemetry;
pub mod foreign_boundary;
pub mod fs;
pub mod gio_cpu_bootinfo;
pub mod gio_probe;
pub mod gio_probe_transport;
pub mod gtk_cold_capture;
pub mod gtk_startup_boundary152;
pub mod heartbeat_success_log;
pub mod hello_hotload;
pub mod host_view;
pub mod improvement;
pub mod initial_image_readonly;
pub mod initial_image_registration;
pub mod input_bootstrap_export;
pub mod input_create_diagnostic;
pub mod input_failure153;
pub mod input_lifecycle;
pub mod input_parent_close;
pub mod input_parent_final;
pub mod input_parent_service_diagnostic;
pub mod input_target_window;
pub mod io;
pub mod iommu_binding_custody;
pub mod ipc;
pub mod lease;
pub mod log_ring;
pub mod log_sanitize;
pub mod mac_graphics_begin_observation;
pub mod mac_graphics_bootstrap_span;
pub mod mac_graphics_dbus_probe;
pub mod mac_graphics_frame;
pub mod mac_graphics_gpu;
pub mod mac_graphics_gtk_lifecycle;
pub mod mac_graphics_gtk_progress;
pub mod mac_graphics_gtk_search_state;
pub mod mac_graphics_gtk_surface;
pub mod mac_graphics_interaction;
pub mod mac_graphics_interaction_final;
pub mod mac_graphics_interaction_gpu;
pub mod mac_graphics_interaction_progress;
pub mod mac_graphics_interaction_stopped;
pub mod mac_graphics_interaction_transport;
pub mod mac_graphics_interaction_window;
pub mod mac_graphics_keymap;
pub mod mac_graphics_orchestrator_span;
pub mod mac_graphics_owned_raster;
pub mod mac_graphics_physical_clock;
pub mod mac_graphics_seat;
pub mod mac_graphics_service_gap;
pub mod mac_graphics_startup;
pub mod mapping_lease;
pub mod mem;
pub mod namespace_plan;
pub mod obs_semantic;
pub mod orchestrator_loop_observation;
pub mod proc_control;
pub mod proc_event;
pub mod proc_ipc;
pub mod process;
pub mod process_identity;
pub mod process_image_consumer_diagnostic;
pub mod producer_isolated_spsc;
pub mod resid;
pub mod resource;
// Only native services receive the two fixed graphics observation pages.
pub mod app_net_grant;
pub mod codex_device_login;
pub mod codex_owner_helper;
pub mod dawn_build;
pub mod owner_file_store;
pub mod pkg_source;
#[cfg(not(target_arch = "wasm32"))]
pub mod root_graphics_observation;
pub mod scheduler;
pub mod sky_pages;
pub mod spawn_policy;
pub mod spawn_request;
pub mod spawn_transport;
pub mod storage_queue_fsm;
pub mod syscall;
pub mod task;
pub mod task_permit;
pub mod telemetry_ring;
pub mod timeline_codec;
pub mod trace;
pub mod verify_bundle;
pub mod vinput_diagnostic;
pub mod virtio;
pub mod wasm_scalar;
pub mod xchan;
pub mod xchan2;

// The path is relative to this file, so the unit records no checkout
// location (`CARGO_MANIFEST_DIR`) in its dep-info (#195).
#[allow(dead_code, clippy::manual_find)]
pub mod kxps_generated {
    include!("../../../gen/libos_xchan.rs");
}

use abi::errno::{EACCES, EAGAIN, EINVAL, ENOENT, EPERM};
use core::sync::atomic::{AtomicUsize, Ordering};

#[cfg(any(test, feature = "host-mock-telemetry"))]
type QueryProcStatsHook =
    fn(&mut proc::ProcStatsSnapshotV1, &mut [proc::ProcStatEntryV1]) -> Result<usize>;

#[derive(Copy, Clone, Debug, PartialEq, Eq)]
pub enum Error {
    InvalidArgument,
    PermissionDenied,
    NotFound,
    WouldBlock,
    IOError,
}

pub type Result<T> = core::result::Result<T, Error>;

// Syscall numbers are sourced from the shared ABI crate
pub use abi::capability;
pub use abi::namespace;
pub use abi::proc;
pub use abi::syscall::*;
pub use dma::{DmaManager, DmaRegion};
pub use mem::{MemPressure, MmapFlags, MmapProt, ReclaimStats};

#[cfg(any(test, feature = "host-mock-telemetry"))]
type QueryTelemetryHook = fn() -> Result<abi::TelemetryV1>;

// no_std 環境でも扱えるよう AtomicUsize で関数ポインタを保持
// 0 は「フック未設定」を意味し、デフォルト動作（システムコール）を使用
static QUERY_TELEMETRY_HOOK: AtomicUsize = AtomicUsize::new(0);
static QUERY_PROC_STATS_HOOK: AtomicUsize = AtomicUsize::new(0);

#[cfg(any(test, feature = "host-mock-telemetry"))]
fn query_telemetry_stub() -> Result<abi::TelemetryV1> {
    let t = abi::TelemetryV1 {
        version: 1,
        ..Default::default()
    };
    Ok(t)
}

#[cfg(any(test, feature = "host-mock-telemetry"))]
pub fn set_query_telemetry_hook(hook: Option<QueryTelemetryHook>) {
    let val = hook.map(|f| f as usize).unwrap_or(0);
    QUERY_TELEMETRY_HOOK.store(val, Ordering::SeqCst);
}

#[cfg(any(test, feature = "host-mock-telemetry"))]
pub fn set_query_proc_stats_hook(hook: Option<QueryProcStatsHook>) {
    let val = hook.map(|f| f as usize).unwrap_or(0);
    QUERY_PROC_STATS_HOOK.store(val, Ordering::SeqCst);
}

// 共通のファイルディスクリプタ
pub const STDIN_FD: i32 = 0;
pub const STDOUT_FD: i32 = 1;
pub const STDERR_FD: i32 = 2;

#[inline(always)]
fn errno_translate(ret: isize) -> Result<usize> {
    if ret >= 0 {
        return Ok(ret as usize);
    }
    if ret >= -4095 {
        let code = -ret;
        return match code {
            EPERM | EACCES => Err(Error::PermissionDenied),
            ENOENT => Err(Error::NotFound),
            EINVAL => Err(Error::InvalidArgument),
            EAGAIN => Err(Error::WouldBlock),
            _ => Err(Error::IOError),
        };
    }
    Err(Error::IOError)
}

#[cfg(all(target_arch = "x86_64", any(target_os = "none", target_os = "unknown")))]
#[inline(always)]
unsafe fn raw_syscall3(nr: usize, a1: usize, a2: usize, a3: usize) -> isize {
    let ret: isize;
    unsafe {
        core::arch::asm!(
            "push rbp", "push rbx", "push r12", "push r13", "push r14", "push r15",
            "syscall",
            "pop r15", "pop r14", "pop r13", "pop r12", "pop rbx", "pop rbp",
            inlateout("rax") nr => ret,
            in("rdi") a1,
            in("rsi") a2,
            in("rdx") a3,
            in("r10") 0usize,
            in("r8") 0usize,
            in("r9") 0usize,
            lateout("rcx") _,
            lateout("r11") _,
            clobber_abi("sysv64"),
            options(nostack, preserves_flags),
        );
    }
    ret
}

#[cfg(all(
    target_arch = "aarch64",
    any(target_os = "none", target_os = "unknown")
))]
#[inline(always)]
unsafe fn raw_syscall3(nr: usize, a1: usize, a2: usize, a3: usize) -> isize {
    let ret: isize;
    unsafe {
        core::arch::asm!(
            "svc 0",
            in("x8") nr,
            inlateout("x0") a1 => ret,
            in("x1") a2,
            in("x2") a3,
            // 未使用の引数レジスタは 0 に固定しておく（カーネル側が誤読しないよう保守的に）
            in("x3") 0usize,
            in("x4") 0usize,
            in("x5") 0usize,
            clobber_abi("C"),
            options(nostack),
        );
    }
    ret
}

#[cfg(not(any(
    all(target_arch = "wasm32", target_os = "unknown"),
    all(target_arch = "x86_64", any(target_os = "none", target_os = "unknown")),
    all(
        target_arch = "aarch64",
        any(target_os = "none", target_os = "unknown")
    )
)))]
#[inline(always)]
unsafe fn raw_syscall3(_nr: usize, _a1: usize, _a2: usize, _a3: usize) -> isize {
    // Kagiroi guest 以外では host kernel を呼ばず -ENOSYS を返す。
    -abi::errno::ENOSYS
}

#[cfg(all(target_arch = "x86_64", any(target_os = "none", target_os = "unknown")))]
#[inline(always)]
unsafe fn raw_syscall6(
    nr: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
) -> isize {
    let ret: isize;
    unsafe {
        core::arch::asm!(
            "push rbp", "push rbx", "push r12", "push r13", "push r14", "push r15",
            "syscall",
            "pop r15", "pop r14", "pop r13", "pop r12", "pop rbx", "pop rbp",
            inlateout("rax") nr => ret,
            in("rdi") a1,
            in("rsi") a2,
            in("rdx") a3,
            in("r10") a4,
            in("r8") a5,
            in("r9") a6,
            lateout("rcx") _,
            lateout("r11") _,
            clobber_abi("sysv64"),
            options(nostack, preserves_flags),
        );
    }
    ret
}

#[cfg(all(
    target_arch = "aarch64",
    any(target_os = "none", target_os = "unknown")
))]
#[inline(always)]
unsafe fn raw_syscall6(
    nr: usize,
    a1: usize,
    a2: usize,
    a3: usize,
    a4: usize,
    a5: usize,
    a6: usize,
) -> isize {
    let ret: isize;
    unsafe {
        core::arch::asm!(
            "svc 0",
            in("x8") nr,
            inlateout("x0") a1 => ret,
            in("x1") a2,
            in("x2") a3,
            in("x3") a4,
            in("x4") a5,
            in("x5") a6,
            clobber_abi("C"),
            options(nostack),
        );
    }
    ret
}

#[cfg(not(any(
    all(target_arch = "wasm32", target_os = "unknown"),
    all(target_arch = "x86_64", any(target_os = "none", target_os = "unknown")),
    all(
        target_arch = "aarch64",
        any(target_os = "none", target_os = "unknown")
    )
)))]
#[inline(always)]
unsafe fn raw_syscall6(
    _nr: usize,
    _a1: usize,
    _a2: usize,
    _a3: usize,
    _a4: usize,
    _a5: usize,
    _a6: usize,
) -> isize {
    // Kagiroi guest 以外では host kernel を呼ばず -ENOSYS を返す。
    -abi::errno::ENOSYS
}

/// Read one settled counter mismatch from the opt-in AArch64 trial.
/// Production kernels refuse this shorter buffer. No physical address,
/// command or data from other tasks is included.
#[cfg(all(target_os = "none", target_arch = "aarch64"))]
pub fn live_rollback_observation() -> Result<Option<[u64; 4]>> {
    let mut words: abi::LiveRollbackObservationV1 = [0; 5];
    let tag = abi::LIVE_ROLLBACK_OBSERVATION_V1;
    // SAFETY: the exact-sized output is private and live across the call.
    let ret = unsafe {
        raw_syscall3(
            SYS_EXO_TELEMETRY,
            words.as_mut_ptr() as usize,
            core::mem::size_of_val(&words),
            tag as usize,
        )
    };
    if ret == -abi::errno::EAGAIN {
        return Ok(None);
    }
    errno_translate(ret)?;
    let [stamp, restored, failed, expected, observed] = words;
    if ret != 0 || stamp != tag {
        return Err(Error::InvalidArgument);
    }
    Ok(Some([restored, failed, expected, observed]))
}

pub fn query_telemetry() -> Result<abi::TelemetryV1> {
    let hook = QUERY_TELEMETRY_HOOK.load(Ordering::SeqCst);
    if hook != 0 {
        let f: fn() -> Result<abi::TelemetryV1> = unsafe { core::mem::transmute(hook) };
        return f();
    }

    #[cfg(any(test, feature = "host-mock-telemetry"))]
    {
        // フックが設定されていない場合、テスト環境ではデフォルトのスタブを使用
        query_telemetry_stub()
    }

    #[cfg(not(any(test, feature = "host-mock-telemetry")))]
    {
        let mut out = abi::TelemetryV1::default();
        let ret = unsafe {
            raw_syscall3(
                SYS_EXO_TELEMETRY,
                &mut out as *mut abi::TelemetryV1 as usize,
                core::mem::size_of::<abi::TelemetryV1>(),
                0,
            )
        };
        errno_translate(ret)?;
        Ok(out)
    }
}

pub(crate) fn register_dma(
    out: &mut cap::Capability,
    page_caps: &[cap::Capability],
    binding: Option<cap::Capability>,
) -> Result<()> {
    if page_caps.is_empty() || page_caps.len() > abi::iommu_control::MAX_DMA_REGISTRATION_PAGES_V2 {
        return Err(Error::InvalidArgument);
    }
    let binding = binding.ok_or(Error::PermissionDenied)?;
    let request = abi::iommu_control::DmaRegistrationRequestV2::new(
        binding,
        page_caps.as_ptr() as u64,
        page_caps.len() as u32,
    );
    if !request.canonical() {
        return Err(Error::PermissionDenied);
    }
    let ret = unsafe {
        raw_syscall3(
            SYS_EXO_REGISTER_DMA_V2,
            &request as *const _ as usize,
            out as *mut cap::Capability as usize,
            0,
        )
    };
    classify_dma_registration_result_v2(ret)
}

fn classify_dma_registration_result_v2(ret: isize) -> Result<()> {
    use abi::errno::{EBUSY, EINVAL, ENOSYS, EPERM};
    match ret {
        0 => Ok(()),
        value if value == -EINVAL => Err(Error::InvalidArgument),
        value if value == -EPERM || value == -ENOSYS => Err(Error::PermissionDenied),
        value if value == -EBUSY => Err(Error::WouldBlock),
        // EIO and unexpected statuses preserve Unknown at the lease boundary.
        _ => Err(Error::IOError),
    }
}

#[cfg(test)]
mod dma_registration_result_tests {
    use super::*;

    #[test]
    fn known_registration_rejection_and_unknown_status_remain_distinct() {
        assert_eq!(classify_dma_registration_result_v2(0), Ok(()));
        for (status, error) in [
            (-abi::errno::EINVAL, Error::InvalidArgument),
            (-abi::errno::EPERM, Error::PermissionDenied),
            (-abi::errno::ENOSYS, Error::PermissionDenied),
            (-abi::errno::EBUSY, Error::WouldBlock),
        ] {
            assert_eq!(classify_dma_registration_result_v2(status), Err(error));
        }
        for status in [
            -abi::errno::EIO,
            -abi::errno::EAGAIN,
            -abi::errno::ENOENT,
            1,
            isize::MIN,
        ] {
            assert_eq!(
                classify_dma_registration_result_v2(status),
                Err(Error::IOError)
            );
        }
    }
}

pub(crate) fn register_dma_cap(
    page_caps: &[cap::Capability],
    binding: Option<cap::Capability>,
) -> Result<cap::Capability> {
    let mut cap = cap::Capability::default();
    register_dma(&mut cap, page_caps, binding)?;
    Ok(cap)
}

pub(crate) fn revoke_self_cap_exact(capability: &cap::Capability) -> Result<()> {
    let ret = unsafe {
        raw_syscall6(
            SYS_EXO_REVOKE,
            capability as *const cap::Capability as usize,
            0,
            0,
            0,
            0,
            0,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

pub fn exo_reclaim_poll() -> Result<Option<abi::reclaim::ExoReclaimRequestV1>> {
    let mut req = abi::reclaim::ExoReclaimRequestV1::default();
    let ret = unsafe {
        raw_syscall3(
            SYS_EXO_RECLAIM_POLL,
            &mut req as *mut abi::reclaim::ExoReclaimRequestV1 as usize,
            core::mem::size_of::<abi::reclaim::ExoReclaimRequestV1>(),
            0,
        )
    };
    if ret == -abi::errno::ENOSYS {
        return Ok(None);
    }
    match errno_translate(ret) {
        Ok(_) => Ok(Some(req)),
        Err(Error::WouldBlock) => Ok(None),
        Err(err) => Err(err),
    }
}

pub fn exo_reclaim_release(
    session_id: u32,
    entries: &[abi::reclaim::ExoReclaimReleaseV1],
) -> Result<usize> {
    let ptr = if entries.is_empty() {
        0
    } else {
        entries.as_ptr() as usize
    };
    let ret = unsafe {
        raw_syscall3(
            SYS_EXO_RECLAIM_RELEASE,
            session_id as usize,
            ptr,
            entries.len(),
        )
    };
    if ret == -abi::errno::ENOSYS {
        return Ok(0);
    }
    errno_translate(ret)
}

pub fn exo_reclaim_status(session_id: u32, status_flags: u32, released_pages: u32) -> Result<()> {
    let ret = unsafe {
        raw_syscall3(
            SYS_EXO_RECLAIM_STATUS,
            session_id as usize,
            status_flags as usize,
            released_pages as usize,
        )
    };
    if ret == -abi::errno::ENOSYS {
        return Ok(());
    }
    let _ = errno_translate(ret)?;
    Ok(())
}

pub fn exo_set_pgfault_v1(cfg: &abi::pgfault::ExoPgfaultConfigV1) -> Result<bool> {
    let ret = unsafe {
        raw_syscall3(
            SYS_EXO_SET_PGFAULT_V1,
            cfg as *const abi::pgfault::ExoPgfaultConfigV1 as usize,
            core::mem::size_of::<abi::pgfault::ExoPgfaultConfigV1>(),
            0,
        )
    };
    if ret == -abi::errno::ENOSYS {
        return Ok(false);
    }
    let _ = errno_translate(ret)?;
    Ok(true)
}

/// Ends the page-fault upcall under way and goes on at `pc` with the stack
/// `sp` and `value` in x0. Returns only when the Kernel refuses.
#[cfg(target_arch = "aarch64")]
pub fn exo_pgfault_resume_at(pc: usize, sp: usize, value: usize) -> Result<()> {
    let ret = unsafe { raw_syscall3(SYS_EXO_PGFAULT_RETURN, pc, sp, value) };
    let _ = errno_translate(ret)?;
    Ok(())
}

pub fn exo_pgfault_return() -> Result<()> {
    let ret = unsafe { raw_syscall3(SYS_EXO_PGFAULT_RETURN, 0, 0, 0) };
    let _ = errno_translate(ret)?;
    Ok(())
}

pub fn query_proc_stats(
    header: &mut proc::ProcStatsSnapshotV1,
    entries: &mut [proc::ProcStatEntryV1],
) -> Result<usize> {
    let hook = QUERY_PROC_STATS_HOOK.load(Ordering::SeqCst);
    if hook != 0 {
        let f: fn(&mut proc::ProcStatsSnapshotV1, &mut [proc::ProcStatEntryV1]) -> Result<usize> =
            unsafe { core::mem::transmute(hook) };
        return f(header, entries);
    }

    let entries_ptr = if entries.is_empty() {
        0
    } else {
        entries.as_mut_ptr() as usize
    };
    let ret = unsafe {
        raw_syscall3(
            SYS_EXO_PROC_STATS,
            header as *mut proc::ProcStatsSnapshotV1 as usize,
            entries_ptr,
            entries.len(),
        )
    };
    errno_translate(ret)
}

pub use kagiroi_rt::sys::ask_again;
#[cfg(target_arch = "wasm32")]
pub use kagiroi_rt::wasm_window;

#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
use kagiroi_rt::sys::raw_syscall3;
#[cfg(all(target_arch = "wasm32", target_os = "unknown"))]
unsafe fn raw_syscall6(
    nr: usize,
    a: usize,
    b: usize,
    c: usize,
    d: usize,
    e: usize,
    f: usize,
) -> isize {
    unsafe {
        kagiroi_rt::sys::raw_syscall6(kagiroi_rt::sys::Syscall6Args::new(nr, a, b, c, d, e, f))
    }
}
