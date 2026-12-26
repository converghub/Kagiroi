use abi::errno::EBUSY;
use abi::event::IrqAffinityV1;
use abi::sched::{SchedReservationStatsV1, SchedReservationV1};
use abi::{capability::CapabilityInfoV1, namespace::NamespaceConfig};
use core::sync::atomic::{AtomicIsize, AtomicUsize, Ordering};
use libos_common::{
    Error, Result,
    cap::{Capability, Perm},
};

use super::api::errno_translate;
#[cfg(not(test))]
use crate::arch::kagiroi_exo_syscall1;
use crate::arch::{
    kagiroi_exo_syscall2, kagiroi_exo_syscall3, kagiroi_exo_syscall4, linux_abi_syscall1,
    linux_abi_syscall3, linux_abi_syscall6,
};
#[cfg(all(not(test), target_arch = "aarch64"))]
use crate::arch::{kagiroi_exo_syscall6, linux_abi_syscall0};
#[cfg(not(test))]
use crate::exo_page_map;

type ForkHook = fn(u64, usize) -> Result<u32>;

static FORK_HOOK: AtomicUsize = AtomicUsize::new(0);

/// Raw return of the latest 606 abort (or its 624 replay) in this process,
/// 0 after a success. Diagnostic only: `errno_translate` folds EBUSY and the
/// other refusals into `IOError`, and a failed cleanup log needs the Kernel's
/// exact answer. Taking it clears it, so a later failure outside the syscall
/// is not blamed on an old answer.
static LAST_EXO_ABORT_ENV_RET: AtomicIsize = AtomicIsize::new(0);

pub fn take_last_exo_abort_env_ret() -> isize {
    LAST_EXO_ABORT_ENV_RET.swap(0, Ordering::AcqRel)
}

#[cfg(not(test))]
fn record_exo_abort_env_ret(ret: isize) {
    LAST_EXO_ABORT_ENV_RET.store(ret, Ordering::Release);
}

const CLONE_SIGNAL_MASK: u64 = 0x0000_00ff;
const CLONE_VM: u64 = 0x0000_0100;
const CLONE_CHILD_CLEARTID: u64 = 0x0020_0000;
const CLONE_CHILD_SETTID: u64 = 0x0100_0000;
const CLONE_ALLOWED_FLAGS: u64 = CLONE_VM | CLONE_CHILD_CLEARTID | CLONE_CHILD_SETTID;

pub fn set_fork_hook(hook: Option<ForkHook>) {
    let addr = hook.map(|f| f as usize).unwrap_or(0);
    FORK_HOOK.store(addr, Ordering::SeqCst);
}

fn fork_hook() -> Option<ForkHook> {
    let addr = FORK_HOOK.load(Ordering::SeqCst);
    if addr == 0 {
        None
    } else {
        Some(unsafe { core::mem::transmute::<usize, ForkHook>(addr) })
    }
}

pub fn sys_fork() -> Result<u32> {
    if let Some(hook) = fork_hook() {
        return hook(0, 0);
    }
    Err(Error::NotFound)
}

pub fn sys_clone(
    flags: u64,
    child_stack: usize,
    _parent_tid: usize,
    _child_tid: usize,
    _tls: usize,
) -> Result<u32> {
    let clone_flags = flags & !CLONE_SIGNAL_MASK;
    if (clone_flags & !CLONE_ALLOWED_FLAGS) != 0 {
        return Err(Error::InvalidArgument);
    }
    if let Some(hook) = fork_hook() {
        return hook(flags, child_stack);
    }
    Err(Error::NotFound)
}

#[inline(always)]
pub fn sys_exo_sched_handoff(pid: u32, budget: u32) -> Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall3(
            abi::syscall::SYS_EXO_SCHED_HANDOFF,
            pid as usize,
            budget.max(1) as usize,
            0,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[deprecated(note = "use sys_exo_sched_handoff")]
#[inline(always)]
pub fn sys_exo_run_for(pid: u32, quantum_ticks: u32) -> Result<()> {
    sys_exo_sched_handoff(pid, quantum_ticks)
}

#[inline(always)]
pub fn sys_exo_waitset_wait(
    mask: u64,
    timeout_ns: u64,
    out_events: Option<&mut u64>,
) -> Result<usize> {
    let (out_ptr, out_len) = if let Some(out) = out_events {
        (out as *mut u64 as usize, core::mem::size_of::<u64>())
    } else {
        (0usize, 0usize)
    };
    let ret = unsafe {
        kagiroi_exo_syscall4(
            abi::syscall::SYS_EXO_WAITSET_WAIT,
            mask as usize,
            timeout_ns as usize,
            out_ptr,
            out_len,
        )
    };
    errno_translate(ret)
}

#[inline(always)]
pub fn sys_exo_waitset_ctl(op: u32, handle: u64) -> Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall2(
            abi::syscall::SYS_EXO_WAITSET_CTL,
            op as usize,
            handle as usize,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn sys_sched_reservation_create(spec: &SchedReservationV1) -> Result<Capability> {
    let mut cap = Capability::default();
    let ret = unsafe {
        kagiroi_exo_syscall4(
            abi::syscall::SYS_SCHED_RESERVATION_CREATE,
            spec as *const SchedReservationV1 as usize,
            core::mem::size_of::<SchedReservationV1>(),
            &mut cap as *mut Capability as usize,
            core::mem::size_of::<Capability>(),
        )
    };
    let _ = errno_translate(ret)?;
    Ok(cap)
}

#[inline(always)]
pub fn sys_sched_reservation_update(cap: &Capability, spec: &SchedReservationV1) -> Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall3(
            abi::syscall::SYS_SCHED_RESERVATION_UPDATE,
            cap as *const Capability as usize,
            spec as *const SchedReservationV1 as usize,
            core::mem::size_of::<SchedReservationV1>(),
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn sys_sched_reservation_attach_typed(
    cap: &Capability,
    pid: u32,
) -> Result<SchedReservationAttachStatusV1> {
    let ret = unsafe {
        kagiroi_exo_syscall2(
            abi::syscall::SYS_SCHED_RESERVATION_ATTACH,
            cap as *const Capability as usize,
            pid as usize,
        )
    };
    sched_reservation_attach_status_v1(ret)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SchedReservationAttachStatusV1 {
    Attached,
    Busy,
}

fn sched_reservation_attach_status_v1(ret: isize) -> Result<SchedReservationAttachStatusV1> {
    if ret == -(EBUSY as isize) {
        return Ok(SchedReservationAttachStatusV1::Busy);
    }
    let _ = errno_translate(ret)?;
    Ok(SchedReservationAttachStatusV1::Attached)
}

#[inline(always)]
pub fn sys_sched_reservation_attach(cap: &Capability, pid: u32) -> Result<()> {
    match sys_sched_reservation_attach_typed(cap, pid)? {
        SchedReservationAttachStatusV1::Attached => Ok(()),
        SchedReservationAttachStatusV1::Busy => Err(Error::WouldBlock),
    }
}

#[inline(always)]
pub fn sys_sched_reservation_stats(cap: &Capability) -> Result<SchedReservationStatsV1> {
    let mut stats = SchedReservationStatsV1::default();
    let ret = unsafe {
        kagiroi_exo_syscall3(
            abi::syscall::SYS_SCHED_RESERVATION_STATS,
            cap as *const Capability as usize,
            &mut stats as *mut SchedReservationStatsV1 as usize,
            core::mem::size_of::<SchedReservationStatsV1>(),
        )
    };
    let _ = errno_translate(ret)?;
    Ok(stats)
}

#[inline(always)]
pub fn sys_exo_irq_affinity_set(irq_line: u32, cfg: &IrqAffinityV1) -> Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall3(
            abi::syscall::SYS_EXO_IRQ_AFFINITY_SET,
            irq_line as usize,
            cfg as *const IrqAffinityV1 as usize,
            core::mem::size_of::<IrqAffinityV1>(),
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn sys_exo_irq_affinity_get(irq_line: u32) -> Result<IrqAffinityV1> {
    let mut cfg = IrqAffinityV1::default();
    let ret = unsafe {
        kagiroi_exo_syscall3(
            abi::syscall::SYS_EXO_IRQ_AFFINITY_GET,
            irq_line as usize,
            &mut cfg as *mut IrqAffinityV1 as usize,
            core::mem::size_of::<IrqAffinityV1>(),
        )
    };
    let _ = errno_translate(ret)?;
    Ok(cfg)
}

#[inline(always)]
pub fn exo_memcpy(dst_root_cap: &Capability, dst: usize, src: usize, len: usize) -> Result<usize> {
    start_step(|| unsafe {
        kagiroi_exo_syscall4(
            libos_common::SYS_EXO_MEMCPY,
            dst_root_cap as *const _ as usize,
            dst,
            src,
            len,
        )
    })
}

/// The kernel independently pins the boot source and checks the creating Root.
pub fn map_initial_image_file_range(
    root: &Capability,
    archive_member: u32,
    range: &abi::rootfs::InitialImageFileRangeV1,
) -> Result<()> {
    start_step(|| unsafe {
        kagiroi_exo_syscall4(
            abi::syscall::SYS_EXO_INITIAL_IMAGE_FILE_RANGE_V1,
            root as *const _ as usize,
            archive_member as usize,
            0,
            range as *const _ as usize,
        )
    })
    .and_then(|bytes| {
        if bytes == 0 {
            Ok(())
        } else {
            Err(Error::IOError)
        }
    })
}

/// Keep the same request and user buffers until the kernel confirms
/// absence. Only EINPROGRESS means this exact cleanup was retained. An
/// unclaimed busy request, an invalid receipt or a different error cannot
/// be substituted for that confirmation.
#[cfg(any(test, target_arch = "aarch64"))]
fn reconcile_until_absent(
    mut reconcile: impl FnMut() -> isize,
    mut yield_now: impl FnMut(),
) -> Result<usize> {
    loop {
        let result = reconcile();
        if result != -abi::errno::EINPROGRESS {
            return errno_translate(result);
        }
        yield_now();
    }
}

#[test]
fn reconcile_reenters_only_for_an_owned_unfinished_teardown() {
    let mut replies = [-abi::errno::EINPROGRESS, -abi::errno::EINPROGRESS, 0].into_iter();
    let mut yields = 0;
    assert_eq!(
        reconcile_until_absent(|| replies.next().unwrap(), || yields += 1),
        Ok(0)
    );
    assert_eq!(yields, 2);
    for error in [
        EBUSY,
        abi::errno::EAGAIN,
        abi::errno::EPERM,
        abi::errno::EFAULT,
    ] {
        assert!(reconcile_until_absent(|| -error, || panic!("different claim")).is_err());
    }
    let mut denied = [-abi::errno::EINPROGRESS, -abi::errno::EPERM].into_iter();
    assert!(reconcile_until_absent(|| denied.next().unwrap(), || {}).is_err());
}

/// One step of a start, asked again while the kernel is only busy elsewhere.
pub(crate) fn start_step(step: impl FnMut() -> isize) -> Result<usize> {
    copy_initial_image_with(step, || {
        crate::storage::wait::wait_nohang(libos_common::task::WaitSet::empty())
    })
}

// EAGAIN is issued before anything has changed, when the initial-image
// registry is occupied or an exit elsewhere has closed the resource table. Re-enter with the same request after releasing all
// kernel guards. Where programs start and end all the time it is occupied
// again and again: ask for about a second, giving way in between, before the
// start is given up. A stale owner or any other error is final for this attempt.
fn copy_initial_image_with(
    mut copy: impl FnMut() -> isize,
    mut yield_now: impl FnMut(),
) -> Result<usize> {
    for _ in 0..8 {
        let result = libos_common::ask_again(&mut copy);
        if result != -abi::errno::EAGAIN {
            return errno_translate(result);
        }
        yield_now();
    }
    errno_translate(libos_common::ask_again(&mut copy))
}

#[cfg(test)]
#[test]
fn initial_image_copy_retries_only_pre_write_registry_contention() {
    let mut calls = 0;
    let mut yields = 0;
    assert_eq!(
        copy_initial_image_with(
            || {
                calls += 1;
                if calls == 1 {
                    -abi::errno::EAGAIN
                } else {
                    4096
                }
            },
            || yields += 1
        ),
        Ok(4096)
    );
    assert_eq!((calls, yields), (2, 0));
    for err in [abi::errno::EBUSY, abi::errno::EFAULT, abi::errno::EPERM] {
        assert!(
            copy_initial_image_with(|| -err, || panic!("must not retry a refused copy")).is_err()
        );
    }
    // A registry that is busy for longer than a few turns is waited for.
    let mut left = 3_000;
    let mut yields = 0;
    assert_eq!(
        copy_initial_image_with(
            || {
                left -= 1;
                if left > 0 { -abi::errno::EAGAIN } else { 0 }
            },
            || yields += 1
        ),
        Ok(0)
    );
    assert_eq!(yields, 1);
    let mut yields = 0;
    assert_eq!(
        copy_initial_image_with(|| -abi::errno::EAGAIN, || yields += 1),
        Err(Error::WouldBlock)
    );
    assert_eq!(yields, 8);
}

#[inline(always)]
pub fn exo_alloc_and_map(
    root: &Capability,
    vaddr: usize,
    perm: libos_common::cap::Perm,
) -> Result<()> {
    let ret = libos_common::ask_again(|| unsafe {
        kagiroi_exo_syscall3(
            libos_common::SYS_EXO_ALLOC_AND_MAP,
            root as *const _ as usize,
            vaddr,
            perm.bits() as usize,
        )
    });
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn exo_alloc_and_map_rootless(vaddr: usize, perm: libos_common::cap::Perm) -> Result<()> {
    // root_cap_ptr = 0 で「現在のCR3へ割当て」扱い
    let ret = libos_common::ask_again(|| unsafe {
        kagiroi_exo_syscall3(
            libos_common::SYS_EXO_ALLOC_AND_MAP,
            0,
            vaddr,
            perm.bits() as usize,
        )
    });
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn sys_debug_pte_query(uva_start: usize, pages: usize, out_uva: usize) -> Result<usize> {
    let ret = unsafe {
        kagiroi_exo_syscall3(libos_common::SYS_DEBUG_PTE_QUERY, uva_start, pages, out_uva)
    };
    errno_translate(ret)
}

#[inline(always)]
pub fn sys_debug_phys_dump(phys: usize, len: usize) -> Result<()> {
    let ret = unsafe { kagiroi_exo_syscall2(libos_common::SYS_DEBUG_PHYS_DUMP, phys, len) };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
pub fn sys_mmap(
    addr: usize,
    len: usize,
    prot: i32,
    flags: i32,
    fd: isize,
    offset: usize,
) -> Result<usize> {
    let ret = unsafe {
        linux_abi_syscall6(
            libos_common::SYS_MMAP,
            addr,
            len,
            prot as usize,
            flags as usize,
            fd as usize,
            offset,
        )
    };
    let mapped = errno_translate(ret)?;
    let flag_bits = libos_common::mem::MmapFlags::from_bits_truncate(flags as u32);
    if flag_bits.contains(libos_common::mem::MmapFlags::ANONYMOUS) {
        crate::mmap_track::record_mmap(mapped, len, prot, flags);
    }
    Ok(mapped)
}

#[inline(always)]
pub fn sys_munmap(addr: usize, len: usize) -> Result<()> {
    sys_munmap_observed(addr, len).map_err(|failure| failure.error)
}

/// Failure status from native SYS_MUNMAP (11), before the ordinary Error
/// projection. An Err is not a receipt that the operation had no effects.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct MunmapFailureV1 {
    pub raw_return: isize,
    pub error: Error,
}

fn finish_munmap_observed(
    ret: isize,
    track_success: impl FnOnce(),
) -> core::result::Result<(), MunmapFailureV1> {
    let _ = errno_translate(ret).map_err(|error| MunmapFailureV1 {
        raw_return: ret,
        error,
    })?;
    track_success();
    Ok(())
}

#[inline(always)]
pub fn sys_munmap_observed(addr: usize, len: usize) -> core::result::Result<(), MunmapFailureV1> {
    let ret = unsafe { linux_abi_syscall3(libos_common::SYS_MUNMAP, addr, len, 0) };
    finish_munmap_observed(ret, || crate::mmap_track::record_munmap(addr, len))
}

#[inline(always)]
pub fn sys_brk(addr: usize) -> Result<usize> {
    let ret = unsafe { linux_abi_syscall1(libos_common::SYS_BRK, addr) };
    errno_translate(ret)
}

// ---- プロセス管理関連 ----

#[inline(always)]
#[cfg(all(not(test), target_arch = "aarch64"))]
pub fn exo_create_bootstrap_initial_image(
    admission: &abi::proc::BootstrapInitialImageAdmissionV1,
    ns: Option<&NamespaceConfig>,
    bootinfo: &[u8],
    initial_export: Option<&abi::initial_image_export::InitialImageExportRequestV1>,
) -> Result<abi::proc::BootstrapInitialImageDeliveryV1> {
    abi::proc::validate_bootstrap_initial_image_admission_v1(admission)
        .map_err(|_| Error::InvalidArgument)?;
    if ns.is_some_and(|cfg| cfg.version != abi::namespace::VERSION_V1 || !cfg.has_valid_reserved())
    {
        return Err(Error::InvalidArgument);
    }
    let expected_reserved_pid = admission.expected_reserved_pid;
    let creator_pid = u32::try_from(errno_translate(unsafe {
        linux_abi_syscall0(abi::syscall::SYS_GETPID)
    })?)
    .unwrap_or_else(|_| panic!("Kernel returned a non-u32 current PID"));
    if admission.holder_pid != creator_pid {
        return Err(Error::PermissionDenied);
    }
    let mut delivered = abi::proc::BootstrapInitialImageDeliveryV1::default();
    let inputs = abi::proc::InitialImageCreationInputsV2::from_bootinfo(
        ns.copied().unwrap_or_else(NamespaceConfig::unbound),
        bootinfo,
        initial_export,
    )
    .ok_or(Error::InvalidArgument)?;
    let inputs_ptr = &inputs as *const abi::proc::InitialImageCreationInputsV2 as usize;
    let inputs_len = core::mem::size_of::<abi::proc::InitialImageCreationInputsV2>();
    let ret = libos_common::ask_again(|| unsafe {
        kagiroi_exo_syscall6(
            abi::syscall::SYS_EXO_CREATE_BOOTSTRAP_INITIAL_IMAGE,
            &mut delivered as *mut abi::proc::BootstrapInitialImageDeliveryV1 as usize,
            core::mem::size_of::<abi::proc::BootstrapInitialImageDeliveryV1>(),
            expected_reserved_pid as usize,
            inputs_ptr,
            inputs_len,
            admission as *const abi::proc::BootstrapInitialImageAdmissionV1 as usize,
        )
    });
    // Capture the raw Kernel epoch before reading any untrusted envelope
    // field. Reconciliation authority is this return plus caller-held intent,
    // never `delivered.result` or its abort capability.
    let delivery_epoch = u64::try_from(errno_translate(ret)?)
        .unwrap_or_else(|_| panic!("Kernel returned a non-u64 bootstrap delivery epoch"));
    if abi::proc::validate_bootstrap_initial_image_delivery_v1(
        &delivered,
        delivery_epoch,
        creator_pid,
        expected_reserved_pid,
    )
    .is_err()
    {
        reconcile_bootstrap_initial_image_target_absent(
            expected_reserved_pid,
            delivery_epoch,
            creator_pid,
        )
            .unwrap_or_else(|error| {
                panic!(
                    "bootstrap initial-image delivery reconciliation failed for target {expected_reserved_pid} epoch {delivery_epoch}: {error:?}"
                )
            });
        return Err(Error::IOError);
    }
    Ok(delivered)
}

#[inline(always)]
#[cfg(all(not(test), target_arch = "aarch64"))]
fn reconcile_bootstrap_initial_image_target_absent(
    expected_reserved_pid: u32,
    delivery_epoch: u64,
    creator_pid: u32,
) -> Result<abi::proc::BootstrapInitialImageReconcileReceiptV1> {
    let mut receipt = abi::proc::BootstrapInitialImageReconcileReceiptV1::default();
    let epoch = usize::try_from(delivery_epoch).map_err(|_| Error::InvalidArgument)?;
    reconcile_until_absent(
        || unsafe {
            kagiroi_exo_syscall6(
                abi::syscall::SYS_EXO_CREATE_BOOTSTRAP_INITIAL_IMAGE_RECONCILE,
                &mut receipt as *mut abi::proc::BootstrapInitialImageReconcileReceiptV1 as usize,
                core::mem::size_of::<abi::proc::BootstrapInitialImageReconcileReceiptV1>(),
                expected_reserved_pid as usize,
                epoch,
                0,
                0,
            )
        },
        || crate::storage::wait::wait_nohang(libos_common::task::WaitSet::empty()),
    )?;
    abi::proc::validate_bootstrap_initial_image_reconcile_receipt_v1(
        expected_reserved_pid,
        creator_pid,
        delivery_epoch,
        &receipt,
    )
    .map_err(|_| Error::IOError)?;
    Ok(receipt)
}

#[inline(always)]
#[cfg(all(not(test), not(target_arch = "aarch64")))]
pub fn exo_create_bootstrap_initial_image(
    _admission: &abi::proc::BootstrapInitialImageAdmissionV1,
    _ns: Option<&NamespaceConfig>,
    _bootinfo: &[u8],
    _initial_export: Option<&abi::initial_image_export::InitialImageExportRequestV1>,
) -> Result<abi::proc::BootstrapInitialImageDeliveryV1> {
    Err(Error::IOError)
}

#[inline(always)]
#[cfg(all(not(test), target_arch = "aarch64"))]
pub fn exo_create_env_v3_with_inputs(
    request: &abi::proc::EnvCreateRequestV3,
    ns: Option<&NamespaceConfig>,
    bootinfo: &[u8],
) -> Result<abi::proc::EnvCreateResultV3> {
    if abi::proc::validate_env_create_request_v3(request).is_err() {
        return Err(Error::InvalidArgument);
    }
    if ns.is_some_and(|cfg| cfg.version != abi::namespace::VERSION_V1 || !cfg.has_valid_reserved())
    {
        return Err(Error::InvalidArgument);
    }
    let mut result = abi::proc::EnvCreateResultV3::default();
    let inputs = abi::proc::InitialImageCreationInputsV2::from_bootinfo(
        ns.copied().unwrap_or_else(NamespaceConfig::unbound),
        bootinfo,
        None,
    )
    .ok_or(Error::InvalidArgument)?;
    let inputs_ptr = &inputs as *const abi::proc::InitialImageCreationInputsV2 as usize;
    let inputs_len = core::mem::size_of::<abi::proc::InitialImageCreationInputsV2>();
    // "Ask again" comes before anything is created or the request is used up.
    let ret = libos_common::ask_again(|| unsafe {
        kagiroi_exo_syscall6(
            abi::syscall::SYS_EXO_CREATE_ENV_V3,
            &mut result as *mut abi::proc::EnvCreateResultV3 as usize,
            core::mem::size_of::<abi::proc::EnvCreateResultV3>(),
            request as *const abi::proc::EnvCreateRequestV3 as usize,
            core::mem::size_of::<abi::proc::EnvCreateRequestV3>(),
            inputs_ptr,
            inputs_len,
        )
    });
    let returned_pid = u32::try_from(errno_translate(ret)?)
        .unwrap_or_else(|_| panic!("Kernel returned a non-u32 V3 initial-image PID"));
    if abi::proc::validate_delivered_env_create_result_v3(request, returned_pid, &result).is_err() {
        exo_reconcile_env_create_v3_target_absent(request, returned_pid).unwrap_or_else(|error| {
            panic!(
                "V3 initial-image delivery reconciliation failed for raw target {returned_pid}: {error:?}"
            )
        });
        return Err(Error::IOError);
    }
    Ok(result)
}

#[inline(always)]
#[cfg(all(not(test), target_arch = "aarch64"))]
fn exo_reconcile_env_create_v3_target_absent(
    request: &abi::proc::EnvCreateRequestV3,
    returned_pid: u32,
) -> Result<abi::proc::EnvCreateReconcileReceiptV1> {
    let mut receipt = abi::proc::EnvCreateReconcileReceiptV1::default();
    reconcile_until_absent(
        || unsafe {
            kagiroi_exo_syscall6(
                abi::syscall::SYS_EXO_CREATE_ENV_V3_RECONCILE,
                &mut receipt as *mut abi::proc::EnvCreateReconcileReceiptV1 as usize,
                core::mem::size_of::<abi::proc::EnvCreateReconcileReceiptV1>(),
                request as *const abi::proc::EnvCreateRequestV3 as usize,
                core::mem::size_of::<abi::proc::EnvCreateRequestV3>(),
                returned_pid as usize,
                0,
            )
        },
        || crate::storage::wait::wait_nohang(libos_common::task::WaitSet::empty()),
    )?;
    abi::proc::validate_env_create_reconcile_receipt_v1(
        request,
        returned_pid,
        request.initiator_pid,
        &receipt,
    )
    .map_err(|_| Error::IOError)?;
    Ok(receipt)
}

#[inline(always)]
#[cfg(all(not(test), not(target_arch = "aarch64")))]
pub fn exo_create_env_v3_with_inputs(
    _request: &abi::proc::EnvCreateRequestV3,
    _ns: Option<&NamespaceConfig>,
    _bootinfo: &[u8],
) -> Result<abi::proc::EnvCreateResultV3> {
    // V3 has no non-AArch64 Kernel implementation. Do not silently fall back
    // to bootstrap creation or synthesize registration identity.
    Err(Error::IOError)
}

#[inline(always)]
#[cfg(all(not(test), target_arch = "aarch64"))]
pub fn exo_initial_image_prepared(root: &Capability, observe: impl FnOnce(isize)) -> Result<()> {
    let ret = libos_common::ask_again(|| unsafe {
        kagiroi_exo_syscall1(
            abi::syscall::SYS_EXO_INITIAL_IMAGE_PREPARED,
            root as *const Capability as usize,
        )
    });
    finish_initial_image_prepared_observation(ret, observe)
}

#[cfg(any(test, target_arch = "aarch64"))]
fn finish_initial_image_prepared_observation(
    ret: isize,
    observe: impl FnOnce(isize),
) -> Result<()> {
    // Data only, before the existing errno translation loses the raw status.
    observe(ret);
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
#[cfg(all(not(test), not(target_arch = "aarch64")))]
pub fn exo_initial_image_prepared(_root: &Capability, _observe: impl FnOnce(isize)) -> Result<()> {
    // No compatibility fallback: unsupported architectures retain ENOSYS-like
    // fail-closed behavior and cannot promote an initial image.
    Err(Error::IOError)
}

#[inline(always)]
#[cfg(not(test))]
pub fn exo_namespace_query(pid: u32) -> Result<NamespaceConfig> {
    let mut info = NamespaceConfig::root();
    let ret = unsafe {
        kagiroi_exo_syscall3(
            libos_common::SYS_EXO_NAMESPACE_QUERY,
            pid as usize,
            &mut info as *mut NamespaceConfig as usize,
            core::mem::size_of::<NamespaceConfig>(),
        )
    };
    let _ = errno_translate(ret)?;
    Ok(info)
}

#[inline(always)]
#[cfg(test)]
pub fn exo_namespace_query(_pid: u32) -> Result<NamespaceConfig> {
    Err(Error::IOError)
}

#[inline(always)]
#[cfg(not(test))]
pub fn exo_cap_query(pid: u32, buf: &mut [CapabilityInfoV1]) -> Result<usize> {
    if buf.is_empty() {
        return Ok(0);
    }
    let ret = unsafe {
        kagiroi_exo_syscall3(
            libos_common::SYS_CAP_QUERY,
            pid as usize,
            buf.as_mut_ptr() as usize,
            buf.len(),
        )
    };
    errno_translate(ret)
}

#[inline(always)]
#[cfg(test)]
pub fn exo_cap_query(_pid: u32, _buf: &mut [CapabilityInfoV1]) -> Result<usize> {
    Err(Error::IOError)
}

#[inline(always)]
#[cfg(not(test))]
pub fn exo_map_page(
    root_pt: &Capability,
    page: &Capability,
    vaddr: usize,
    perm: Perm,
) -> Result<()> {
    exo_page_map(root_pt, page, vaddr, perm)
}

#[inline(always)]
#[cfg(test)]
pub fn exo_map_page(
    _root_pt: &Capability,
    _page: &Capability,
    _vaddr: usize,
    _perm: Perm,
) -> Result<()> {
    Err(Error::IOError)
}

#[inline(always)]
#[cfg(not(test))]
pub fn exo_set_entry(_root_pt: &Capability, entry: usize, stack: usize) -> Result<()> {
    start_step(|| unsafe {
        kagiroi_exo_syscall3(
            libos_common::SYS_EXO_SET_ENTRY,
            _root_pt as *const _ as usize,
            entry,
            stack,
        )
    })
    .map(|_| ())
}

#[inline(always)]
#[cfg(test)]
pub fn exo_set_entry(_root_pt: &Capability, _entry: usize, _stack: usize) -> Result<()> {
    Err(Error::IOError)
}

#[inline(always)]
#[cfg(not(test))]
pub fn exo_yield_to(pid: u32) -> Result<()> {
    unsafe {
        // このシステムコールは成功時に戻らない（ユーザモードへ移行）ため、
        // 失敗時のみ戻り値が負となる前提でループせずに呼ぶ。
        let ret = kagiroi_exo_syscall1(libos_common::SYS_EXO_YIELD_TO, pid as usize);
        let _ = errno_translate(ret)?;
        Ok(())
    }
}

#[inline(always)]
#[cfg(test)]
pub fn exo_yield_to(_pid: u32) -> Result<()> {
    Err(Error::IOError)
}

#[inline(always)]
#[cfg(not(test))]
pub fn waitpid(pid: u32, nohang: bool) -> Result<Option<i32>> {
    use abi::syscall::{
        EXO_WAIT_FLAG_ARM_EXIT_V1, EXO_WAIT_FLAG_DISARM_EXIT_V1, SYS_EXO_ABI_QUERY,
        SYS_EXO_WAITSET_WAIT,
    };
    use abi::waitset::{ExitWaitReplyV1, exit_subscriptions_supported_v1, wait_for_exit_v1};
    let invoke = |nohang, flags| unsafe {
        kagiroi_exo_syscall3(libos_common::SYS_EXO_WAIT, pid as usize, nohang, flags)
    };
    let ret = if nohang || pid == 0 {
        invoke(nohang as usize, 0)
    } else {
        let mut abi = [0; 32];
        let feature_reply = unsafe {
            kagiroi_exo_syscall2(SYS_EXO_ABI_QUERY, abi.as_mut_ptr() as usize, abi.len())
        };
        if !exit_subscriptions_supported_v1(feature_reply, &abi) {
            invoke(0, 0)
        } else {
            wait_for_exit_v1(
                || {
                    let reply = invoke(1, EXO_WAIT_FLAG_ARM_EXIT_V1 as usize);
                    if reply < 0 {
                        return Err(reply);
                    }
                    ExitWaitReplyV1::decode(reply as u64).ok_or(-abi::errno::EIO)
                },
                |mask| {
                    let ret = unsafe {
                        kagiroi_exo_syscall4(SYS_EXO_WAITSET_WAIT, mask.bits() as usize, 0, 0, 0)
                    };
                    (ret >= 0).then_some(()).ok_or(ret)
                },
                || {
                    let _ = invoke(1, EXO_WAIT_FLAG_DISARM_EXIT_V1 as usize);
                },
            )
            .map_or_else(|error| error, |status| status as isize)
        }
    };
    match ret {
        r if r >= 0 => Ok(Some(r as i32)),
        _ => match errno_translate(ret) {
            Err(Error::WouldBlock) => Ok(None),
            Err(err) => Err(err),
            Ok(_) => Err(Error::IOError),
        },
    }
}

/// Observe a published process completion without stealing its wait status.
/// Old Kernels may ignore the third argument, so absence of the explicit
/// feature is a refusal before the syscall, never a consuming fallback.
pub fn observe_exit_status(pid: u32) -> Result<Option<i32>> {
    #[cfg(all(target_os = "none", not(test)))]
    {
        let supported = unsafe {
            libos_common::bootinfo::BootInfo::from_ptr(
                libos_common::bootinfo::bootinfo_base() as *const u8
            )
        }
        .is_some_and(|boot| {
            boot.is_valid_tlv()
                && boot.has_abi_feature(abi::version::EXO_ABI_FEATURE_WAIT_OBSERVE_V1)
        });
        return observe_exit_status_with(pid, supported, || unsafe {
            kagiroi_exo_syscall3(
                libos_common::SYS_EXO_WAIT,
                pid as usize,
                1,
                abi::syscall::EXO_WAIT_FLAG_OBSERVE_EXIT_V1 as usize,
            )
        });
    }
    #[cfg(not(all(target_os = "none", not(test))))]
    {
        #[cfg(test)]
        if EXITED.with(|exited| exited.borrow().contains(&pid)) {
            return Ok(Some(0));
        }
        let _ = pid;
        Err(Error::PermissionDenied)
    }
}

#[cfg(test)]
std::thread_local! {
    static EXITED: core::cell::RefCell<std::vec::Vec<u32>> = const {
        core::cell::RefCell::new(std::vec::Vec::new())
    };
}

/// For this thread, the Kernel's answer that `pids` exited, until dropped.
#[cfg(test)]
pub(crate) fn exited_for_test(pids: &[u32]) -> impl Drop + use<> {
    struct Exited;
    impl Drop for Exited {
        fn drop(&mut self) {
            EXITED.with(|exited| exited.borrow_mut().clear());
        }
    }
    EXITED.with(|exited| *exited.borrow_mut() = pids.to_vec());
    Exited
}

#[cfg(any(target_os = "none", test))]
fn observe_exit_status_with(
    pid: u32,
    supported: bool,
    invoke: impl FnOnce() -> isize,
) -> Result<Option<i32>> {
    if !supported || pid == 0 {
        return Err(Error::PermissionDenied);
    }
    match invoke() {
        r if r >= 0 => Ok(Some(r as i32)),
        ret => match errno_translate(ret) {
            Err(Error::WouldBlock) => Ok(None),
            Err(error) => Err(error),
            Ok(_) => Err(Error::IOError),
        },
    }
}

#[cfg(test)]
mod exit_observation_tests {
    use super::*;
    #[test]
    fn unavailable_observation_never_falls_back_to_consuming_wait() {
        let pid = (1 << abi::proc::PID_INDEX_BITS_V1) | 7;
        assert_eq!(
            observe_exit_status_with(pid, false, || panic!("must not invoke old Kernel")),
            Err(Error::PermissionDenied)
        );
        assert_eq!(
            observe_exit_status_with(0, true, || panic!("must not yield")),
            Err(Error::PermissionDenied)
        );
        assert_eq!(observe_exit_status_with(pid, true, || 7), Ok(Some(7)));
        assert_eq!(
            observe_exit_status_with(pid, true, || -abi::errno::EAGAIN),
            Ok(None)
        );
        assert_eq!(
            observe_exit_status_with(pid, true, || -abi::errno::ENOENT),
            Err(Error::NotFound)
        );
    }
}

#[inline(always)]
#[cfg(test)]
pub fn waitpid(_pid: u32, _nohang: bool) -> Result<Option<i32>> {
    Err(Error::IOError)
}

#[inline(always)]
#[cfg(not(test))]
#[deprecated(note = "Use linux_compat::wait::wait[_nohang]_for or task_permit::pending")]
pub fn exo_wait(pid: u32, nohang: bool) -> Result<Option<i32>> {
    waitpid(pid, nohang)
}

#[inline(always)]
#[cfg(test)]
#[deprecated(note = "Use linux_compat::wait::wait[_nohang]_for or task_permit::pending")]
pub fn exo_wait(_pid: u32, _nohang: bool) -> Result<Option<i32>> {
    Err(Error::IOError)
}

#[inline(always)]
#[cfg(not(test))]
pub fn exo_kill(_pid: u32) -> Result<()> {
    let ret = unsafe { kagiroi_exo_syscall1(abi::syscall::SYS_EXO_KILL, _pid as usize) };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
#[cfg(not(test))]
pub fn exo_abort_env(
    authority: &abi::proc::EnvAbortCapabilityV1,
    receipt: &mut abi::proc::EnvAbortReceiptV1,
) -> Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall3(
            abi::syscall::SYS_EXO_ABORT_ENV,
            authority.target_pid as usize,
            authority as *const abi::proc::EnvAbortCapabilityV1 as usize,
            receipt as *mut abi::proc::EnvAbortReceiptV1 as usize,
        )
    };
    record_exo_abort_env_ret(ret);
    // 606 may have completed teardown before its receipt copyout faults. The
    // exact retained selector is therefore reconciled immediately; 624 never
    // re-executes abort or quarantine and returns EAGAIN while replay custody
    // must be transferred to the bounded Orchestrator cleanup ledger.
    if ret == -abi::errno::EFAULT {
        return exo_abort_env_reconcile(authority, receipt);
    }
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
#[cfg(not(test))]
pub fn exo_abort_env_reconcile(
    authority: &abi::proc::EnvAbortCapabilityV1,
    receipt: &mut abi::proc::EnvAbortReceiptV1,
) -> Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall3(
            abi::syscall::SYS_EXO_ABORT_ENV_RECONCILE,
            authority.target_pid as usize,
            authority as *const abi::proc::EnvAbortCapabilityV1 as usize,
            receipt as *mut abi::proc::EnvAbortReceiptV1 as usize,
        )
    };
    record_exo_abort_env_ret(ret);
    let _ = errno_translate(ret)?;
    Ok(())
}

/// Permanently quarantine an initial image whose creator lost a known
/// lifecycle outcome. This is deliberately distinct from abort: quarantine
/// consumes the exact abort authority without claiming that teardown
/// completed, and the Kernel keeps the target non-runnable.
#[inline(always)]
#[cfg(not(test))]
pub fn exo_initial_image_quarantine(authority: &abi::proc::EnvAbortCapabilityV1) -> Result<()> {
    let ret = unsafe {
        kagiroi_exo_syscall2(
            abi::syscall::SYS_EXO_INITIAL_IMAGE_QUARANTINE,
            authority.target_pid as usize,
            authority as *const abi::proc::EnvAbortCapabilityV1 as usize,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
#[cfg(all(not(test), target_arch = "aarch64"))]
pub fn exo_commit_initial_image_v2(
    request: &abi::execution_lifecycle::ExecutionInitialImageCommitRequestV2,
) -> Result<()> {
    abi::execution_lifecycle::validate_execution_initial_image_commit_request_v2(request)
        .map_err(|_| Error::InvalidArgument)?;
    let ret = unsafe {
        kagiroi_exo_syscall6(
            abi::syscall::SYS_EXO_COMMIT_ENV,
            request as *const abi::execution_lifecycle::ExecutionInitialImageCommitRequestV2
                as usize,
            core::mem::size_of::<abi::execution_lifecycle::ExecutionInitialImageCommitRequestV2>(),
            0,
            0,
            0,
            0,
        )
    };
    let _ = errno_translate(ret)?;
    Ok(())
}

#[inline(always)]
#[cfg(all(not(test), not(target_arch = "aarch64")))]
pub fn exo_commit_initial_image_v2(
    _request: &abi::execution_lifecycle::ExecutionInitialImageCommitRequestV2,
) -> Result<()> {
    Err(Error::IOError)
}

#[inline(always)]
#[cfg(all(not(test), target_arch = "aarch64"))]
pub fn exo_commit_local_initial_image(
    request: &abi::execution_lifecycle::ExecutionLocalInitialImageCommitRequestV1,
) -> Result<()> {
    abi::execution_lifecycle::validate_execution_local_initial_image_commit_request_v1(request)
        .map_err(|_| Error::InvalidArgument)?;
    let ret = unsafe {
        kagiroi_exo_syscall6(
            abi::syscall::SYS_EXO_COMMIT_LOCAL_INITIAL_IMAGE,
            request as *const abi::execution_lifecycle::ExecutionLocalInitialImageCommitRequestV1
                as usize,
            core::mem::size_of::<abi::execution_lifecycle::ExecutionLocalInitialImageCommitRequestV1>(
            ),
            0,
            0,
            0,
            0,
        )
    };
    decode_local_initial_image_commit_result(request.kind, ret)
}

#[cfg(any(test, target_arch = "aarch64"))]
fn decode_local_initial_image_commit_result(kind: u16, ret: isize) -> Result<()> {
    let value = errno_translate(ret)?;
    if kind
        == abi::execution_lifecycle::EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_BOOTSTRAP_SERVICE_V1
        && value != 0
    {
        return Err(Error::IOError);
    }
    Ok(())
}

#[inline(always)]
#[cfg(all(not(test), not(target_arch = "aarch64")))]
pub fn exo_commit_local_initial_image(
    _request: &abi::execution_lifecycle::ExecutionLocalInitialImageCommitRequestV1,
) -> Result<()> {
    Err(Error::IOError)
}

#[inline(always)]
#[cfg(test)]
pub fn exo_kill(_pid: u32) -> Result<()> {
    Err(Error::IOError)
}

#[inline(always)]
#[cfg(test)]
pub fn exo_abort_env(
    _authority: &abi::proc::EnvAbortCapabilityV1,
    _receipt: &mut abi::proc::EnvAbortReceiptV1,
) -> Result<()> {
    Err(Error::IOError)
}

#[inline(always)]
#[cfg(test)]
pub fn exo_abort_env_reconcile(
    _authority: &abi::proc::EnvAbortCapabilityV1,
    _receipt: &mut abi::proc::EnvAbortReceiptV1,
) -> Result<()> {
    Err(Error::IOError)
}

#[inline(always)]
#[cfg(test)]
pub fn exo_initial_image_quarantine(_authority: &abi::proc::EnvAbortCapabilityV1) -> Result<()> {
    Err(Error::IOError)
}

#[cfg(test)]
mod tests {
    use super::{SchedReservationAttachStatusV1, sched_reservation_attach_status_v1};
    use libos_common::Error;

    #[test]
    fn munmap_observation_preserves_every_return_and_tracks_success_once() {
        use core::cell::Cell;
        for ret in [
            0,
            7,
            isize::MAX,
            -1,
            -11,
            -12,
            -16,
            -4095,
            -4096,
            isize::MIN,
        ] {
            let tracks = Cell::new(0);
            let result = super::finish_munmap_observed(ret, || tracks.set(tracks.get() + 1));
            let original = super::errno_translate(ret).map(|_| ());
            assert_eq!(result.map_err(|failure| failure.error), original);
            assert_eq!(tracks.get(), usize::from(original.is_ok()));
            if let Err(failure) = result {
                assert_eq!(failure.raw_return, ret);
            }
        }
    }

    #[test]
    fn initial_image_prepared_observation_preserves_raw_status_and_translation() {
        use core::cell::Cell;
        for ret in [
            0,
            -abi::errno::EBUSY,
            -abi::errno::EPERM,
            -abi::errno::EINVAL,
        ] {
            let calls = Cell::new(0);
            let observed = Cell::new(isize::MAX);
            let result = super::finish_initial_image_prepared_observation(ret, |status| {
                calls.set(calls.get() + 1);
                observed.set(status);
            });
            assert_eq!(calls.get(), 1);
            assert_eq!(observed.get(), ret);
            assert_eq!(result, super::errno_translate(ret).map(|_| ()));
        }
    }

    #[test]
    fn bootstrap_commit_return_requires_exact_zero_and_preserves_errno() {
        let bootstrap = abi::execution_lifecycle::EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_BOOTSTRAP_SERVICE_V1;
        assert_eq!(
            super::decode_local_initial_image_commit_result(bootstrap, 0),
            Ok(())
        );
        for positive in [1, 632, isize::MAX] {
            assert_eq!(
                super::decode_local_initial_image_commit_result(bootstrap, positive),
                Err(Error::IOError)
            );
        }
        for negative in [
            -1,
            -abi::errno::EBUSY,
            -abi::errno::EAGAIN,
            -abi::errno::EFAULT,
            -abi::errno::EIO,
            -4095,
        ] {
            let expected = super::errno_translate(negative).map(|_| ());
            assert!(expected.is_err());
            assert_eq!(
                super::decode_local_initial_image_commit_result(bootstrap, negative),
                expected
            );
        }
    }

    #[test]
    fn bootstrap_commit_rejects_negative_values_outside_errno_range() {
        let bootstrap = abi::execution_lifecycle::EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_BOOTSTRAP_SERVICE_V1;
        for invalid in [-4096, isize::MIN] {
            assert_eq!(
                super::decode_local_initial_image_commit_result(bootstrap, invalid),
                Err(Error::IOError)
            );
        }
    }

    #[test]
    fn local_direct_commit_retains_existing_nonnegative_return_contract() {
        let local = abi::execution_lifecycle::EXECUTION_LOCAL_INITIAL_IMAGE_COMMIT_KIND_DYNAMIC_LOCAL_DIRECT_V1;
        for successful in [0, 1, 632, isize::MAX] {
            assert_eq!(
                super::decode_local_initial_image_commit_result(local, successful),
                Ok(())
            );
        }
        for negative in [-abi::errno::EBUSY, -abi::errno::EFAULT, -abi::errno::EIO] {
            assert_eq!(
                super::decode_local_initial_image_commit_result(local, negative),
                super::errno_translate(negative).map(|_| ())
            );
        }
    }

    #[test]
    fn reservation_attach_preserves_kernel_busy_as_typed_status() {
        assert_eq!(
            sched_reservation_attach_status_v1(-(abi::errno::EBUSY as isize)),
            Ok(SchedReservationAttachStatusV1::Busy)
        );
        assert_eq!(
            sched_reservation_attach_status_v1(0),
            Ok(SchedReservationAttachStatusV1::Attached)
        );
        assert_eq!(
            sched_reservation_attach_status_v1(-(abi::errno::EPERM as isize)),
            Err(Error::PermissionDenied)
        );
    }
}
