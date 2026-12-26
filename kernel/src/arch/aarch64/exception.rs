use core::arch::{asm, global_asm};
use core::fmt::Write;
use core::sync::atomic::{AtomicU64, Ordering};

use crate::arch::aarch64::uart::UartWriter;

#[cfg(feature = "aarch64-live-entry-trial")]
#[path = "live_entry.rs"]
mod live_entry;

#[cfg(feature = "aarch64-live-entry-cycle")]
pub(super) fn rollback_observation() -> Option<[u64; 4]> {
    live_entry::machine::rollback_observation()
}

static EXC_COUNT: AtomicU64 = AtomicU64::new(0);

unsafe extern "C" {
    static __el1_stacks_start: u8;
}

/// Runs only after the stackless EL1 fatal entry claimed this exact core's
/// stop slot and installed its separate emergency SP. No lock, allocator,
/// process lookup or return path is permitted here; the only normal-stack
/// reads are the bounded frame records of the faulting context.
#[unsafe(no_mangle)]
extern "C" fn el1_fatal_stop_v1(
    kind: u64,
    esr: u64,
    far: u64,
    elr: u64,
    spsr: u64,
    original_sp: u64,
    lr: u64,
    core: u64,
) -> ! {
    use crate::stop::{held, held_key as k};
    let token: u64;
    let mpidr: u64;
    let fault_fp: u64;
    unsafe {
        asm!("mrs {token}, tpidr_el1", "mrs {mpidr}, mpidr_el1", "ldr {fp}, [x29]",
            token = out(reg) token, mpidr = out(reg) mpidr, fp = out(reg) fault_fp,
            options(readonly, nostack, preserves_flags));
    }
    let core = core as usize;
    let layout = super::entry::checked_el1_stack_layout();
    let normal = layout.and_then(|layout| layout.normal_bounds(core));
    let emergency = layout.and_then(|layout| layout.emergency_bounds(core));
    if super::el1_stack_core::core_from_fatal_token(token, mpidr, true) != Some(core)
        || normal.is_none()
        || emergency.is_none()
    {
        crate::stop::park_unverified_entry_claim();
    }
    let (normal_low, normal_high) = normal.unwrap_or_default();
    let (emergency_low, emergency_high) = emergency.unwrap_or_default();
    // The faulting context's own frame chain lives on its normal stack.
    let frames = crate::stop::mirror::walk_frames(
        fault_fp,
        original_sp.max(normal_low),
        normal_high,
        0,
        |address| unsafe { core::ptr::read_volatile(address as *const u64) },
    );
    let held = [
        held(k::KIND, kind),
        held(k::TOKEN, token),
        held(k::STACK_LOW, normal_low),
        held(k::STACK_HIGH, normal_high),
        held(k::EMERGENCY_LOW, emergency_low),
        held(k::EMERGENCY_HIGH, emergency_high),
    ];
    let mut request = crate::stop::StopRequestV1::new(
        crate::stop::StopSiteV1::caller(),
        abi::stop_record::StopClass::HwException,
        if kind == 0 {
            crate::stop::ExceptionStopReason::SyncEl1t
        } else {
            crate::stop::ExceptionStopReason::SyncEl1h
        },
        &held,
    );
    request.hw = [
        Some(esr),
        Some(far),
        Some(elr),
        Some(spsr),
        Some(original_sp),
        Some(lr),
    ];
    crate::stop::stop_claimed_by_entry(core, &request, frames)
}

#[unsafe(no_mangle)]
pub extern "C" fn exception_counter_tick(kind: u64, esr: u64, far: u64) {
    let _ = kind;
    let _ = esr;
    let _ = far;
    EXC_COUNT.fetch_add(1, Ordering::Relaxed);
}

/// Installs the EL1 exception vector table.
///
/// # Safety
/// The caller must ensure `__vector_table` is linked, correctly aligned, and
/// valid for the current CPU, and must call this at a point where replacing
/// `VBAR_EL1` cannot race with another vector-table update.
pub unsafe fn install_vectors() {
    unsafe {
        unsafe extern "C" {
            static __vector_table: u8;
        }
        let base = &__vector_table as *const u8 as u64;
        asm!(
            "msr vbar_el1, {val:x}",
            val = in(reg) base,
            options(nostack, preserves_flags)
        );
        asm!("isb", options(nostack, preserves_flags));
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct CurrentExecutionUserAccessIdentityV1 {
    pid: u32,
    root: u64,
    address_space_incarnation: u64,
    address_revision: u64,
}

const fn execution_user_access_frontier_roots_match_exact(
    pid: u32,
    proc_pid: u32,
    proc_root: u64,
    mapping_root: u64,
    installed_root: u64,
) -> bool {
    pid != 0
        && proc_pid == pid
        && proc_root != 0
        && proc_root == mapping_root
        && proc_root == installed_root
}

fn current_execution_user_access_identity() -> Option<CurrentExecutionUserAccessIdentityV1> {
    let core = crate::arch::aarch64::cpu::current_core_id();
    let pid = crate::proc::current_pid_for_core(core)?;
    let proc_identity =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)?;
    let (mapping_root, address_space_incarnation) =
        crate::memory::mapping_lease::execution_address_identity_for_pid(pid)?;
    let proc_root = crate::arch::aarch64::paging::ttbr_base(proc_identity.root);
    let installed_root = crate::arch::aarch64::paging::ttbr_base(unsafe {
        crate::arch::aarch64::paging::read_ttbr0()
    });
    execution_user_access_frontier_roots_match_exact(
        pid,
        proc_identity.pid,
        proc_root,
        mapping_root,
        installed_root,
    )
    .then_some(CurrentExecutionUserAccessIdentityV1 {
        pid,
        root: proc_root,
        address_space_incarnation,
        address_revision: proc_identity.address_revision,
    })
}

#[track_caller]
/// The final EL1 return check may replace a selected task before ERET.
/// A typed dispatch can already have installed that exact task's counted
/// return claim. Discard only the matching local claim, never a peer's
/// reader and never a fabricated EL0 entry or entry observation.
pub(super) fn withdraw_unexecuted_return(full_pid: u32) -> bool {
    let Some(id) = current_execution_user_access_identity() else {
        return false;
    };
    if id.pid != full_pid {
        return false;
    }
    crate::sched::release_execution_user_return_claim_on_entry(
        id.pid,
        id.root,
        id.address_space_incarnation,
        id.address_revision,
    )
    .is_ok()
}

fn execution_user_access_terminal(
    reason: crate::stop::ExecutionUserAccessStopReason,
    code: u64,
    identity: Option<CurrentExecutionUserAccessIdentityV1>,
) -> ! {
    use crate::stop::held_key as k;
    let mut evidence = crate::stop::StopEvidenceV1::new(reason).with(k::CODE, code);
    if let Some(i) = identity {
        evidence = evidence
            .with(k::PID, u64::from(i.pid))
            .with(k::ROOT, i.root)
            .with(k::INCARNATION, i.address_space_incarnation)
            .with(k::REVISION, i.address_revision);
    }
    evidence.stop(abi::stop_record::StopClass::Invariant)
}

const fn spsr_is_el0t(spsr: u64) -> bool {
    const SPSR_MODE_MASK: u64 = 0xF;
    const SPSR_EL0T: u64 = 0;
    spsr & SPSR_MODE_MASK == SPSR_EL0T
}

/// Publish the exact per-core ActiveEL0 claim immediately before return. The
/// actual outgoing SPSR at the frontier decides whether this is an EL0 return;
/// it must never be substituted with the immutable exception-entry origin.
/// Selected dispatch arrives already active; normal and boot returns reserve
/// and publish through this same suffix.
#[unsafe(no_mangle)]
pub(crate) extern "C" fn execution_before_el0_eret(target_spsr: u64) {
    // Also for a core that goes back to sleep.
    #[cfg(feature = "aarch64-live-kernel")]
    super::live_code::take_vectors();
    if !spsr_is_el0t(target_spsr) {
        return;
    }
    let identity = current_execution_user_access_identity().unwrap_or_else(|| {
        execution_user_access_terminal(
            crate::stop::ExecutionUserAccessStopReason::ReturnIdentityMissing,
            1,
            None,
        )
    });
    loop {
        if crate::sched::execution_user_return_claim_is_active_exact(
            identity.pid,
            identity.root,
            identity.address_space_incarnation,
            identity.address_revision,
        ) {
            break;
        }
        match crate::sched::prepare_execution_user_return_claim(
            identity.pid,
            identity.root,
            identity.address_space_incarnation,
            identity.address_revision,
        ) {
            Ok(claim) => {
                if current_execution_user_access_identity() != Some(identity) {
                    drop(claim);
                    execution_user_access_terminal(
                        crate::stop::ExecutionUserAccessStopReason::ReturnIdentityChanged,
                        1,
                        Some(identity),
                    );
                }
                claim.publish_active_infallible();
                // The common suffix confirms this freshly published claim once.
                break;
            }
            Err(deferred_or_rejected) => {
                if let Err(evidence) = deferred_or_rejected.wait_until_exact_writer_open() {
                    evidence.stop(abi::stop_record::StopClass::Invariant);
                }
                if current_execution_user_access_identity() != Some(identity) {
                    execution_user_access_terminal(
                        crate::stop::ExecutionUserAccessStopReason::ReturnIdentityChanged,
                        2,
                        Some(identity),
                    );
                }
            }
        }
    }
    if !crate::sched::execution_user_return_claim_is_active_exact(
        identity.pid,
        identity.root,
        identity.address_space_incarnation,
        identity.address_revision,
    ) {
        execution_user_access_terminal(
            crate::stop::ExecutionUserAccessStopReason::ReturnActiveConfirm,
            1,
            Some(identity),
        );
    }
    // Quiescence is a diagnostic/lifecycle observation after the exact claim
    // is authoritative; its ignored result grants no return authority.
    let _ = crate::sched::execution_retirement::record_current_core_quiescence();
    // A wake publication that claimed this core is passed to another waiting
    // core when this return resumes a thread without a run-queue selection.
    crate::sched::arch::wait_wake_hand_on_unsettled_claim();
    crate::stop::stamp_progress(abi::stop_record::ProgressPhase::UserReturn, None);
    // ERET synchronizes this register write. User TLS in TPIDR_EL0 is
    // independent. Publish only after the exact outgoing claim is confirmed.
    let public_identity = crate::proc::public_task_identity_word(identity.pid);
    unsafe {
        asm!("msr tpidrro_el0, {}", in(reg) public_identity, options(nostack, preserves_flags));
    }
}

/// Consume the unique ActiveEL0 claim before any Rust entry handler can change
/// current PID, TTBR or Proc identity. A duplicate EL0 release and an EL0
/// entry without a prior return reservation are both terminal invariant loss.
#[unsafe(no_mangle)]
extern "C" fn execution_on_exception_entry(origin_spsr: u64, kind: u64) -> u64 {
    crate::stop::stamp_progress(abi::stop_record::ProgressPhase::ExceptionEntry, None);
    if !spsr_is_el0t(origin_spsr) {
        #[cfg(feature = "aarch64-live-entry-trial")]
        if kind == 0 && origin_spsr & 15 == 5 {
            live_entry::machine::idle_irq();
        }
        return 0;
    }
    let identity = current_execution_user_access_identity().unwrap_or_else(|| {
        execution_user_access_terminal(
            crate::stop::ExecutionUserAccessStopReason::ReturnIdentityMissing,
            2,
            None,
        )
    });
    let entry_core = crate::sched::arch::current_core_id();
    crate::sched::arch::note_el0_exception_entry(entry_core as u32, identity.pid);
    if kind == u64::from(abi::dispatch_wait::ENTRY_SYNC)
        || kind == u64::from(abi::dispatch_wait::ENTRY_OTHER_EXCEPTION)
    {
        crate::sched::arch::observe_first_el0_entry(entry_core, identity.pid, true, || {
            let elr: u64;
            unsafe {
                asm!("mrs {elr}, elr_el1",elr=out(reg)elr,options(nostack,preserves_flags));
            }
            let esr = if kind == u64::from(abi::dispatch_wait::ENTRY_SYNC) {
                let esr: u64;
                unsafe {
                    asm!("mrs {esr}, esr_el1",esr=out(reg)esr,options(nostack,preserves_flags));
                }
                esr
            } else {
                0
            };
            crate::sched::dispatch_wait_observation_core::El0EntryV3 {
                from_el0: true,
                core: entry_core as u32,
                pid: identity.pid,
                kind: kind as u8,
                tick: crate::sched::arch::tick_count(),
                elr,
                esr,
                far: if kind == u64::from(abi::dispatch_wait::ENTRY_SYNC)
                    && abi::dispatch_wait::is_lower_el_abort(esr)
                {
                    let far: u64;
                    unsafe {
                        asm!("mrs {far}, far_el1",far=out(reg)far,options(nostack,preserves_flags));
                    }
                    far
                } else {
                    0
                },
            }
        });
    }
    if let Err(error) = crate::sched::release_execution_user_return_claim_on_entry(
        identity.pid,
        identity.root,
        identity.address_space_incarnation,
        identity.address_revision,
    )
    .and_then(|receipt| receipt.ok_or(13))
    {
        execution_user_access_terminal(
            crate::stop::ExecutionUserAccessStopReason::EntryRelease,
            error,
            Some(identity),
        );
    }
    #[cfg(feature = "aarch64-live-entry-trial")]
    if kind == 0 {
        live_entry::machine::irq(entry_core);
    }
    if crate::proc::image_replacement_observer::timing::cpu_entry_observation_pending(entry_core) {
        let entry_elr: u64;
        unsafe {
            asm!("mrs {elr}, elr_el1",elr=out(reg)entry_elr,options(nostack,preserves_flags));
        }
        let entry_esr = if kind == u64::from(abi::dispatch_wait::ENTRY_SYNC) {
            let value: u64;
            unsafe {
                asm!("mrs {esr}, esr_el1",esr=out(reg)value,options(nostack,preserves_flags));
            }
            value
        } else {
            0
        };
        crate::proc::image_replacement_observer::timing::cpu_actual_entry(
            entry_core,
            identity.pid,
            identity.root,
            identity.address_space_incarnation,
            identity.address_revision,
            crate::arch::aarch64::tick_count(),
            kind,
            entry_elr,
            entry_esr,
        );
    }
    u64::from(identity.pid)
}

/// Synchronous EL0 path's retirement safe point, after dispatch and before
/// the exception-return frontier. The frame is the live sync frame.
#[unsafe(no_mangle)]
extern "C" fn execution_retirement_safe_point_v1(
    frame: *mut crate::arch::aarch64::usermode::TrapFrame,
) {
    if let Some(tf) = unsafe { frame.as_mut() } {
        crate::arch::aarch64::usermode::retirement_safe_point_before_exception_return(
            crate::arch::aarch64::cpu::current_core_id(),
            tf,
        );
    }
}

#[unsafe(no_mangle)]
pub extern "C" fn exception_rust(
    kind: u64,
    esr: u64,
    far: u64,
    fault_lr: u64,
    fault_x0: u64,
    fault_x1: u64,
    fault_x2: u64,
    fault_x9: u64,
) -> ! {
    let elr: u64;
    let spsr: u64;
    let core = crate::arch::aarch64::cpu::current_core_id();
    let pid = crate::proc::current_pid_for_core(core).unwrap_or(0);
    unsafe {
        asm!(
            "mrs {val}, elr_el1",
            val = out(reg) elr,
            options(nostack, preserves_flags)
        );
        asm!(
            "mrs {val}, spsr_el1",
            val = out(reg) spsr,
            options(nostack, preserves_flags)
        );
    }
    let _ = writeln!(
        UartWriter,
        "[EXC] core={} pid={} kind={:#x} esr={:#x} far={:#x} elr={:#x} spsr={:#x} fault_lr={:#x} fault_x0={:#x} fault_x1={:#x} fault_x2={:#x} fault_x9={:#x}",
        core, pid, kind, esr, far, elr, spsr, fault_lr, fault_x0, fault_x1, fault_x2, fault_x9
    );
    use crate::stop::{held, held_key as k};
    let held = [held(k::KIND, kind), held(k::X0, fault_x0)];
    let mut request = crate::stop::StopRequestV1::new(
        crate::stop::StopSiteV1::caller(),
        abi::stop_record::StopClass::HwException,
        crate::stop::ExceptionStopReason::AsyncException,
        &held,
    );
    request.hw = [
        Some(esr),
        Some(far),
        Some(elr),
        Some(spsr),
        None,
        Some(fault_lr),
    ];
    crate::stop::kernel_stop_with(&request)
}

global_asm!(
    r#".section .vectors, "ax""#,
    ".align 11",
    ".global __vector_table",
    "__vector_table:",
    // EL1t
    "b sync_el1t",
    ".balign 0x80",
    "b irq_el1t",
    ".balign 0x80",
    "b fiq_el1t",
    ".balign 0x80",
    "b serr_el1t",
    ".balign 0x80",
    // EL1h
    "b sync_el1h",
    ".balign 0x80",
    "b irq_el1h",
    ".balign 0x80",
    "b fiq_el1h",
    ".balign 0x80",
    "b serr_el1h",
    ".balign 0x80",
    // EL0 64-bit
    "b sync_el0_64",
    ".balign 0x80",
    "b irq_el0_64",
    ".balign 0x80",
    "b fiq_el0_64",
    ".balign 0x80",
    "b serr_el0_64",
    ".balign 0x80",
    // EL0 32-bit (not used)
    "b sync_el0_32",
    ".balign 0x80",
    "b irq_el0_32",
    ".balign 0x80",
    "b fiq_el0_32",
    ".balign 0x80",
    "b serr_el0_32",
    ".balign 0x80",
    // Common exception path
    "vector_common:",
    "  mov x19, x30",
    "  mov x20, x0",
    "  mov x21, x1",
    "  mov x22, x2",
    "  mov x23, x9",
    "  mrs x24, esr_el1",
    "  mrs x25, far_el1",
    "  mrs x0, spsr_el1",
    "  mov x1, #4",
    "  bl execution_on_exception_entry",
    "  mov x0, x20",
    "  mov x1, x24",
    "  mov x2, x25",
    "  bl exception_counter_tick",
    "  mov x3, x19",
    "  mov x4, x20",
    "  mov x5, x21",
    "  mov x6, x22",
    "  mov x7, x23",
    "  bl exception_rust",
    // EL1 fatal path: do not push even one byte on the possibly overflowed
    // normal stack. Unknown/pre-MMU/nested entries stop without using a stack.
    "__kagiroi_el1_fatal_entry_v1:",
    "  msr daifset, #0xf",
    "  mov x19, x30",
    "  mov x20, x0",
    "  mov x26, sp",
    "  mrs x11, sctlr_el1",
    "  tbz x11, #0, __kagiroi_el1_fatal_unavailable_v1",
    "  tbz x11, #2, __kagiroi_el1_fatal_unavailable_v1",
    "  mrs x9, tpidr_el1",
    "  movz x10, #0x4b47, lsl #48",
    "  eor x9, x9, x10",
    "  lsr x10, x9, #40",
    "  cbnz x10, __kagiroi_el1_fatal_unavailable_v1",
    "  ubfx x10, x9, #8, #32",
    "  mrs x11, mpidr_el1",
    "  and x12, x11, #0xffffff",
    "  ubfx x11, x11, #32, #8",
    "  orr x11, x12, x11, lsl #24",
    "  cmp x10, x11",
    "  b.ne __kagiroi_el1_fatal_unavailable_v1",
    "  and x9, x9, #0xff",
    "  cmp x9, #{fatal_cores}",
    "  b.hs __kagiroi_el1_fatal_unavailable_v1",
    "  adrp x12, {stop_record}",
    "  add x12, x12, :lo12:{stop_record}",
    "  mov x10, #{stop_core_bytes}",
    "  madd x12, x9, x10, x12",
    "  add x12, x12, #{stop_header_bytes}",
    "  ldaxr x10, [x12]",
    "  cbnz x10, __kagiroi_el1_fatal_unavailable_v1",
    "  mov x10, #1",
    "  stlxr w11, x10, [x12]",
    "  cbnz w11, __kagiroi_el1_fatal_unavailable_v1",
    "  mrs x1, esr_el1",
    "  mrs x2, far_el1",
    "  mrs x3, elr_el1",
    "  mrs x4, spsr_el1",
    "  mov x0, x20",
    "  mov x5, x26",
    "  mov x6, x19",
    "  mov x7, x9",
    "  sub x10, x9, #1",
    "  mov x11, #{fatal_last_slot}",
    "  cmp x9, #0",
    "  csel x10, x11, x10, eq",
    "  adrp x11, {el1_stacks}",
    "  add x11, x11, :lo12:{el1_stacks}",
    "  add x10, x11, x10, lsl #21",
    "  add x10, x10, #{emergency_end_pages}, lsl #12",
    "  msr spsel, #1",
    "  mov sp, x10",
    "  bl el1_fatal_stop_v1",
    "__kagiroi_el1_fatal_unavailable_v1:",
    "  clrex",
    "  wfi",
    "  b __kagiroi_el1_fatal_unavailable_v1",
    // EL0 sync path (saves/restores regs + eret)
    "sync_el0_common:",
    "  sub sp, sp, #784",
    "  stp x0,  x1,  [sp, #0]",
    ".if {entry_trial}",
    "  adr x0, __vector_table",
    ".Lkagiroi_sync_after_first_pair:",
    ".endif",
    "  stp x2,  x3,  [sp, #16]",
    "  stp x4,  x5,  [sp, #32]",
    "  stp x6,  x7,  [sp, #48]",
    "  stp x8,  x9,  [sp, #64]",
    "  stp x10, x11, [sp, #80]",
    "  stp x12, x13, [sp, #96]",
    "  stp x14, x15, [sp, #112]",
    "  stp x16, x17, [sp, #128]",
    "  stp x18, x19, [sp, #144]",
    "  stp x20, x21, [sp, #160]",
    "  stp x22, x23, [sp, #176]",
    "  stp x24, x25, [sp, #192]",
    "  stp x26, x27, [sp, #208]",
    "  stp x28, x29, [sp, #224]",
    "  stp x30, xzr, [sp, #240]",
    "  stp q0,  q1,  [sp, #256]",
    "  stp q2,  q3,  [sp, #288]",
    "  stp q4,  q5,  [sp, #320]",
    "  stp q6,  q7,  [sp, #352]",
    "  stp q8,  q9,  [sp, #384]",
    "  stp q10, q11, [sp, #416]",
    "  stp q12, q13, [sp, #448]",
    "  stp q14, q15, [sp, #480]",
    "  stp q16, q17, [sp, #512]",
    "  stp q18, q19, [sp, #544]",
    "  stp q20, q21, [sp, #576]",
    "  stp q22, q23, [sp, #608]",
    "  stp q24, q25, [sp, #640]",
    "  stp q26, q27, [sp, #672]",
    "  stp q28, q29, [sp, #704]",
    "  stp q30, q31, [sp, #736]",
    "  mrs x9, fpcr",
    "  mrs x10, fpsr",
    "  add x11, sp, #768",
    "  stp x9, x10, [x11]",
    ".if {entry_trial}",
    "  mov x21, x0",
    ".endif",
    "  mrs x19, esr_el1",
    "  mrs x20, far_el1",
    "  mrs x0, spsr_el1",
    "  mov x1, #1",
    "  bl execution_on_exception_entry",
    ".if {entry_trial}",
    // The normal entry has consumed the exact claim. x0 holds that PID.
    "  mov x22, x0",
    "  mov x1, x21",
    "  mov x2, x19",
    "  ldr x3, [sp, #64]",
    "  bl kagiroi_live_entry_observe_v1",
    ".endif",
    "  mov x1, x19",
    "  mov x2, x20",
    "  mov x0, sp",
    "  bl sync_el0_rust",
    ".if {entry_trial}",
    "  .global __kagiroi_live_dispatch_return",
    "__kagiroi_live_dispatch_return:",
    "  adr x0, __kagiroi_live_dispatch_return",
    "  mov x1, x22",
    "  ldr x2, [sp, #64]",
    "  ldr x3, [sp, #0]",
    "  mov x4, x19",
    "  bl kagiroi_live_entry_result_v1",
    ".endif",
    // Retirement safe point of the normal fall-through: a revoked member
    // never returns to EL0 from here; any other core records quiescence.
    "  mov x0, sp",
    "  bl execution_retirement_safe_point_v1",
    "  mrs x0, spsr_el1",
    "  bl execution_before_el0_eret",
    "  bl handoff_timer_service_start_at_return_frontier_v1",
    "  add x11, sp, #768",
    "  ldp x9, x10, [x11]",
    "  msr fpcr, x9",
    "  msr fpsr, x10",
    "  ldp q0,  q1,  [sp, #256]",
    "  ldp q2,  q3,  [sp, #288]",
    "  ldp q4,  q5,  [sp, #320]",
    "  ldp q6,  q7,  [sp, #352]",
    "  ldp q8,  q9,  [sp, #384]",
    "  ldp q10, q11, [sp, #416]",
    "  ldp q12, q13, [sp, #448]",
    "  ldp q14, q15, [sp, #480]",
    "  ldp q16, q17, [sp, #512]",
    "  ldp q18, q19, [sp, #544]",
    "  ldp q20, q21, [sp, #576]",
    "  ldp q22, q23, [sp, #608]",
    "  ldp q24, q25, [sp, #640]",
    "  ldp q26, q27, [sp, #672]",
    "  ldp q28, q29, [sp, #704]",
    "  ldp q30, q31, [sp, #736]",
    "  ldp x30, xzr, [sp, #240]",
    "  ldp x28, x29, [sp, #224]",
    "  ldp x26, x27, [sp, #208]",
    "  ldp x24, x25, [sp, #192]",
    "  ldp x22, x23, [sp, #176]",
    "  ldp x20, x21, [sp, #160]",
    "  ldp x18, x19, [sp, #144]",
    "  ldp x16, x17, [sp, #128]",
    "  ldp x14, x15, [sp, #112]",
    "  ldp x12, x13, [sp, #96]",
    "  ldp x10, x11, [sp, #80]",
    "  ldp x8,  x9,  [sp, #64]",
    "  ldp x6,  x7,  [sp, #48]",
    "  ldp x4,  x5,  [sp, #32]",
    "  ldp x2,  x3,  [sp, #16]",
    "  ldp x0,  x1,  [sp, #0]",
    "  add sp, sp, #784",
    "  .global __kagiroi_el0_eret_sync_frame_v1",
    "  .type __kagiroi_el0_eret_sync_frame_v1, %function",
    "__kagiroi_el0_eret_sync_frame_v1:",
    "  eret",
    "  .size __kagiroi_el0_eret_sync_frame_v1, . - __kagiroi_el0_eret_sync_frame_v1",
    // IRQ common path
    "irq_common:",
    // Reserve four aligned metadata slots after the 784-byte register frame.
    // They bind the return hook to entry-time SPSR and carry the frame-local
    // one-shot irq_rust receipt and immutable entry ELR. The identity helper's
    // actual pre-release full PID is passed as an IRQ argument, not re-looked up.
    "  sub sp, sp, #816",
    "  stp x0,  x1,  [sp, #0]",
    "  stp x2,  x3,  [sp, #16]",
    "  stp x4,  x5,  [sp, #32]",
    "  stp x6,  x7,  [sp, #48]",
    "  stp x8,  x9,  [sp, #64]",
    "  stp x10, x11, [sp, #80]",
    "  stp x12, x13, [sp, #96]",
    "  stp x14, x15, [sp, #112]",
    "  stp x16, x17, [sp, #128]",
    "  stp x18, x19, [sp, #144]",
    "  stp x20, x21, [sp, #160]",
    "  stp x22, x23, [sp, #176]",
    "  stp x24, x25, [sp, #192]",
    "  stp x26, x27, [sp, #208]",
    "  stp x28, x29, [sp, #224]",
    "  stp x30, xzr, [sp, #240]",
    "  stp q0,  q1,  [sp, #256]",
    "  stp q2,  q3,  [sp, #288]",
    "  stp q4,  q5,  [sp, #320]",
    "  stp q6,  q7,  [sp, #352]",
    "  stp q8,  q9,  [sp, #384]",
    "  stp q10, q11, [sp, #416]",
    "  stp q12, q13, [sp, #448]",
    "  stp q14, q15, [sp, #480]",
    "  stp q16, q17, [sp, #512]",
    "  stp q18, q19, [sp, #544]",
    "  stp q20, q21, [sp, #576]",
    "  stp q22, q23, [sp, #608]",
    "  stp q24, q25, [sp, #640]",
    "  stp q26, q27, [sp, #672]",
    "  stp q28, q29, [sp, #704]",
    "  stp q30, q31, [sp, #736]",
    "  mrs x9, fpcr",
    "  mrs x10, fpsr",
    "  add x11, sp, #768",
    "  stp x9, x10, [x11]",
    "  mrs x9, spsr_el1",
    "  str x9, [sp, #784]",
    "  mrs x10, elr_el1",
    "  str x10, [sp, #800]",
    "  mov x0, x9",
    "  mov x1, #0",
    "  bl execution_on_exception_entry",
    "  mov x1, x0",
    "  ldr x2, [sp, #784]",
    "  ldr x3, [sp, #800]",
    "  mov x0, sp",
    "  bl irq_rust",
    "  str x0, [sp, #792]",
    // irq_rust performs the final GIC EOI before returning here.
    "  mrs x0, spsr_el1",
    "  bl execution_before_el0_eret",
    // Consume and clear the frame receipt before the final timer rearm. No
    // Rust call, lock acquisition, or interrupt unmask follows this hook.
    "  ldr x0, [sp, #792]",
    "  str xzr, [sp, #792]",
    "  bl timer_irq_rearm_at_return_frontier_v1",
    "  add x11, sp, #768",
    "  ldp x9, x10, [x11]",
    "  msr fpcr, x9",
    "  msr fpsr, x10",
    "  ldp q0,  q1,  [sp, #256]",
    "  ldp q2,  q3,  [sp, #288]",
    "  ldp q4,  q5,  [sp, #320]",
    "  ldp q6,  q7,  [sp, #352]",
    "  ldp q8,  q9,  [sp, #384]",
    "  ldp q10, q11, [sp, #416]",
    "  ldp q12, q13, [sp, #448]",
    "  ldp q14, q15, [sp, #480]",
    "  ldp q16, q17, [sp, #512]",
    "  ldp q18, q19, [sp, #544]",
    "  ldp q20, q21, [sp, #576]",
    "  ldp q22, q23, [sp, #608]",
    "  ldp q24, q25, [sp, #640]",
    "  ldp q26, q27, [sp, #672]",
    "  ldp q28, q29, [sp, #704]",
    "  ldp q30, q31, [sp, #736]",
    "  ldp x30, xzr, [sp, #240]",
    "  ldp x28, x29, [sp, #224]",
    "  ldp x26, x27, [sp, #208]",
    "  ldp x24, x25, [sp, #192]",
    "  ldp x22, x23, [sp, #176]",
    "  ldp x20, x21, [sp, #160]",
    "  ldp x18, x19, [sp, #144]",
    "  ldp x16, x17, [sp, #128]",
    "  ldp x14, x15, [sp, #112]",
    "  ldp x12, x13, [sp, #96]",
    "  ldp x10, x11, [sp, #80]",
    "  ldp x8,  x9,  [sp, #64]",
    "  ldp x6,  x7,  [sp, #48]",
    "  ldp x4,  x5,  [sp, #32]",
    "  ldp x2,  x3,  [sp, #16]",
    "  ldp x0,  x1,  [sp, #0]",
    "  add sp, sp, #816",
    "  .global __kagiroi_el0_eret_irq_v1",
    "  .type __kagiroi_el0_eret_irq_v1, %function",
    "__kagiroi_el0_eret_irq_v1:",
    "  eret",
    "  .size __kagiroi_el0_eret_irq_v1, . - __kagiroi_el0_eret_irq_v1",
    // EL1t
    "sync_el1t: mov x0, #0; b __kagiroi_el1_fatal_entry_v1",
    "irq_el1t:  b irq_common",
    "fiq_el1t:  mov x0, #2; b vector_common",
    "serr_el1t: mov x0, #3; b vector_common",
    // EL1h
    "sync_el1h: mov x0, #4; b __kagiroi_el1_fatal_entry_v1",
    "irq_el1h:  b irq_common",
    "fiq_el1h:  mov x0, #6; b vector_common",
    "serr_el1h: mov x0, #7; b vector_common",
    // EL0 64
    "sync_el0_64: b sync_el0_common",
    "irq_el0_64:  b irq_common",
    "fiq_el0_64:  mov x0, #10; b vector_common",
    "serr_el0_64: mov x0, #11; b vector_common",
    // EL0 32
    "sync_el0_32: b sync_el0_common",
    "irq_el0_32:  b irq_common",
    "fiq_el0_32:  mov x0, #14; b vector_common",
    "serr_el0_32: mov x0, #15; b vector_common",
    // B saves the first pair in its own synchronous vector slot and goes
    // directly to the common save suffix. No user register is scratch before
    // it has been saved. Both routes use the original retirement and ERET.
    ".if {entry_trial}",
    ".balign 2048",
    ".global __kagiroi_vector_b_v1",
    "__kagiroi_vector_b_v1:",
    "b sync_el1t",
    ".balign 128",
    "b irq_common",
    ".balign 128",
    "b fiq_el1t",
    ".balign 128",
    "b serr_el1t",
    ".balign 128",
    "b sync_el1h",
    ".balign 128",
    "b irq_common",
    ".balign 128",
    "b fiq_el1h",
    ".balign 128",
    "b serr_el1h",
    ".balign 128",
    "  sub sp, sp, #784",
    "  stp x0, x1, [sp, #0]",
    "  adr x0, __kagiroi_vector_b_v1",
    "  b .Lkagiroi_sync_after_first_pair",
    ".balign 128",
    "b irq_common",
    ".balign 128",
    "b fiq_el0_64",
    ".balign 128",
    "b serr_el0_64",
    ".balign 128",
    "b sync_el0_32",
    ".balign 128",
    "b irq_common",
    ".balign 128",
    "b fiq_el0_32",
    ".balign 128",
    "b serr_el0_32",
    ".balign 128",
    ".endif",
    entry_trial = const cfg!(feature = "aarch64-live-entry-trial") as u8,
    stop_record = sym crate::stop::KAGIROI_STOP_V1,
    stop_core_bytes = const abi::stop_record::CORE_WORDS * 8,
    stop_header_bytes = const abi::stop_record::HEADER_WORDS * 8,
    el1_stacks = sym __el1_stacks_start,
    fatal_cores = const super::el1_stack_core::CORES,
    fatal_last_slot = const super::el1_stack_core::CORES - 1,
    emergency_end_pages = const (super::el1_stack_core::EMERGENCY_OFFSET + super::el1_stack_core::EMERGENCY_BYTES) / 4096,
);
