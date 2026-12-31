use core::arch::asm;
use core::ptr;
use core::sync::atomic::{AtomicBool, Ordering};

use crate::sync::{Mutex, MutexGuard};

use crate::arch::aarch64::paging::{
    AddressSpaceMutationContext, PermanentParkedTtbr0CustodyV1, UserPageTables,
    activate_user_tables, capture_permanent_parked_ttbr0_custody, install_ttbr0_with_full_barriers,
    read_ttbr0, ttbr_base,
};
use abi::errno;

#[path = "scoped_ttbr0_core.rs"]
mod scoped_ttbr0_core;
use scoped_ttbr0_core::{
    AddressScopeModeV1, ScopeAddressSnapshotV1, classify_current_address_scope_v1,
    retained_address_scope_is_current_v1, switched_scope_register_is_held_v1,
};

const CONTEXT_GENERATION_FREE: u8 = 0;
const CONTEXT_GENERATION_RESERVED: u8 = 1;
const CONTEXT_GENERATION_ACTIVE: u8 = 2;

/// Sticky per-core poison for a scoped TTBR0 transition whose exact raw
/// architectural identity was lost. Once set, no later scoped transition may
/// reinterpret the same physical root (for example under another ASID) as a
/// successful restore boundary.
static SCOPED_TTBR0_TRANSITION_FAILED_V1: [AtomicBool; crate::arch::aarch64::cpu::MAX_CORE] =
    [const { AtomicBool::new(false) }; crate::arch::aarch64::cpu::MAX_CORE];
#[repr(C)]
pub struct TrapFrame {
    regs: [u64; 32], // x0..x30 + dummy
}

impl TrapFrame {
    #[inline(always)]
    pub(crate) fn regs(&self) -> &[u64; 32] {
        &self.regs
    }

    #[inline(always)]
    pub(crate) fn set_regs(&mut self, regs: &[u64; 32]) {
        self.regs.copy_from_slice(regs);
    }

    #[inline(always)]
    pub(crate) fn x(&self, idx: usize) -> u64 {
        self.regs[idx]
    }

    #[inline(always)]
    pub(crate) fn set_x(&mut self, idx: usize, v: u64) {
        self.regs[idx] = v;
    }
}

#[derive(Clone, Copy)]
struct UserContext {
    /// Full generation-tagged PID that owns this slot snapshot. `pid_index`
    /// alone is insufficient because delayed cleanup from an old generation
    /// may arrive after ProcTable has reused the slot.
    owner_pid: u32,
    regs: [u64; 32],
    sp_el0: u64,
    elr_el1: u64,
    spsr_el1: u64,
    tpidr_el0: u64,
    fp_regs: [u128; 32],
    fpcr: u64,
    fpsr: u64,
    valid: bool,
    generation_phase: u8,
}

impl UserContext {
    const fn empty() -> Self {
        Self {
            owner_pid: 0,
            regs: [0; 32],
            sp_el0: 0,
            elr_el1: 0,
            spsr_el1: 0,
            tpidr_el0: 0,
            fp_regs: [0; 32],
            fpcr: 0,
            fpsr: 0,
            valid: false,
            generation_phase: CONTEXT_GENERATION_FREE,
        }
    }

    #[inline]
    const fn is_valid_for(&self, pid: u32) -> bool {
        pid != 0
            && self.valid
            && self.owner_pid == pid
            && self.generation_phase == CONTEXT_GENERATION_ACTIVE
    }

    /// Revalidate the allocation-time owner. Context validity is deliberately
    /// independent: an invalid snapshot still reserves the slot against a
    /// delayed save from an older PID generation.
    #[inline]
    fn bind_exact(&mut self, pid: u32) -> bool {
        pid != 0 && self.owner_pid == pid
    }

    /// Delayed cleanup may invalidate only the exact generation it names.
    #[inline]
    fn invalidate_exact(&mut self, pid: u32) -> bool {
        if !self.is_valid_for(pid) {
            return false;
        }
        self.valid = false;
        true
    }

    #[inline]
    fn claim_generation(&mut self, pid: u32) -> bool {
        if pid == 0 || self.owner_pid != 0 || self.generation_phase != CONTEXT_GENERATION_FREE {
            return false;
        }
        *self = Self::empty();
        self.owner_pid = pid;
        self.generation_phase = CONTEXT_GENERATION_RESERVED;
        true
    }

    #[inline]
    fn publish_generation(&mut self, pid: u32) -> bool {
        if pid == 0 || self.owner_pid != pid || self.generation_phase != CONTEXT_GENERATION_RESERVED
        {
            return false;
        }
        self.generation_phase = CONTEXT_GENERATION_ACTIVE;
        true
    }

    #[inline]
    fn rollback_generation_claim(&mut self, pid: u32) -> bool {
        if pid == 0
            || self.owner_pid != pid
            || !matches!(
                self.generation_phase,
                CONTEXT_GENERATION_RESERVED | CONTEXT_GENERATION_ACTIVE
            )
            || crate::sched::arch::pid_state_generation_is_published_exact(pid)
        {
            return false;
        }
        *self = Self::empty();
        true
    }

    #[inline]
    #[cfg(test)]
    fn release_generation(&mut self, pid: u32) -> bool {
        if pid == 0 || self.owner_pid != pid || self.generation_phase != CONTEXT_GENERATION_ACTIVE {
            return false;
        }
        *self = Self::empty();
        true
    }

    #[inline]
    fn set_x0_exact(&mut self, pid: u32, value: u64) -> bool {
        if !self.is_valid_for(pid) {
            return false;
        }
        self.regs[0] = value;
        true
    }
}

const EMPTY_USER_CTX: UserContext = UserContext::empty();
static USER_CONTEXTS: Mutex<[UserContext; crate::proc::MAX_ENVS]> =
    Mutex::new([EMPTY_USER_CTX; crate::proc::MAX_ENVS]);
static USER_CONTEXT_REVISIONS: super::context_snapshot_core::ContextSnapshotRevisionLedgerV1<
    { crate::proc::MAX_ENVS },
> = super::context_snapshot_core::ContextSnapshotRevisionLedgerV1::new();

fn begin_user_context_write(
    expected_pid: u32,
    next_pid: u32,
) -> Option<
    super::context_snapshot_core::ContextSnapshotRevisionWriterV1<
        'static,
        { crate::proc::MAX_ENVS },
    >,
> {
    let identity_pid = if expected_pid == 0 {
        next_pid
    } else {
        expected_pid
    };
    if identity_pid == 0 {
        return None;
    }
    USER_CONTEXT_REVISIONS
        .begin_write(crate::proc::pid_index(identity_pid), expected_pid, next_pid)
        .ok()
}

// exception.rs の EL0 trap save layout と合わせる:
// [0x000..0x0ff] x0..x30(+dummy), [0x100..0x2ff] q0..q31, [0x300..0x30f] fpcr/fpsr
const TF_FP_REGS_OFFSET: usize = 256;
const TF_FP_REGS_BYTES: usize = 32 * 16;
const TF_FPCR_OFFSET: usize = 768;
const TF_FPSR_OFFSET: usize = 776;

#[inline(always)]
fn user_spsr_default() -> u64 {
    // EL0t + DAIF mask (D/A/F masked; I unmasked) to match enter_user_mode.
    0b1101 << 6
}

fn save_user_context(pid: u32, tf: &TrapFrame) -> bool {
    let Some(generation_operation) = crate::sched::config::begin_runtime_generation_operation(pid)
    else {
        return false;
    };
    match crate::sched::waitset::local_registered_return_revision(pid) {
        Ok(Some(baseline)) => {
            // The migrated start point saved this entire syscall before making
            // its pending request visible. A concurrent callback may already
            // have replaced saved_x0; never overwrite it with the stale frame.
            capture_user_context_revision(pid).is_some_and(|(context, revision)| {
                context.is_valid_for(pid) && revision >= baseline
            })
        }
        Ok(None) => save_user_context_guarded(pid, tf, &generation_operation),
        Err(_) => false,
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Generic local saved-context owner. The caller invokes this before publishing
/// any pending request; protocol state remains in the compat start point. The
/// typed refusal keeps pre-effect contention distinct from invariant failure.
pub(crate) fn prepare_local_registered_syscall_context(
    pid: u32,
    tf: &TrapFrame,
) -> Result<u64, crate::sched::waitset::BlockedReturnProbeErrorV1> {
    crate::sched::waitset::prepare_local_registered_return(pid, || {
        let operation = crate::sched::config::begin_runtime_generation_operation(pid)?;
        if !save_user_context_guarded(pid, tf, &operation) {
            return None;
        }
        capture_user_context_revision(pid).map(|(_, revision)| revision)
    })
}

/// The state the running thread trapped with: its trap frame and its EL0
/// system registers.
fn copy_running_state(tf: &TrapFrame, ctx: &mut UserContext) {
    ctx.regs.copy_from_slice(tf.regs());
    unsafe {
        asm!(
            "mrs {sp}, sp_el0",
            "mrs {pc}, elr_el1",
            "mrs {psr}, spsr_el1",
            "mrs {tp}, tpidr_el0",
            sp = out(reg) ctx.sp_el0,
            pc = out(reg) ctx.elr_el1,
            psr = out(reg) ctx.spsr_el1,
            tp = out(reg) ctx.tpidr_el0,
            options(nostack, preserves_flags)
        );
    }
    copy_fp_state_from_trapframe(tf, ctx);
}

/// That state again, for the ordinary return of the thread that runs now.
#[cfg(any(test, kagiroi_linux_personality_active))]
fn enter_saved_state(context: &UserContext, tf: &mut TrapFrame) {
    tf.set_regs(&context.regs);
    unsafe {
        asm!(
            "msr sp_el0, {sp}",
            "msr elr_el1, {pc}",
            "msr spsr_el1, {psr}",
            "msr tpidr_el0, {tp}",
            sp = in(reg) context.sp_el0,
            pc = in(reg) context.elr_el1,
            psr = in(reg) context.spsr_el1,
            tp = in(reg) context.tpidr_el0,
            options(nostack, preserves_flags)
        );
    }
    stage_fp_state_to_trapframe(tf, context);
}

/// The state one thread trapped with, for another to go on in
/// (`crate::proc::succession`). It is nobody's saved context: the thread
/// that enters it does so in its own trap.
#[cfg(kagiroi_linux_personality_active)]
pub(crate) struct CarriedFrame(UserContext);

#[cfg(kagiroi_linux_personality_active)]
impl CarriedFrame {
    pub(crate) fn of(tf: &TrapFrame) -> Self {
        let mut context = UserContext::empty();
        copy_running_state(tf, &mut context);
        Self(context)
    }

    pub(crate) fn enter(&self, tf: &mut TrapFrame) {
        enter_saved_state(&self.0, tf);
    }
}

fn save_user_context_guarded(
    pid: u32,
    tf: &TrapFrame,
    _generation_operation: &crate::sched::config::RuntimeGenerationOperationGuardV1,
) -> bool {
    if !context_generation_is_published_exact(pid) {
        return false;
    }
    let idx = crate::proc::pid_index(pid);
    let mut ctxs = USER_CONTEXTS.lock();
    let Some(revision_writer) = begin_user_context_write(pid, pid) else {
        return false;
    };
    let mut ctx = ctxs[idx];
    if !ctx.bind_exact(pid) {
        return false;
    }
    copy_running_state(tf, &mut ctx);
    ctx.valid = true;
    ctxs[idx] = ctx;
    revision_writer.commit();
    true
}

fn load_user_context_guarded(
    pid: u32,
    _generation_operation: &crate::sched::config::RuntimeGenerationOperationGuardV1,
) -> Option<UserContext> {
    if !context_generation_is_published_exact(pid) {
        return None;
    }
    let idx = crate::proc::pid_index(pid);
    {
        let ctxs = USER_CONTEXTS.lock();
        let ctx = ctxs[idx];
        if ctx.is_valid_for(pid) {
            return Some(ctx);
        }
        if ctx.valid {
            return None;
        }
    }

    let entry = {
        let tbl = crate::proc::PROC_TABLE.lock();
        tbl.get_opt(pid)
    }?;
    if entry.entry == 0 || entry.stack == 0 {
        return None;
    }

    let mut ctx = UserContext::empty();
    ctx.owner_pid = pid;
    ctx.generation_phase = CONTEXT_GENERATION_ACTIVE;
    ctx.valid = true;
    ctx.elr_el1 = entry.entry;
    ctx.sp_el0 = entry.stack;
    ctx.spsr_el1 = user_spsr_default();
    // New EL0 contexts start with argument registers cleared.
    // Boot info is discoverable via fixed BOOTINFO_UVA mapping.
    ctx.regs[0] = 0;
    ctx.regs[1] = 0;
    ctx.tpidr_el0 = 0;
    ctx.fp_regs = [0; 32];
    ctx.fpcr = 0;
    ctx.fpsr = 0;

    let mut ctxs = USER_CONTEXTS.lock();
    if ctxs[idx].is_valid_for(pid) {
        return Some(ctxs[idx]);
    }
    if ctxs[idx].valid || !ctxs[idx].bind_exact(pid) {
        return None;
    }
    let revision_writer = begin_user_context_write(pid, pid)?;
    ctxs[idx] = ctx;
    revision_writer.commit();
    Some(ctx)
}

#[allow(
    dead_code,
    reason = "replacement context receipt is staged before TerminalCommitArmed connection"
)]
fn capture_user_context_revision(pid: u32) -> Option<(UserContext, u64)> {
    let generation_operation = crate::sched::config::begin_runtime_generation_operation(pid)?;
    let _ = load_user_context_guarded(pid, &generation_operation)?;
    // Mutex first is the no-loss rule: every writer takes this same mutex
    // before claiming the revision writer bit. The short reader pin can
    // therefore never make a runtime writer return Busy; it only seals this
    // copy and is released before the mutex.
    let contexts = USER_CONTEXTS.lock();
    let pin = USER_CONTEXT_REVISIONS
        .pin_exact(crate::proc::pid_index(pid), pid)
        .ok()?;
    let context = contexts.get(crate::proc::pid_index(pid)).copied()?;
    if !context.is_valid_for(pid) || !pin.revalidate() {
        return None;
    }
    let revision = pin.revision();
    drop(pin);
    drop(contexts);
    Some((context, revision))
}

type DirectDispatchContextPinV1 =
    super::context_snapshot_core::ContextSnapshotRevisionPinV1<'static, { crate::proc::MAX_ENVS }>;

fn capture_user_context_pinned(pid: u32) -> Option<(UserContext, DirectDispatchContextPinV1)> {
    let generation_operation = crate::sched::config::begin_runtime_generation_operation(pid)?;
    let _ = load_user_context_guarded(pid, &generation_operation)?;
    let contexts = USER_CONTEXTS.lock();
    let pin = USER_CONTEXT_REVISIONS
        .pin_exact(crate::proc::pid_index(pid), pid)
        .ok()?;
    let context = contexts.get(crate::proc::pid_index(pid)).copied()?;
    if !context.is_valid_for(pid) || !pin.revalidate() {
        return None;
    }
    drop(contexts);
    Some((context, pin))
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// A caller's own image swap (DESIGN-EXEC-1210), before its selector: the
/// trapped frame becomes the PID's saved context, so the context domain
/// replaces the exact running state. A thread owed a registered return is
/// never saved over.
pub(crate) fn save_own_swap_context(pid: u32, tf: &TrapFrame) -> bool {
    let Some(operation) = crate::sched::config::begin_runtime_generation_operation(pid) else {
        return false;
    };
    matches!(
        crate::sched::waitset::local_registered_return_revision(pid),
        Ok(None)
    ) && save_user_context_guarded(pid, tf, &operation)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// After a committed own swap: the new image's context (its entry, its
/// stack, every other register zero) into this trap frame and the EL0
/// system registers, so the ordinary return enters the new image.
pub(crate) fn load_own_swapped_context(pid: u32, tf: &mut TrapFrame) -> bool {
    let Some((context, pin)) = capture_user_context_pinned(pid) else {
        return false;
    };
    if !context.is_valid_for(pid) || context.spsr_el1 & 0xf != 0 || !pin.revalidate() {
        return false;
    }
    enter_saved_state(&context, tf);
    drop(pin);
    true
}

fn invalidate_user_context(pid: u32) {
    let Some(_generation_operation) = crate::sched::config::begin_runtime_generation_operation(pid)
    else {
        return;
    };
    let idx = crate::proc::pid_index(pid);
    let mut ctxs = USER_CONTEXTS.lock();
    let Some(revision_writer) = begin_user_context_write(pid, pid) else {
        return;
    };
    if ctxs[idx].invalidate_exact(pid) {
        revision_writer.commit();
    }
}

/// Why a blocked system call's result was not written to its saved context.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum SavedResultRefusalV1 {
    /// The PID has no runtime generation to admit.
    NotAdmitted,
    /// The context slot is not this PID's published generation.
    NotPublished,
    /// Another core holds the context: a writer, or the reader pin a dispatch
    /// attempt keeps after it has released the context mutex.
    ContextHeld,
    /// The slot holds no valid saved frame for this PID.
    ContextInvalid,
}

/// The write itself, for a PID whose published context is already admitted.
fn write_saved_x0_admitted(pid: u32, val: u64) -> Result<(), SavedResultRefusalV1> {
    let idx = crate::proc::pid_index(pid);
    let mut ctxs = USER_CONTEXTS.lock();
    let Some(revision_writer) = begin_user_context_write(pid, pid) else {
        return Err(SavedResultRefusalV1::ContextHeld);
    };
    let mut ctx = ctxs[idx];
    if !ctx.set_x0_exact(pid, val) {
        return Err(SavedResultRefusalV1::ContextInvalid);
    }
    ctxs[idx] = ctx;
    revision_writer.commit();
    Ok(())
}

/// Write a blocked system call's result. A refusal wrote nothing: the caller
/// must leave its wait as it was and complete it on a later attempt. A wait
/// completed without its result returns the call's first argument instead.
pub(crate) fn try_set_saved_x0(pid: u32, val: u64) -> Result<(), SavedResultRefusalV1> {
    let Some(_generation_operation) = crate::sched::config::begin_runtime_generation_operation(pid)
    else {
        return Err(SavedResultRefusalV1::NotAdmitted);
    };
    if !context_generation_is_published_exact(pid) {
        return Err(SavedResultRefusalV1::NotPublished);
    }
    write_saved_x0_admitted(pid, val)
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Fallible saved-result preparation for an exact still-owned syscall. Keep
/// the actual payload mutex/revision writer and old address/generation pins;
/// a busy writer must leave the callback and its wait completely unchanged.
#[must_use = "commit before clearing the owned wait, or Drop without effects"]
pub(crate) struct PreparedAarchSavedSyscallResultV1 {
    contexts: MutexGuard<'static, [UserContext; crate::proc::MAX_ENVS]>,
    result: Option<
        super::context_snapshot_core::PreparedSavedRegisterResultV1<
            'static,
            { crate::proc::MAX_ENVS },
        >,
    >,
    pid: u32,
    value: u64,
    _address_pin: crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
    _operation: crate::sched::config::RuntimeGenerationOperationGuardV1,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// `root_generation` is the root generation observed when the wait was
/// registered: a published generation admission must still carry that exact
/// generation, and a process outside every generation cohort (a dynamically
/// spawned Linux process) must still be verified uncohorted under the pin.
pub(crate) fn prepare_saved_syscall_result_exact(
    identity: crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1,
    root_generation: crate::proc::execution_address_identity::PinnedProcRootGenerationV1,
    incarnation: u64,
    value: u64,
    completion: &crate::sched::waitset::RegisteredWaitCompletionViewV1,
) -> Option<PreparedAarchSavedSyscallResultV1> {
    let pid = identity.pid;
    let operation = crate::sched::config::begin_runtime_generation_operation(pid)?;
    let address_pin =
        crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(
            identity,
        )?;
    let generation_exact = match root_generation {
        crate::proc::execution_address_identity::PinnedProcRootGenerationV1::PublishedAtAcquisition(
            root_generation,
        ) => {
            crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_root(
                pid,
                identity.root,
            )
            .is_some_and(|generation| {
                root_generation != 0 && generation.identity().root_generation() == root_generation
            })
        }
        crate::proc::execution_address_identity::PinnedProcRootGenerationV1::VerifiedUncohorted => {
            address_pin.root_generation_for_scope_exact()
                == Ok(crate::proc::execution_address_identity::PinnedProcRootGenerationV1::VerifiedUncohorted)
        }
    };
    if !generation_exact
        || incarnation == 0
        || crate::memory::mapping_lease::execution_address_identity_for_pid(pid)
            != Some((identity.root, incarnation))
        || !crate::sched::arch::pid_state_generation_is_published_exact(pid)
        || !address_pin.revalidate()
    {
        return None;
    }
    // In-place completion leaves this marker to the final local return gate;
    // a dispatched request has already transferred it to zero. Neither form
    // is cleared here or reconstructed from a raw PID.
    let local_revision = completion.local_return_revision(pid).ok()?;
    if local_revision.is_some() && crate::proc::current_pid() != Some(pid) {
        return None;
    }
    let contexts = USER_CONTEXTS.try_lock()?;
    let context = contexts.get(crate::proc::pid_index(pid))?;
    let writer = begin_user_context_write(pid, pid)?;
    let result = super::context_snapshot_core::PreparedSavedRegisterResultV1::prepare(
        writer,
        pid,
        context.owner_pid,
        context.is_valid_for(pid),
        context.spsr_el1,
        local_revision,
    )?;
    Some(PreparedAarchSavedSyscallResultV1 {
        contexts,
        result: Some(result),
        pid,
        value,
        _address_pin: address_pin,
        _operation: operation,
    })
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl PreparedAarchSavedSyscallResultV1 {
    pub(crate) fn commit_infallible(mut self) {
        let result = self
            .result
            .take()
            .unwrap_or_else(|| context_terminal_fail_stop());
        result.commit(
            &mut self.contexts[crate::proc::pid_index(self.pid)].regs,
            self.value,
        );
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for PreparedAarchSavedSyscallResultV1 {
    fn drop(&mut self) {
        // Abort releases the revision writer while the unchanged payload is
        // still mutex-protected. Success has already consumed that writer.
        drop(self.result.take());
    }
}

/// Reserve a context slot for one exact process generation before that PID is
/// externally runnable. This is the sole `owner_pid: 0 -> pid` transition.
pub(crate) fn claim_context_generation(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let idx = crate::proc::pid_index(pid);
    let mut ctxs = USER_CONTEXTS.lock();
    let Some(revision_writer) = begin_user_context_write(0, pid) else {
        return false;
    };
    let changed = ctxs
        .get_mut(idx)
        .is_some_and(|context| context.claim_generation(pid));
    if changed {
        revision_writer.commit();
    }
    changed
}

pub(crate) fn publish_context_generation(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let idx = crate::proc::pid_index(pid);
    let mut ctxs = USER_CONTEXTS.lock();
    let Some(revision_writer) = begin_user_context_write(pid, pid) else {
        return false;
    };
    let changed = ctxs
        .get_mut(idx)
        .is_some_and(|context| context.publish_generation(pid));
    if changed {
        revision_writer.commit();
    }
    changed
}

pub(crate) fn rollback_context_generation_claim(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let idx = crate::proc::pid_index(pid);
    let mut ctxs = USER_CONTEXTS.lock();
    let Some(revision_writer) = begin_user_context_write(pid, 0) else {
        return false;
    };
    let changed = ctxs
        .get_mut(idx)
        .is_some_and(|context| context.rollback_generation_claim(pid));
    if changed {
        revision_writer.commit();
    }
    changed
}

pub(crate) fn context_generation_is_exact(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let idx = crate::proc::pid_index(pid);
    USER_CONTEXTS
        .lock()
        .get(idx)
        .is_some_and(|context| context.owner_pid == pid)
}

pub(crate) fn context_generation_is_locally_published_exact(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let idx = crate::proc::pid_index(pid);
    USER_CONTEXTS.lock().get(idx).is_some_and(|context| {
        context.owner_pid == pid && context.generation_phase == CONTEXT_GENERATION_ACTIVE
    })
}

pub(crate) fn context_generation_is_published_exact(pid: u32) -> bool {
    context_generation_is_locally_published_exact(pid)
        && crate::sched::arch::pid_state_generation_is_published_exact(pid)
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum AarchContextGenerationCohortPhaseV1 {
    Claimed,
    HiddenResident,
    VisibleRetained,
    /// This temporary owner may roll back without changing the live shared PID.
    SharedMember,
}

/// Move-only context-slot custody bound to the common generation selector.
///
/// Context ACTIVE is staged while scheduler publication remains cohort-hidden;
/// after the selector CAS the only transition is this owner's local phase.
#[must_use = "cohort context custody must be retained, rolled back, or retired"]
pub(crate) struct AarchContextGenerationCohortCustodyV1 {
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
    phase: AarchContextGenerationCohortPhaseV1,
    armed: bool,
    _not_sync: core::marker::PhantomData<core::cell::Cell<()>>,
}

impl AarchContextGenerationCohortCustodyV1 {
    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn from_shared_member(
        binding: &crate::proc::unpublished_generation::SharedMemberImageBindingV1<'_>,
    ) -> Self {
        Self {
            identity: binding.previous(),
            phase: AarchContextGenerationCohortPhaseV1::SharedMember,
            armed: true,
            _not_sync: core::marker::PhantomData,
        }
    }

    #[cfg_attr(
        not(test),
        allow(
            dead_code,
            reason = "Phase 5 retains exact AArch context cohort identity access before the atomic Phase 6 aggregate custody origin"
        )
    )]
    pub(crate) const fn identity(
        &self,
    ) -> crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1 {
        self.identity
    }

    pub(crate) fn finish_hidden_staging_infallible(mut self) -> Self {
        if !self.armed
            || self.phase != AarchContextGenerationCohortPhaseV1::Claimed
            || !publish_context_generation(self.identity.full_pid())
        {
            core::mem::forget(self);
            context_terminal_fail_stop();
        }
        self.phase = AarchContextGenerationCohortPhaseV1::HiddenResident;
        self
    }

    pub(crate) fn enter_visible_retained_ownership_infallible(&mut self) {
        if !self.armed
            || self.phase != AarchContextGenerationCohortPhaseV1::HiddenResident
            || !context_generation_is_published_exact(self.identity.full_pid())
            || crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_root(
                    self.identity.full_pid(),
                    self.identity.root(),
                )
                .is_none_or(|admission| admission.identity() != self.identity)
        {
            context_terminal_fail_stop();
        }
        self.phase = AarchContextGenerationCohortPhaseV1::VisibleRetained;
    }

    pub(crate) fn finish_after_terminal_infallible(mut self) {
        let index = crate::proc::pid_index(self.identity.full_pid());
        let terminal = USER_CONTEXTS.lock().get(index).is_some_and(|context| {
            context.owner_pid == 0 && context.generation_phase == CONTEXT_GENERATION_FREE
        });
        if !self.armed
            || self.phase != AarchContextGenerationCohortPhaseV1::VisibleRetained
            || !terminal
        {
            core::mem::forget(self);
            context_terminal_fail_stop();
        }
        self.armed = false;
    }

    fn rollback_hidden_in_place(&mut self) {
        if !self.armed || self.phase == AarchContextGenerationCohortPhaseV1::SharedMember {
            return;
        }
        if self.phase == AarchContextGenerationCohortPhaseV1::VisibleRetained
            || crate::proc::unpublished_generation::
                published_execution_generation_admission_for_pid_root(
                    self.identity.full_pid(),
                    self.identity.root(),
                )
                .is_some()
            || !rollback_context_generation_claim(self.identity.full_pid())
        {
            self.armed = false;
            context_terminal_fail_stop();
        }
        self.armed = false;
    }
}

impl Drop for AarchContextGenerationCohortCustodyV1 {
    fn drop(&mut self) {
        self.rollback_hidden_in_place();
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
include!("context_image_replacement.rs");

pub(crate) fn bind_context_generation_cohort_exact(
    identity: crate::proc::unpublished_generation::UnpublishedGenerationIdentityV1,
) -> Option<AarchContextGenerationCohortCustodyV1> {
    let pid = identity.full_pid();
    let index = crate::proc::pid_index(pid);
    let claimed = USER_CONTEXTS.lock().get(index).is_some_and(|context| {
        context.owner_pid == pid && context.generation_phase == CONTEXT_GENERATION_RESERVED
    });
    claimed.then_some(AarchContextGenerationCohortCustodyV1 {
        identity,
        phase: AarchContextGenerationCohortPhaseV1::Claimed,
        armed: true,
        _not_sync: core::marker::PhantomData,
    })
}

/// Release only the exact allocation-time context owner. Delayed cleanup from
/// an older PID generation cannot clear a replacement generation.
#[cfg(test)]
pub(crate) fn release_context_generation(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let idx = crate::proc::pid_index(pid);
    let mut ctxs = USER_CONTEXTS.lock();
    let Some(revision_writer) = begin_user_context_write(pid, 0) else {
        return false;
    };
    let changed = ctxs
        .get_mut(idx)
        .is_some_and(|context| context.release_generation(pid));
    if changed {
        revision_writer.commit();
    }
    changed
}

type ContextTerminalRevisionWriterV1 =
    super::context_snapshot_core::ContextSnapshotRevisionWriterV1<
        'static,
        { crate::proc::MAX_ENVS },
    >;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(
    dead_code,
    reason = "TerminalCommitArmed compositor integration follows this ownership slice"
)]
pub(crate) enum ContextGroupTerminalSealErrorV1 {
    GenerationNotTerminalDrained {
        pid: u32,
    },
    WrongOwner {
        pid: u32,
        observed_pid: u32,
        observed_phase: u8,
    },
    RevisionConflict {
        pid: u32,
    },
}

/// Reversible exact-generation context seal. The scheduler/config terminal
/// gate drains runtime users before this owner takes the context mutex and one
/// `pid -> 0` revision writer per exact member without heap allocation.
#[allow(
    dead_code,
    reason = "TerminalCommitArmed compositor integration follows this ownership slice"
)]
pub(crate) struct ContextGroupTerminalSealV1<const CAPACITY: usize> {
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    writers: [Option<ContextTerminalRevisionWriterV1>; CAPACITY],
    contexts: Option<MutexGuard<'static, [UserContext; crate::proc::MAX_ENVS]>>,
    active: bool,
}

#[allow(
    dead_code,
    reason = "TerminalCommitArmed compositor integration follows this ownership slice"
)]
impl<const CAPACITY: usize> ContextGroupTerminalSealV1<CAPACITY> {
    pub(crate) fn abort(mut self) {
        self.abort_inner();
    }

    fn abort_inner(&mut self) {
        if !self.active {
            return;
        }
        drop_context_terminal_writers_reverse(&mut self.writers, self.members.len());
        self.active = false;
    }

    pub(crate) fn arm_terminal_commit(
        self,
    ) -> Result<ContextGroupTerminalCommitArmedV1<CAPACITY>, (ContextGroupTerminalSealErrorV1, Self)>
    {
        self.arm_terminal_commit_with(|pid| {
            crate::sched::config::runtime_generation_terminal_is_drained(pid)
        })
    }

    fn arm_terminal_commit_with(
        mut self,
        mut generation_is_terminal: impl FnMut(u32) -> bool,
    ) -> Result<ContextGroupTerminalCommitArmedV1<CAPACITY>, (ContextGroupTerminalSealErrorV1, Self)>
    {
        let contexts = self
            .contexts
            .as_ref()
            .unwrap_or_else(|| context_terminal_fail_stop());
        if let Err(error) =
            validate_context_terminal_members(&self.members, contexts, &mut generation_is_terminal)
        {
            return Err((error, self));
        }
        for (cursor, pid) in self.members.as_slice().iter().copied().enumerate() {
            let writer_is_exact = self.writers[cursor]
                .as_ref()
                .is_some_and(|writer| writer.expected_pid() == pid && writer.next_pid() == 0);
            if !writer_is_exact {
                return Err((
                    ContextGroupTerminalSealErrorV1::RevisionConflict { pid },
                    self,
                ));
            }
        }
        let writers = core::mem::replace(&mut self.writers, [const { None }; CAPACITY]);
        let contexts = self
            .contexts
            .take()
            .unwrap_or_else(|| context_terminal_fail_stop());
        self.active = false;
        Ok(ContextGroupTerminalCommitArmedV1 {
            members: self.members,
            writers,
            contexts,
            active: true,
        })
    }
}

impl<const CAPACITY: usize> Drop for ContextGroupTerminalSealV1<CAPACITY> {
    fn drop(&mut self) {
        self.abort_inner();
    }
}

#[allow(
    dead_code,
    reason = "TerminalCommitArmed compositor integration follows this ownership slice"
)]
pub(crate) struct ContextGroupTerminalCommitArmedV1<const CAPACITY: usize> {
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    writers: [Option<ContextTerminalRevisionWriterV1>; CAPACITY],
    contexts: MutexGuard<'static, [UserContext; crate::proc::MAX_ENVS]>,
    active: bool,
}

#[allow(
    dead_code,
    reason = "TerminalCommitArmed compositor integration follows this ownership slice"
)]
impl<const CAPACITY: usize> ContextGroupTerminalCommitArmedV1<CAPACITY> {
    pub(crate) fn exact_members(
        &self,
    ) -> &crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY> {
        &self.members
    }

    pub(crate) fn abort(mut self) {
        self.abort_inner();
    }

    fn abort_inner(&mut self) {
        if !self.active {
            return;
        }
        drop_context_terminal_writers_reverse(&mut self.writers, self.members.len());
        self.active = false;
    }

    fn clear_and_publish_infallible(&mut self) {
        let members = self.members.as_slice();
        let mut cursor = 0;
        while cursor < members.len() {
            self.contexts[crate::proc::pid_index(members[cursor])] = UserContext::empty();
            cursor += 1;
        }
        cursor = 0;
        while cursor < members.len() {
            // SAFETY: `arm_terminal_commit_with` rejected every missing or
            // inexact writer before the one-way frontier. No writer can be
            // removed while this armed owner has exclusive array custody.
            let writer = unsafe { self.writers[cursor].take().unwrap_unchecked() };
            writer.commit();
            cursor += 1;
        }
        self.active = false;
    }

    /// Compatibility for the current returning per-PID release compositor.
    /// The lock is released on this still-reversible stack after exact clear.
    pub(crate) fn commit_for_reversible_release(mut self) {
        self.clear_and_publish_infallible();
    }
}

impl<const CAPACITY: usize> Drop for ContextGroupTerminalCommitArmedV1<CAPACITY> {
    fn drop(&mut self) {
        self.abort_inner();
    }
}

#[allow(
    dead_code,
    reason = "TerminalCommitArmed compositor integration follows this ownership slice"
)]
pub(crate) fn arm_context_group_terminal_seal<const CAPACITY: usize>(
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
) -> Result<ContextGroupTerminalSealV1<CAPACITY>, ContextGroupTerminalSealErrorV1> {
    prepare_context_group_terminal_seal_with(members, |pid| {
        crate::sched::config::runtime_generation_terminal_is_drained(pid)
    })
}

fn prepare_context_group_terminal_seal_with<const CAPACITY: usize>(
    members: crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    mut generation_is_terminal: impl FnMut(u32) -> bool,
) -> Result<ContextGroupTerminalSealV1<CAPACITY>, ContextGroupTerminalSealErrorV1> {
    for pid in members.as_slice() {
        if !generation_is_terminal(*pid) {
            return Err(
                ContextGroupTerminalSealErrorV1::GenerationNotTerminalDrained { pid: *pid },
            );
        }
    }
    let contexts = USER_CONTEXTS.lock();
    validate_context_terminal_members(&members, &contexts, &mut generation_is_terminal)?;
    let mut writers = [const { None }; CAPACITY];
    let mut armed = 0;
    while armed < members.len() {
        let pid = members.as_slice()[armed];
        let Some(writer) = begin_user_context_write(pid, 0) else {
            drop_context_terminal_writers_reverse(&mut writers, armed);
            return Err(ContextGroupTerminalSealErrorV1::RevisionConflict { pid });
        };
        writers[armed] = Some(writer);
        armed += 1;
    }
    Ok(ContextGroupTerminalSealV1 {
        members,
        writers,
        contexts: Some(contexts),
        active: true,
    })
}

fn validate_context_terminal_members<const CAPACITY: usize>(
    members: &crate::sched::execution_retirement_core::ExactPidSetV1<CAPACITY>,
    contexts: &[UserContext; crate::proc::MAX_ENVS],
    generation_is_terminal: &mut impl FnMut(u32) -> bool,
) -> Result<(), ContextGroupTerminalSealErrorV1> {
    for pid in members.as_slice() {
        if !generation_is_terminal(*pid) {
            return Err(
                ContextGroupTerminalSealErrorV1::GenerationNotTerminalDrained { pid: *pid },
            );
        }
        let context = &contexts[crate::proc::pid_index(*pid)];
        if context.owner_pid != *pid || context.generation_phase != CONTEXT_GENERATION_ACTIVE {
            return Err(ContextGroupTerminalSealErrorV1::WrongOwner {
                pid: *pid,
                observed_pid: context.owner_pid,
                observed_phase: context.generation_phase,
            });
        }
    }
    Ok(())
}

fn drop_context_terminal_writers_reverse<const CAPACITY: usize>(
    writers: &mut [Option<ContextTerminalRevisionWriterV1>; CAPACITY],
    armed: usize,
) {
    let mut cursor = armed;
    while cursor != 0 {
        cursor -= 1;
        drop(writers[cursor].take());
    }
}

#[track_caller]
fn context_terminal_fail_stop() -> ! {
    #[cfg(test)]
    panic!("context terminal committed owner dropped before replacement executor");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::ContextStopReason::Terminal,
        &[],
    );
}

/// A4.2 clone child seeded only from the parent's frame saved at capture
/// (`prepare_local_registered_syscall_context`). The parent's saved context
/// must still be at the captured revision, so neither live EL1 registers nor
/// any later write to the parked parent's context can reach the child.
#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn clone_from_captured_parent_context(
    parent_pid: u32,
    parent_context_revision: u64,
    published_child: &crate::proc::FreshProcAddressSpacePublishedOwnedV1,
    child_stack: Option<u64>,
    child_tls: Option<u64>,
) -> Result<(), isize> {
    use abi::errno::{EBUSY, EINVAL, EPERM};

    let child_pid = published_child.pid();
    if parent_pid == 0 || child_pid == 0 || parent_pid == child_pid || parent_context_revision == 0
    {
        return Err(-EINVAL);
    }
    if !published_child.revalidate_building() {
        return Err(-EPERM);
    }
    let (parent, revision) = capture_user_context_revision(parent_pid).ok_or(-EBUSY)?;
    if revision != parent_context_revision {
        return Err(-EBUSY);
    }
    let _child_generation_operation =
        crate::sched::config::begin_runtime_generation_operation(child_pid).ok_or(-EPERM)?;
    let mut child = UserContext::empty();
    child.owner_pid = child_pid;
    child.generation_phase = CONTEXT_GENERATION_ACTIVE;
    child.regs = parent.regs;
    child.sp_el0 = parent.sp_el0;
    child.elr_el1 = parent.elr_el1;
    child.spsr_el1 = parent.spsr_el1;
    child.tpidr_el0 = parent.tpidr_el0;
    child.fp_regs = parent.fp_regs;
    child.fpcr = parent.fpcr;
    child.fpsr = parent.fpsr;
    child.regs[0] = 0;
    if let Some(sp) = child_stack {
        child.sp_el0 = sp;
    }
    if let Some(tls) = child_tls {
        child.tpidr_el0 = tls;
    }
    child.valid = true;

    let idx = crate::proc::pid_index(child_pid);
    let mut ctxs = USER_CONTEXTS.lock();
    let revision_writer = begin_user_context_write(child_pid, child_pid).ok_or(-EPERM)?;
    if ctxs[idx].valid || !ctxs[idx].bind_exact(child_pid) {
        return Err(-EPERM);
    }
    ctxs[idx] = child;
    revision_writer.commit();
    drop(ctxs);
    if !published_child.revalidate_building() {
        return Err(-EPERM);
    }
    Ok(())
}

#[cfg(test)]
fn with_terminal_test_context<R>(pid: u32, operation: impl FnOnce(&mut UserContext) -> R) -> R {
    let mut contexts = USER_CONTEXTS.lock();
    operation(&mut contexts[crate::proc::pid_index(pid)])
}

/// Unpinned ProcTable snapshot. Only the pin-owning helpers in this module may
/// call this function.
fn user_tables_for_pid_unchecked(pid: u32) -> Option<UserPageTables> {
    let entry = { crate::proc::PROC_TABLE.lock().get_opt(pid) }?;
    if entry.cr3_phys == 0
        || entry.l2_low_phys == 0
        || entry.l2_userhi_phys == 0
        || entry.l2_userhi13_phys == 0
        || entry.l2_private_phys.contains(&0)
    {
        return None;
    }
    Some(UserPageTables {
        l0_phys: entry.cr3_phys,
        l2_low_phys: entry.l2_low_phys,
        l2_userhi_phys: entry.l2_userhi_phys,
        l2_userhi13_phys: entry.l2_userhi13_phys,
        l2_private_phys: entry.l2_private_phys,
    })
}

#[must_use = "the exact Proc address pin must cover every use of its table snapshot"]
pub(crate) struct PinnedUserPageTablesV1 {
    tables: UserPageTables,
    address_pin: Option<crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1>,
}

/// Move-only Proc identity custody paired with its validated page-table
/// snapshot. Raw table pointers derived from `context()` are valid only while
/// this owner is retained and revalidates successfully.
#[must_use = "the Proc address pin must cover every descriptor traversal and transaction"]
pub(crate) struct PinnedAddressSpaceMutationContextV1 {
    // Drop the scalar snapshot before releasing its address-identity pin.
    context: AddressSpaceMutationContext,
    address_pin: crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
}

impl PinnedAddressSpaceMutationContextV1 {
    fn from_pinned_tables(pinned_tables: PinnedUserPageTablesV1) -> Option<Self> {
        let tables = pinned_tables.tables();
        if !pinned_tables.revalidate() {
            return None;
        }
        let context = unsafe {
            AddressSpaceMutationContext::from_pinned_user_tables_snapshot_unchecked(tables)
        }?;
        if ttbr_base(tables.l0_phys) != ttbr_base(context.root_phys()) {
            return None;
        }
        // The validated context now retains these same table addresses.
        // Transfer the pin without carrying a second copy of the L2 array.
        let owner = Self {
            context,
            address_pin: pinned_tables.address_pin?,
        };
        owner.revalidate().then_some(owner)
    }

    pub(crate) const fn context(&self) -> &AddressSpaceMutationContext {
        &self.context
    }

    pub(crate) const fn root_phys(&self) -> u64 {
        self.context.root_phys()
    }

    pub(crate) fn pid(&self) -> u32 {
        self.address_pin.pid()
    }

    pub(crate) fn address_revision(&self) -> u64 {
        self.address_pin.address_revision()
    }

    pub(crate) fn revalidate(&self) -> bool {
        self.pid() != 0
            && ttbr_base(self.address_pin.root()) == ttbr_base(self.context.root_phys())
            && self.address_pin.revalidate()
    }
}

impl PinnedUserPageTablesV1 {
    /// Release the retained identity without an unchecked pin decrement on
    /// mismatch. The caller keeps the returned owner for quarantine.
    pub(crate) fn release_exact(mut self) -> Result<(), Self> {
        let Some(pin) = self.address_pin.take() else {
            return Err(self);
        };
        match pin.release_exact() {
            Ok(()) => Ok(()),
            Err(pin) => {
                self.address_pin = Some(pin);
                Err(self)
            }
        }
    }

    pub(super) const fn tables(&self) -> UserPageTables {
        self.tables
    }

    pub(crate) fn pid(&self) -> u32 {
        self.address_pin.as_ref().map_or(0, |pin| pin.pid())
    }

    pub(crate) fn address_revision(&self) -> u64 {
        self.address_pin
            .as_ref()
            .map_or(0, |pin| pin.address_revision())
    }

    pub(crate) fn revalidate(&self) -> bool {
        self.address_pin.as_ref().is_some_and(|pin| {
            pin.pid() != 0
                && ttbr_base(pin.root()) == ttbr_base(self.tables.l0_phys)
                && pin.revalidate()
        })
    }

    pub(crate) fn release_infallible(mut self) {
        drop(
            self.address_pin
                .take()
                .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop()),
        );
    }
}

pub(crate) fn user_tables_for_proc_identity_pin(
    address_pin: &crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
) -> Option<UserPageTables> {
    if address_pin.pid() == 0 || !address_pin.revalidate() {
        return None;
    }
    let tables = user_tables_for_pid_unchecked(address_pin.pid())?;
    if ttbr_base(tables.l0_phys) != ttbr_base(address_pin.root()) || !address_pin.revalidate() {
        return None;
    }
    Some(tables)
}

pub(crate) fn pin_user_page_tables_for_pid(pid: u32) -> Option<PinnedUserPageTablesV1> {
    let identity =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)?;
    let address_pin =
        crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(
            identity,
        )?;
    let tables = user_tables_for_proc_identity_pin(&address_pin)?;
    Some(PinnedUserPageTablesV1 {
        tables,
        address_pin: Some(address_pin),
    })
}

/// Freeze a target PID's page-table context after the caller has acquired the
/// lifecycle/mutation authority that keeps the snapshot alive.
///
/// # Safety
///
/// The caller must hold lifecycle authority for `expected_root` across this
/// call and every subsequent dereference or mutation through the returned
/// context.
pub(crate) unsafe fn mutation_context_for_pid_matching_root(
    pid: u32,
    expected_root: u64,
) -> Option<PinnedAddressSpaceMutationContextV1> {
    let pinned_tables = pin_user_page_tables_for_pid(pid)?;
    let tables = pinned_tables.tables();
    if ttbr_base(tables.l0_phys) != ttbr_base(expected_root) || !pinned_tables.revalidate() {
        return None;
    }
    // The constructor revalidates the transferred pin against the completed
    // context as its last operation.
    PinnedAddressSpaceMutationContextV1::from_pinned_tables(pinned_tables)
}

pub(crate) fn with_ttbr0_for_pid<F, R>(pid: u32, f: F) -> Result<R, isize>
where
    F: FnOnce() -> R,
{
    let installed = enter_ttbr0_for_pid(pid)?;
    let out = f();
    installed.restore_infallible();
    Ok(out)
}

#[must_use = "installed TTBR0 must be restored or explicitly retained after a current-PID switch"]
pub(crate) struct InstalledTtbr0ForPidV1 {
    pid: u32,
    ambient_current_pid: Option<u32>,
    origin_core: usize,
    installed_raw_ttbr0: u64,
    installed_address_revision: u64,
    mode: AddressScopeModeV1,
    /// The current PID's own exact value was already installed at entry, so
    /// neither entry nor restore had a register to change.
    register_held: bool,
    target_pinned_tables: Option<PinnedUserPageTablesV1>,
    predecessor: Option<ScopedTtbr0PredecessorCustodyV1>,
    finalized: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct ScopedTtbr0IdentityV1 {
    core: usize,
    pid: u32,
    raw_ttbr0: u64,
    address_revision: u64,
}

#[must_use = "the exact TTBR0 predecessor must survive install and restore/disarm"]
enum ScopedTtbr0PredecessorCustodyV1 {
    Proc {
        identity: ScopedTtbr0IdentityV1,
        pinned_tables: Option<PinnedUserPageTablesV1>,
    },
    PermanentParked {
        core: usize,
        raw_ttbr0: u64,
        root_generation: u64,
        custody: Option<PermanentParkedTtbr0CustodyV1>,
    },
}

fn scoped_pin_root_generation(pinned: &PinnedUserPageTablesV1) -> Result<Option<u64>, ()> {
    use crate::proc::execution_address_identity::PinnedProcRootGenerationV1;
    match pinned
        .address_pin
        .as_ref()
        .ok_or(())?
        .root_generation_for_scope_exact()?
    {
        PinnedProcRootGenerationV1::PublishedAtAcquisition(generation) => Ok(Some(generation)),
        PinnedProcRootGenerationV1::VerifiedUncohorted => Ok(None),
    }
}

fn scoped_address_snapshot(
    pinned: &PinnedUserPageTablesV1,
    raw_ttbr0: u64,
    mapping: Option<(u64, u64)>,
) -> Result<ScopeAddressSnapshotV1, ()> {
    Ok(ScopeAddressSnapshotV1 {
        core: crate::arch::aarch64::cpu::current_core_id(),
        pid: pinned.pid(),
        root: ttbr_base(pinned.tables().l0_phys),
        raw_ttbr0,
        address_revision: pinned.address_revision(),
        root_generation: scoped_pin_root_generation(pinned)?,
        mapping,
    })
}

impl ScopedTtbr0PredecessorCustodyV1 {
    fn capture(core: usize, ambient_pid: Option<u32>) -> Option<Self> {
        match ambient_pid {
            Some(pid) => {
                let raw_ttbr0 = unsafe { read_ttbr0() };
                let pinned_tables = pin_user_page_tables_for_pid(pid)?;
                let identity = ScopedTtbr0IdentityV1 {
                    core,
                    pid,
                    raw_ttbr0,
                    address_revision: pinned_tables.address_revision(),
                };
                if crate::arch::aarch64::cpu::current_core_id() != core
                    || crate::proc::current_pid() != Some(pid)
                    || unsafe { read_ttbr0() } != raw_ttbr0
                    || ttbr_base(raw_ttbr0) != ttbr_base(pinned_tables.tables().l0_phys)
                    || !pinned_tables.revalidate()
                    || !scoped_ttbr0_identity_matches_exact(identity, identity)
                {
                    return None;
                }
                Some(Self::Proc {
                    identity,
                    pinned_tables: Some(pinned_tables),
                })
            }
            None => {
                let custody = capture_permanent_parked_ttbr0_custody()?;
                let raw_ttbr0 = custody.raw_ttbr0();
                let root_generation = custody.root_generation();
                if custody.core() != core
                    || raw_ttbr0 == 0
                    || root_generation == 0
                    || unsafe { read_ttbr0() } != raw_ttbr0
                    || !custody.revalidate_custody()
                {
                    match custody.release_restored_exact() {
                        Ok(()) => {}
                        Err(custody) => {
                            core::mem::forget(custody);
                            poison_scoped_ttbr0_core(core);
                            crate::proc::proc_group_exit_preclaimed_fail_stop();
                        }
                    }
                    return None;
                }
                Some(Self::PermanentParked {
                    core,
                    raw_ttbr0,
                    root_generation,
                    custody: Some(custody),
                })
            }
        }
    }

    const fn core(&self) -> usize {
        match self {
            Self::Proc { identity, .. } => identity.core,
            Self::PermanentParked { core, .. } => *core,
        }
    }

    const fn raw_ttbr0(&self) -> u64 {
        match self {
            Self::Proc { identity, .. } => identity.raw_ttbr0,
            Self::PermanentParked { raw_ttbr0, .. } => *raw_ttbr0,
        }
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    const fn proc_identity(&self) -> Option<ScopedTtbr0IdentityV1> {
        match self {
            Self::Proc { identity, .. } => Some(*identity),
            Self::PermanentParked { .. } => None,
        }
    }

    fn revalidate_for_install(&self, ambient_pid: Option<u32>) -> bool {
        if crate::arch::aarch64::cpu::current_core_id() != self.core()
            || crate::proc::current_pid() != ambient_pid
            || unsafe { read_ttbr0() } != self.raw_ttbr0()
        {
            return false;
        }
        match self {
            Self::Proc {
                identity,
                pinned_tables,
            } => pinned_tables.as_ref().is_some_and(|pin| {
                ambient_pid == Some(identity.pid)
                    && pin.pid() == identity.pid
                    && pin.address_revision() == identity.address_revision
                    && ttbr_base(pin.tables().l0_phys) == ttbr_base(identity.raw_ttbr0)
                    && pin.revalidate()
            }),
            Self::PermanentParked {
                root_generation,
                custody,
                ..
            } => {
                ambient_pid.is_none()
                    && *root_generation != 0
                    && custody
                        .as_ref()
                        .is_some_and(PermanentParkedTtbr0CustodyV1::revalidate_custody)
            }
        }
    }

    fn revalidate_held(&self, ambient_pid: Option<u32>) -> bool {
        if crate::arch::aarch64::cpu::current_core_id() != self.core()
            || crate::proc::current_pid() != ambient_pid
        {
            return false;
        }
        match self {
            Self::Proc {
                identity,
                pinned_tables,
            } => pinned_tables.as_ref().is_some_and(|pin| {
                ambient_pid == Some(identity.pid)
                    && pin.pid() == identity.pid
                    && pin.address_revision() == identity.address_revision
                    && ttbr_base(pin.tables().l0_phys) == ttbr_base(identity.raw_ttbr0)
                    && pin.revalidate()
            }),
            Self::PermanentParked {
                root_generation,
                custody,
                ..
            } => {
                ambient_pid.is_none()
                    && *root_generation != 0
                    && custody
                        .as_ref()
                        .is_some_and(PermanentParkedTtbr0CustodyV1::revalidate_custody)
            }
        }
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn revalidate_proc_custody(&self) -> bool {
        match self {
            Self::Proc {
                identity,
                pinned_tables,
            } => pinned_tables.as_ref().is_some_and(|pin| {
                pin.pid() == identity.pid
                    && pin.address_revision() == identity.address_revision
                    && ttbr_base(pin.tables().l0_phys) == ttbr_base(identity.raw_ttbr0)
                    && pin.revalidate()
            }),
            Self::PermanentParked { .. } => false,
        }
    }

    fn release_after_exact_restore(mut self, ambient_pid: Option<u32>) -> Result<(), Self> {
        if !self.revalidate_held(ambient_pid) || unsafe { read_ttbr0() } != self.raw_ttbr0() {
            return Err(self);
        }
        let release_failed = match &mut self {
            Self::Proc { pinned_tables, .. } => {
                pinned_tables
                    .take()
                    .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop())
                    .release_infallible();
                false
            }
            Self::PermanentParked { custody, .. } => {
                let parked = custody
                    .take()
                    .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop());
                if let Err(parked) = parked.release_restored_exact() {
                    core::mem::forget(parked);
                    true
                } else {
                    false
                }
            }
        };
        if release_failed {
            return Err(self);
        }
        Ok(())
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    fn release_proc_without_restore(mut self) -> Result<(), Self> {
        if !self.revalidate_proc_custody() {
            return Err(self);
        }
        match &mut self {
            Self::Proc { pinned_tables, .. } => pinned_tables
                .take()
                .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop())
                .release_infallible(),
            Self::PermanentParked { .. } => crate::proc::proc_group_exit_preclaimed_fail_stop(),
        }
        Ok(())
    }

    fn forget_authority(mut self) {
        match &mut self {
            Self::Proc { pinned_tables, .. } => {
                if let Some(pin) = pinned_tables.take() {
                    core::mem::forget(pin);
                }
            }
            Self::PermanentParked { custody, .. } => {
                if let Some(custody) = custody.take() {
                    core::mem::forget(custody);
                }
            }
        }
    }
}

fn scoped_ttbr0_identity_matches_exact(
    expected: ScopedTtbr0IdentityV1,
    observed: ScopedTtbr0IdentityV1,
) -> bool {
    expected.core < crate::arch::aarch64::cpu::MAX_CORE
        && expected.pid != 0
        && expected.raw_ttbr0 != 0
        && expected.address_revision != 0
        && observed == expected
}

fn scoped_ttbr0_install_prewrite_is_valid(
    target_expected: ScopedTtbr0IdentityV1,
    target_observed: ScopedTtbr0IdentityV1,
    predecessor_custody_is_exact: bool,
    core_poisoned: bool,
) -> bool {
    !core_poisoned
        && predecessor_custody_is_exact
        && scoped_ttbr0_identity_matches_exact(target_expected, target_observed)
}

fn scoped_ttbr0_restore_prewrite_is_valid(
    expected: ScopedTtbr0IdentityV1,
    observed: ScopedTtbr0IdentityV1,
    core_poisoned: bool,
    ambient_pid_matches: bool,
    pin_revalidates: bool,
) -> bool {
    !core_poisoned
        && ambient_pid_matches
        && pin_revalidates
        && scoped_ttbr0_identity_matches_exact(expected, observed)
}

fn scoped_ttbr0_core_is_poisoned(core: usize) -> bool {
    core >= crate::arch::aarch64::cpu::MAX_CORE
        || SCOPED_TTBR0_TRANSITION_FAILED_V1[core].load(Ordering::Acquire)
}

fn poison_scoped_ttbr0_core(core: usize) {
    if core < crate::arch::aarch64::cpu::MAX_CORE {
        SCOPED_TTBR0_TRANSITION_FAILED_V1[core].store(true, Ordering::Release);
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
#[track_caller]
pub(crate) fn fail_stop_scoped_ttbr0_transition() -> ! {
    fail_stop_scoped_ttbr0_with_evidence(&[])
}

#[cfg(any(test, kagiroi_linux_personality_active))]
#[track_caller]
pub(crate) fn fail_stop_scoped_ttbr0_with_evidence<const N: usize>(
    held: &[abi::stop_record::HeldV1; N],
) -> ! {
    poison_scoped_ttbr0_core(crate::arch::aarch64::cpu::current_core_id());
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::ContextStopReason::ScopedTtbr0Transition,
        held,
    )
}

#[cfg(any(test, kagiroi_linux_personality_active))]
#[must_use = "successor TTBR0 receipt must be consumed by the displaced scoped installation"]
pub(crate) struct InstalledTtbr0SuccessorReceiptV1 {
    identity: ScopedTtbr0IdentityV1,
    pinned_tables: Option<PinnedUserPageTablesV1>,
    finalized: bool,
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl InstalledTtbr0SuccessorReceiptV1 {
    fn fail_stop(mut self) -> ! {
        poison_scoped_ttbr0_core(self.identity.core);
        if let Some(pinned_tables) = self.pinned_tables.take() {
            core::mem::forget(pinned_tables);
        }
        self.finalized = true;
        crate::proc::proc_group_exit_preclaimed_fail_stop()
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
impl Drop for InstalledTtbr0SuccessorReceiptV1 {
    fn drop(&mut self) {
        if !self.finalized {
            poison_scoped_ttbr0_core(self.identity.core);
            if let Some(pinned_tables) = self.pinned_tables.take() {
                core::mem::forget(pinned_tables);
            }
            self.finalized = true;
            crate::proc::proc_group_exit_preclaimed_fail_stop();
        }
    }
}

impl InstalledTtbr0ForPidV1 {
    /// Check the retained original pins, not the current selector phase or the
    /// successor's hardware root. This also runs after a real PID switch.
    fn retained_address_pins_are_current(&self) -> bool {
        let Some(binding) = self.mode.retained() else {
            return true;
        };
        let Some(target) = self.target_pinned_tables.as_ref() else {
            return false;
        };
        let Some(ScopedTtbr0PredecessorCustodyV1::Proc {
            pinned_tables: Some(previous),
            ..
        }) = self.predecessor.as_ref()
        else {
            return false;
        };
        let exact = |pin: &PinnedUserPageTablesV1| {
            pin.revalidate()
                && pin.pid() == binding.pid
                && ttbr_base(pin.tables().l0_phys) == binding.root
                && pin.address_revision() == binding.address_revision
                && scoped_pin_root_generation(pin) == Ok(binding.root_generation)
        };
        crate::arch::aarch64::cpu::current_core_id() == binding.core
            && exact(target)
            && exact(previous)
    }

    fn retained_current_address_is_current(&self) -> bool {
        let Some(binding) = self.mode.retained() else {
            return true;
        };
        let Some(target) = self.target_pinned_tables.as_ref() else {
            return false;
        };
        let mapping = crate::memory::mapping_lease::execution_address_identity_for_pid(binding.pid);
        let Ok(observed) = scoped_address_snapshot(target, unsafe { read_ttbr0() }, mapping) else {
            return false;
        };
        retained_address_scope_is_current_v1(
            binding,
            observed,
            self.retained_address_pins_are_current(),
            scoped_ttbr0_core_is_poisoned(self.origin_core),
        )
    }

    fn poison_and_forget_authorities(&mut self) {
        poison_scoped_ttbr0_core(self.origin_core);
        if let Some(pinned_tables) = self.target_pinned_tables.take() {
            core::mem::forget(pinned_tables);
        }
        if let Some(predecessor) = self.predecessor.take() {
            predecessor.forget_authority();
        }
        self.finalized = true;
    }

    pub(crate) fn restore_infallible(mut self) {
        let current_core = crate::arch::aarch64::cpu::current_core_id();
        let pinned_tables = self.target_pinned_tables.as_ref().unwrap_or_else(|| {
            poison_scoped_ttbr0_core(self.origin_core);
            crate::proc::proc_group_exit_preclaimed_fail_stop()
        });
        let predecessor = self.predecessor.as_ref().unwrap_or_else(|| {
            poison_scoped_ttbr0_core(self.origin_core);
            crate::proc::proc_group_exit_preclaimed_fail_stop()
        });
        let expected = ScopedTtbr0IdentityV1 {
            core: self.origin_core,
            pid: self.pid,
            raw_ttbr0: self.installed_raw_ttbr0,
            address_revision: self.installed_address_revision,
        };
        let observed = ScopedTtbr0IdentityV1 {
            core: current_core,
            pid: pinned_tables.pid(),
            raw_ttbr0: unsafe { read_ttbr0() },
            address_revision: pinned_tables.address_revision(),
        };
        if !scoped_ttbr0_restore_prewrite_is_valid(
            expected,
            observed,
            scoped_ttbr0_core_is_poisoned(self.origin_core),
            crate::proc::current_pid() == self.ambient_current_pid,
            pinned_tables.revalidate(),
        ) || !predecessor.revalidate_held(self.ambient_current_pid)
            || !self.retained_current_address_is_current()
        {
            self.poison_and_forget_authorities();
            crate::proc::proc_group_exit_preclaimed_fail_stop();
        }
        // Only Switched restores hardware. RetainedCurrent already has the
        // exact predecessor installed; no shootdown receipt is manufactured.
        let predecessor_raw = predecessor.raw_ttbr0();
        // The prewrite check above found the installed value still live. A
        // scope that entered on the current PID's own installed value has
        // the same value to restore: again there is no register to change.
        let register_held = self.register_held
            && switched_scope_register_is_held_v1(
                self.ambient_current_pid == Some(self.pid),
                unsafe { read_ttbr0() },
                predecessor_raw,
            );
        let invalid_transition = !register_held
            && self
                .mode
                .with_architectural_switch(|| {
                    let (readback, completion) =
                        unsafe { install_ttbr0_with_full_barriers(predecessor_raw) };
                    readback != predecessor_raw || !completion.is_complete()
                })
                .unwrap_or(false);
        if invalid_transition || unsafe { read_ttbr0() } != predecessor_raw {
            self.poison_and_forget_authorities();
            crate::proc::proc_group_exit_preclaimed_fail_stop();
        }
        let pinned_tables = self
            .target_pinned_tables
            .take()
            .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop());
        pinned_tables.release_infallible();
        let predecessor = self
            .predecessor
            .take()
            .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop());
        if let Err(predecessor) = predecessor.release_after_exact_restore(self.ambient_current_pid)
        {
            predecessor.forget_authority();
            self.finalized = true;
            poison_scoped_ttbr0_core(self.origin_core);
            crate::proc::proc_group_exit_preclaimed_fail_stop();
        }
        self.finalized = true;
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn disarm_and_release_infallible(
        mut self,
        mut successor: InstalledTtbr0SuccessorReceiptV1,
    ) {
        let new_pid = successor.identity.pid;
        if self.ambient_current_pid != Some(self.pid)
            || new_pid == 0
            || new_pid == self.pid
            || crate::proc::current_pid() != Some(new_pid)
            || scoped_ttbr0_core_is_poisoned(self.origin_core)
            || !self.retained_address_pins_are_current()
            || self.mode.retained().is_some_and(|binding| {
                crate::memory::mapping_lease::execution_address_identity_for_pid(binding.pid)
                    != binding.mapping
            })
        {
            self.poison_and_forget_authorities();
            successor.fail_stop();
        }
        let predecessor = self.predecessor.as_ref().unwrap_or_else(|| {
            poison_scoped_ttbr0_core(self.origin_core);
            crate::proc::proc_group_exit_preclaimed_fail_stop()
        });
        let successor_pin = successor.pinned_tables.as_ref().unwrap_or_else(|| {
            poison_scoped_ttbr0_core(self.origin_core);
            crate::proc::proc_group_exit_preclaimed_fail_stop()
        });
        let observed_successor = ScopedTtbr0IdentityV1 {
            core: crate::arch::aarch64::cpu::current_core_id(),
            pid: successor_pin.pid(),
            raw_ttbr0: unsafe { read_ttbr0() },
            address_revision: successor_pin.address_revision(),
        };
        if successor.identity.core != self.origin_core
            || !successor_pin.revalidate()
            || !scoped_ttbr0_identity_matches_exact(successor.identity, observed_successor)
            || crate::proc::current_pid() != Some(new_pid)
            || predecessor
                .proc_identity()
                .is_none_or(|identity| identity.pid != self.pid)
            || !predecessor.revalidate_proc_custody()
        {
            self.poison_and_forget_authorities();
            successor.fail_stop();
        }
        let pinned_tables = self
            .target_pinned_tables
            .take()
            .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop());
        pinned_tables.release_infallible();
        let predecessor = self
            .predecessor
            .take()
            .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop());
        if let Err(predecessor) = predecessor.release_proc_without_restore() {
            predecessor.forget_authority();
            successor.fail_stop();
        }
        successor
            .pinned_tables
            .take()
            .unwrap_or_else(|| crate::proc::proc_group_exit_preclaimed_fail_stop())
            .release_infallible();
        successor.finalized = true;
        self.finalized = true;
    }

    #[cfg(any(test, kagiroi_linux_personality_active))]
    pub(crate) fn fail_stop(mut self) -> ! {
        self.poison_and_forget_authorities();
        crate::proc::proc_group_exit_preclaimed_fail_stop()
    }
}

impl Drop for InstalledTtbr0ForPidV1 {
    fn drop(&mut self) {
        if !self.finalized {
            self.poison_and_forget_authorities();
            crate::proc::proc_group_exit_preclaimed_fail_stop();
        }
    }
}

pub(crate) fn enter_ttbr0_for_pid(pid: u32) -> Result<InstalledTtbr0ForPidV1, isize> {
    let Some(target_pinned_tables) = pin_user_page_tables_for_pid(pid) else {
        return Err(-errno::EPERM);
    };
    let tables = target_pinned_tables.tables();
    let origin_core = crate::arch::aarch64::cpu::current_core_id();
    if scoped_ttbr0_core_is_poisoned(origin_core) {
        core::mem::forget(target_pinned_tables);
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
    if target_pinned_tables.pid() != pid
        || target_pinned_tables.address_revision() == 0
        || !target_pinned_tables.revalidate()
    {
        return Err(-errno::EPERM);
    }
    let ambient_current_pid = crate::proc::current_pid();
    let Some(predecessor) =
        ScopedTtbr0PredecessorCustodyV1::capture(origin_core, ambient_current_pid)
    else {
        return Err(-errno::EPERM);
    };
    let installed_raw_ttbr0 = ttbr_base(tables.l0_phys);
    let installed_address_revision = target_pinned_tables.address_revision();
    let target_identity = ScopedTtbr0IdentityV1 {
        core: origin_core,
        pid,
        raw_ttbr0: installed_raw_ttbr0,
        address_revision: installed_address_revision,
    };
    let target_observed = ScopedTtbr0IdentityV1 {
        core: crate::arch::aarch64::cpu::current_core_id(),
        pid: target_pinned_tables.pid(),
        raw_ttbr0: installed_raw_ttbr0,
        address_revision: target_pinned_tables.address_revision(),
    };
    if !scoped_ttbr0_install_prewrite_is_valid(
        target_identity,
        target_observed,
        predecessor.revalidate_for_install(ambient_current_pid)
            && target_pinned_tables.revalidate(),
        scoped_ttbr0_core_is_poisoned(origin_core),
    ) {
        if let Err(predecessor) = predecessor.release_after_exact_restore(ambient_current_pid) {
            predecessor.forget_authority();
            poison_scoped_ttbr0_core(origin_core);
            core::mem::forget(target_pinned_tables);
            crate::proc::proc_group_exit_preclaimed_fail_stop();
        }
        return Err(-errno::EPERM);
    }
    let mode = if ambient_current_pid == Some(pid) {
        let decision = (|| {
            let ScopedTtbr0PredecessorCustodyV1::Proc {
                pinned_tables: Some(previous),
                ..
            } = &predecessor
            else {
                return Err(());
            };
            let mapping = crate::memory::mapping_lease::execution_address_identity_for_pid(pid);
            classify_current_address_scope_v1(
                scoped_address_snapshot(&target_pinned_tables, installed_raw_ttbr0, mapping)?,
                scoped_address_snapshot(previous, unsafe { read_ttbr0() }, mapping)?,
                target_pinned_tables.revalidate()
                    && predecessor.revalidate_for_install(ambient_current_pid),
                scoped_ttbr0_core_is_poisoned(origin_core),
                crate::arch::aarch64::cpu::MAX_CORE,
                ttbr_base,
            )
        })();
        match decision {
            Ok(mode) => mode,
            Err(()) => {
                // A same-current contradiction is not repaired by switching.
                poison_scoped_ttbr0_core(origin_core);
                core::mem::forget(target_pinned_tables);
                predecessor.forget_authority();
                crate::proc::proc_group_exit_preclaimed_fail_stop();
            }
        }
    } else {
        AddressScopeModeV1::Switched
    };
    // The same-current classification above matched both pins. Where the
    // register already holds this exact value there is no hardware work, as
    // for RetainedCurrent, and no shootdown receipt is manufactured.
    let register_held = switched_scope_register_is_held_v1(
        ambient_current_pid == Some(pid),
        unsafe { read_ttbr0() },
        installed_raw_ttbr0,
    );
    let invalid_transition = !register_held
        && mode
            .with_architectural_switch(|| {
                let (readback, completion) =
                    unsafe { install_ttbr0_with_full_barriers(installed_raw_ttbr0) };
                readback != installed_raw_ttbr0 || !completion.is_complete()
            })
            .unwrap_or(false);
    if invalid_transition
        || unsafe { read_ttbr0() } != installed_raw_ttbr0
        || crate::arch::aarch64::cpu::current_core_id() != origin_core
        || !target_pinned_tables.revalidate()
        || !predecessor.revalidate_held(ambient_current_pid)
    {
        poison_scoped_ttbr0_core(origin_core);
        core::mem::forget(target_pinned_tables);
        predecessor.forget_authority();
        crate::proc::proc_group_exit_preclaimed_fail_stop();
    }
    Ok(InstalledTtbr0ForPidV1 {
        pid,
        ambient_current_pid,
        origin_core,
        installed_raw_ttbr0,
        installed_address_revision,
        mode,
        register_held,
        target_pinned_tables: Some(target_pinned_tables),
        predecessor: Some(predecessor),
        finalized: false,
    })
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// Capture the exact already-installed successor identity after a syscall
/// dispatch switched the current Proc. The receipt is move-only and retains a
/// second address pin until the displaced scoped installation is disarmed.
pub(crate) fn capture_installed_ttbr0_successor_receipt()
-> Result<InstalledTtbr0SuccessorReceiptV1, isize> {
    let pid = crate::proc::current_pid().ok_or(-errno::EPERM)?;
    let pinned_tables = pin_user_page_tables_for_pid(pid).ok_or(-errno::EPERM)?;
    let core = crate::arch::aarch64::cpu::current_core_id();
    let identity = ScopedTtbr0IdentityV1 {
        core,
        pid,
        raw_ttbr0: ttbr_base(pinned_tables.tables().l0_phys),
        address_revision: pinned_tables.address_revision(),
    };
    let observed = ScopedTtbr0IdentityV1 {
        core: crate::arch::aarch64::cpu::current_core_id(),
        pid: pinned_tables.pid(),
        raw_ttbr0: unsafe { read_ttbr0() },
        address_revision: pinned_tables.address_revision(),
    };
    if scoped_ttbr0_core_is_poisoned(core)
        || !pinned_tables.revalidate()
        || !scoped_ttbr0_identity_matches_exact(identity, observed)
        || crate::proc::current_pid() != Some(pid)
    {
        return Err(-errno::EPERM);
    }
    Ok(InstalledTtbr0SuccessorReceiptV1 {
        identity,
        pinned_tables: Some(pinned_tables),
        finalized: false,
    })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum DispatchSourceReceiptV1 {
    Direct,
    RunQueue,
    Hint,
    HintAndRunQueue,
}

impl From<crate::sched::arch::SelectedDispatchSourceKindV1> for DispatchSourceReceiptV1 {
    fn from(source: crate::sched::arch::SelectedDispatchSourceKindV1) -> Self {
        match source {
            crate::sched::arch::SelectedDispatchSourceKindV1::Direct => Self::Direct,
            crate::sched::arch::SelectedDispatchSourceKindV1::RunQueue => Self::RunQueue,
            crate::sched::arch::SelectedDispatchSourceKindV1::Hint => Self::Hint,
            crate::sched::arch::SelectedDispatchSourceKindV1::HintAndRunQueue => {
                Self::HintAndRunQueue
            }
        }
    }
}

/// Local mechanism receipt. This records exact switch inputs but is neither a
/// remote-core quiescence receipt nor release evidence.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct DirectDispatchLocalReceiptV1 {
    pub dispatch_id: u64,
    pub pid: u32,
    pub core_id: usize,
    pub expected_current_pid: u32,
    pub root: u64,
    pub address_revision: u64,
    pub context_revision: u64,
    pub source: DispatchSourceReceiptV1,
    pub predecessor: crate::sched::arch::DirectSwitchPredecessorKindV1,
    pub acceptance_eligible: bool,
    pub release_proof: bool,
}

#[must_use = "prepared direct dispatch must cross the frontier or roll back by Drop"]
struct PreparedDirectDispatchV1 {
    // Roll bookkeeping back before restoring the selected target source.
    bookkeeping: crate::sched::arch::PreparedDirectSwitchBookkeepingV1,
    local_return: Option<crate::sched::waitset::LocalRegisteredReturnTransferV1>,
    context: DirectDispatchContextV1,
}

struct DirectDispatchContextV1 {
    owner: crate::sched::arch::SelectedDispatchV1,
    address_pin: crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
    context_pin: DirectDispatchContextPinV1,
    target_context: UserContext,
    target_tables: UserPageTables,
    target_root: u64,
    target_address_revision: u64,
    context_revision: u64,
    diagnostic_root_generation:
        Result<crate::proc::execution_address_identity::PinnedProcRootGenerationV1, ()>,
    diagnostic_mapping_incarnation: u64,
    return_claim: Option<crate::sched::PreparedExecutionUserReturnClaimV1>,
}

/// Field order is part of rollback: queue, bookkeeping, selected target. The
/// queued intent cannot call the frontier without this last real queue seal.
#[must_use]
struct SealedDirectDispatchV1 {
    queue_seal: Option<crate::sched::arch::RunQueueDispatchSealV1>,
    prepared: PreparedDirectDispatchV1,
}

enum DirectDispatchPredecessorV1 {
    Existing(Option<crate::sched::waitset::TimedWaitDispatchCustodyV1<'static>>),
    BlockedWait(crate::sched::waitset::BlockedWaitDispatchCustodyV1<'static>),
    RunQueue,
}

#[track_caller]
fn direct_dispatch_fail_stop() -> ! {
    #[cfg(test)]
    panic!("direct dispatch frontier invariant lost");
    #[cfg(not(test))]
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::ContextStopReason::DirectDispatch,
        &[],
    );
}

fn active_ttbr0_root_matches_exact(expected_root: u64) -> bool {
    expected_root != 0 && ttbr_base(unsafe { read_ttbr0() }) == ttbr_base(expected_root)
}

fn target_proc_generation_matches(pid: u32, root: u64, tables: UserPageTables) -> bool {
    crate::proc::PROC_TABLE
        .lock()
        .get_opt(pid)
        .is_some_and(|entry| {
            ttbr_base(entry.cr3_phys) == root
                && entry.l2_low_phys == tables.l2_low_phys
                && entry.l2_userhi_phys == tables.l2_userhi_phys
                && entry.l2_userhi13_phys == tables.l2_userhi13_phys
                && entry.l2_private_phys == tables.l2_private_phys
        })
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum PrepareBootInitialDispatchErrorV1 {
    InvalidTarget,
    MissingExactAddressIdentity,
    StaleExactAddressIdentity,
    MissingExactMappingIdentity,
    MissingExactTables,
    IntroductionClosed,
    ReturnAdmissionClosed,
}

/// Exact boot-only owner for the first TTBR0/current-PID/ActiveEL0 frontier.
///
/// Field order makes ordinary pre-frontier Drop return the root claim before
/// the Proc pin and retain the execution introduction until every other
/// authority has rolled back. No field has post-frontier recovery authority.
#[must_use = "boot initial dispatch must cross its exact frontier or roll back by Drop"]
pub(crate) struct PreparedBootInitialDispatchV1 {
    target_pid: u32,
    target_root: u64,
    target_incarnation: u64,
    target_address_revision: u64,
    target_tables: UserPageTables,
    return_claim: crate::sched::PreparedExecutionUserReturnClaimV1,
    address_pin: crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1,
    introduction: crate::sched::execution_retirement::ProductionExecutionIntroductionGuardV1,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}

impl PreparedBootInitialDispatchV1 {
    fn revalidate_prefrontier(&self) -> bool {
        self.target_pid != 0
            && self.target_root != 0
            && self.target_incarnation != 0
            && self.target_address_revision != 0
            && crate::arch::aarch64::cpu::current_core_id() == 0
            && crate::proc::current_pid_for_core(0).is_none()
            && self.introduction.pid() == self.target_pid
            && self.address_pin.pid() == self.target_pid
            && self.address_pin.root() == self.target_root
            && self.address_pin.address_revision() == self.target_address_revision
            && self.address_pin.revalidate()
            && crate::memory::mapping_lease::execution_address_identity_for_pid(self.target_pid)
                == Some((self.target_root, self.target_incarnation))
            && ttbr_base(self.target_tables.l0_phys) == self.target_root
            && target_proc_generation_matches(self.target_pid, self.target_root, self.target_tables)
    }

    /// Cross the first execution frontier only after one final reversible
    /// revalidation. `Err(self)` means TTBR0/current PID were untouched.
    /// After TTBR0 activation every invariant loss is terminal.
    pub(crate) fn commit_frontier(self) -> Result<(), Self> {
        if !self.revalidate_prefrontier() {
            return Err(self);
        }
        let Self {
            target_pid,
            target_root,
            target_incarnation,
            target_address_revision,
            target_tables,
            return_claim,
            address_pin,
            introduction,
            _not_send_sync: _,
        } = self;
        let mut return_claim = Some(return_claim);
        let mut address_pin = Some(address_pin);
        let mut introduction = Some(introduction);

        // Fixed post-frontier suffix. No lookup, lock, allocation, retry,
        // fallback, or policy decision is permitted below this activation.
        unsafe { activate_user_tables(target_tables) };
        let installed_ttbr0 = unsafe { read_ttbr0() };
        if installed_ttbr0 != target_root || ttbr_base(installed_ttbr0) != target_root {
            boot_initial_dispatch_fail_stop(address_pin, introduction, return_claim);
        }
        if crate::proc::initialize_boot_current_pid(target_pid).is_err() {
            boot_initial_dispatch_fail_stop(address_pin, introduction, return_claim);
        }
        if crate::arch::aarch64::cpu::current_core_id() != 0
            || crate::proc::current_pid_for_core(0) != Some(target_pid)
            || unsafe { read_ttbr0() } != installed_ttbr0
            || address_pin.as_ref().is_none_or(|pin| {
                pin.pid() != target_pid
                    || pin.root() != target_root
                    || pin.address_revision() != target_address_revision
                    || !pin.revalidate()
            })
            || introduction
                .as_ref()
                .is_none_or(|guard| guard.pid() != target_pid)
        {
            boot_initial_dispatch_fail_stop(address_pin, introduction, return_claim);
        }
        let claim = match return_claim.take() {
            Some(claim) => claim,
            None => boot_initial_dispatch_fail_stop(address_pin, introduction, None),
        };
        claim.publish_active_infallible();
        if !crate::sched::execution_user_return_claim_is_active_exact(
            target_pid,
            target_root,
            target_incarnation,
            target_address_revision,
        ) || crate::proc::current_pid_for_core(0) != Some(target_pid)
            || unsafe { read_ttbr0() } != installed_ttbr0
        {
            boot_initial_dispatch_fail_stop(address_pin, introduction, None);
        }
        let pin = match address_pin.take() {
            Some(pin) => pin,
            None => boot_initial_dispatch_fail_stop(None, introduction, None),
        };
        drop(pin);
        if crate::proc::current_pid_for_core(0) != Some(target_pid)
            || unsafe { read_ttbr0() } != installed_ttbr0
            || introduction
                .as_ref()
                .is_none_or(|guard| guard.pid() != target_pid)
        {
            boot_initial_dispatch_fail_stop(None, introduction, None);
        }
        let guard = match introduction.take() {
            Some(guard) => guard,
            None => boot_initial_dispatch_fail_stop(None, None, None),
        };
        if let Err(guard) = guard.release_exact() {
            boot_initial_dispatch_fail_stop(None, Some(guard), None);
        }
        Ok(())
    }
}

#[track_caller]
fn boot_initial_dispatch_fail_stop(
    address_pin: Option<crate::proc::execution_address_identity::ProcExecutionAddressIdentityPinV1>,
    introduction: Option<
        crate::sched::execution_retirement::ProductionExecutionIntroductionGuardV1,
    >,
    return_claim: Option<crate::sched::PreparedExecutionUserReturnClaimV1>,
) -> ! {
    if let Some(address_pin) = address_pin {
        core::mem::forget(address_pin);
    }
    if let Some(introduction) = introduction {
        core::mem::forget(introduction);
    }
    if let Some(return_claim) = return_claim {
        core::mem::forget(return_claim);
    }
    crate::stop::kernel_stop(
        abi::stop_record::StopClass::Invariant,
        crate::stop::ContextStopReason::BootInitialDispatch,
        &[],
    )
}

/// Prepare every fallible boot dispatch observation before TTBR0 changes.
pub(crate) fn prepare_boot_initial_dispatch(
    target_pid: u32,
    target_tables: UserPageTables,
) -> Result<PreparedBootInitialDispatchV1, PrepareBootInitialDispatchErrorV1> {
    if target_pid == 0
        || crate::arch::aarch64::cpu::current_core_id() != 0
        || crate::proc::current_pid_for_core(0).is_some()
        || ttbr_base(target_tables.l0_phys) == 0
    {
        return Err(PrepareBootInitialDispatchErrorV1::InvalidTarget);
    }
    let target_identity =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
            target_pid,
        )
        .ok_or(PrepareBootInitialDispatchErrorV1::MissingExactAddressIdentity)?;
    let target_root = target_identity.root;
    let target_address_revision = target_identity.address_revision;
    let address_pin =
        crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(
            target_identity,
        )
        .ok_or(PrepareBootInitialDispatchErrorV1::StaleExactAddressIdentity)?;
    let (mapping_root, target_incarnation) =
        crate::memory::mapping_lease::execution_address_identity_for_pid(target_pid)
            .ok_or(PrepareBootInitialDispatchErrorV1::MissingExactMappingIdentity)?;
    if mapping_root != target_root || target_incarnation == 0 {
        return Err(PrepareBootInitialDispatchErrorV1::StaleExactAddressIdentity);
    }
    let observed_tables = user_tables_for_proc_identity_pin(&address_pin)
        .ok_or(PrepareBootInitialDispatchErrorV1::MissingExactTables)?;
    if observed_tables != target_tables
        || ttbr_base(target_tables.l0_phys) != target_root
        || !target_proc_generation_matches(target_pid, target_root, target_tables)
    {
        return Err(PrepareBootInitialDispatchErrorV1::MissingExactTables);
    }
    let introduction = crate::sched::execution_retirement::begin_introduction(target_pid)
        .map_err(|_| PrepareBootInitialDispatchErrorV1::IntroductionClosed)?;
    let return_claim = crate::sched::prepare_execution_user_return_claim(
        target_pid,
        target_root,
        target_incarnation,
        target_address_revision,
    )
    .map_err(|_| PrepareBootInitialDispatchErrorV1::ReturnAdmissionClosed)?;
    let prepared = PreparedBootInitialDispatchV1 {
        target_pid,
        target_root,
        target_incarnation,
        target_address_revision,
        target_tables,
        return_claim,
        address_pin,
        introduction,
        _not_send_sync: core::marker::PhantomData,
    };
    if !prepared.revalidate_prefrontier() {
        return Err(PrepareBootInitialDispatchErrorV1::StaleExactAddressIdentity);
    }
    Ok(prepared)
}

enum DirectDispatchPreparationErrorV1 {
    AddressWriter,
    Errno { value: isize, site: u32 },
    ReturnAdmission(crate::sched::PrepareExecutionUserReturnClaimErrorV1),
}

impl DirectDispatchPreparationErrorV1 {
    #[track_caller]
    fn at(value: isize) -> Self {
        Self::Errno {
            value,
            site: core::panic::Location::caller().line(),
        }
    }

    fn source_line(&self) -> u32 {
        match self {
            Self::Errno { site, .. } => *site,
            Self::AddressWriter | Self::ReturnAdmission(_) => 0,
        }
    }

    fn into_errno(self) -> isize {
        match self {
            Self::Errno { value, .. } => value,
            Self::AddressWriter | Self::ReturnAdmission(_) => -abi::errno::EBUSY,
        }
    }

    fn into_registered_wait_failure(
        self,
    ) -> crate::sched::timed_wait_dispatch_core::TimedWaitDispatchFailureV1 {
        use crate::sched::timed_wait_dispatch_core::TimedWaitDispatchFailureV1;
        match self {
            Self::AddressWriter
            | Self::ReturnAdmission(
                crate::sched::PrepareExecutionUserReturnClaimErrorV1::ReturnAdmissionDeferred {
                    ..
                },
            ) => {
                // This exact writer observation is not a terminal I/O error.
                // prepare_selected_dispatch has already dropped its selected
                // source, address/context pins and bookkeeping before this edge.
                TimedWaitDispatchFailureV1::Contended
            }
            other => TimedWaitDispatchFailureV1::Failed(other.into_errno()),
        }
    }
}

fn prepare_selected_dispatch(
    owner: crate::sched::arch::SelectedDispatchV1,
    tf: &mut TrapFrame,
    predecessor: DirectDispatchPredecessorV1,
) -> Result<PreparedDirectDispatchV1, DirectDispatchPreparationErrorV1> {
    use abi::errno::{EBUSY, EPERM};

    let identity = owner.identity();
    if identity.pid == 0
        || identity.core_id != crate::arch::aarch64::cpu::current_core_id()
        || !owner.revalidate_custody()
        || !owner.peer_current_is_clear()
    {
        return Err(DirectDispatchPreparationErrorV1::at(-EBUSY));
    }
    let Some(target_identity) =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
            identity.pid,
        )
    else {
        return Err(DirectDispatchPreparationErrorV1::at(-EPERM));
    };
    let target_root = target_identity.root;
    let target_address_revision = target_identity.address_revision;
    use crate::memory::execution_address_identity_core::ExactPinRefusal;
    let address_pin =
        match crate::proc::execution_address_identity::try_pin_proc_execution_address_identity_exact(
            target_identity,
        ) {
            Ok(pin) => pin,
            Err(ExactPinRefusal::WriterActive) => {
                return Err(DirectDispatchPreparationErrorV1::AddressWriter);
            }
            Err(ExactPinRefusal::IdentityChanged | ExactPinRefusal::PinLimit) => {
                return Err(DirectDispatchPreparationErrorV1::at(-EBUSY));
            }
        };

    let local_return = crate::sched::waitset::prepare_local_registered_return_transfer(
        identity.expected_current_pid,
    )
    .map_err(|_| DirectDispatchPreparationErrorV1::at(-EBUSY))?;
    // Save the outgoing context before snapshotting the target. Any later
    // error still leaves current PID and TTBR unchanged and drops all custody.
    if identity.expected_current_pid != 0 && !save_user_context(identity.expected_current_pid, tf) {
        return Err(DirectDispatchPreparationErrorV1::at(-EPERM));
    }
    let Some((target_context, context_pin)) = capture_user_context_pinned(identity.pid) else {
        return Err(DirectDispatchPreparationErrorV1::at(-EPERM));
    };
    let context_revision = context_pin.revision();
    let Some(target_tables) = user_tables_for_proc_identity_pin(&address_pin) else {
        return Err(DirectDispatchPreparationErrorV1::at(-EPERM));
    };
    let bookkeeping = match predecessor {
        DirectDispatchPredecessorV1::Existing(timed_wait) => {
            crate::sched::arch::prepare_direct_switch_bookkeeping(
                identity.expected_current_pid,
                identity.pid,
                identity.core_id,
                timed_wait,
            )
        }
        DirectDispatchPredecessorV1::BlockedWait(wait) => {
            crate::sched::arch::prepare_blocked_wait_switch_bookkeeping(
                identity.expected_current_pid,
                identity.pid,
                identity.core_id,
                wait,
            )
        }
        DirectDispatchPredecessorV1::RunQueue => {
            crate::sched::arch::prepare_run_queue_switch_bookkeeping(&owner)
        }
    }
    .ok_or_else(|| DirectDispatchPreparationErrorV1::at(-EBUSY))?;
    let Some((mapping_root, mapping_incarnation)) =
        crate::memory::mapping_lease::execution_address_identity_for_pid(identity.pid)
    else {
        return Err(DirectDispatchPreparationErrorV1::at(-EBUSY));
    };
    if mapping_root != target_root {
        return Err(DirectDispatchPreparationErrorV1::at(-EBUSY));
    }
    let return_claim = crate::sched::prepare_execution_user_return_claim(
        identity.pid,
        target_root,
        mapping_incarnation,
        target_address_revision,
    )
    .map_err(DirectDispatchPreparationErrorV1::ReturnAdmission)?;

    // Final pre-frontier revalidation. No lookup, allocation or fallible call
    // is permitted after this block succeeds.
    if !owner.revalidate_custody()
        || !owner.peer_current_is_clear()
        || !address_pin.revalidate()
        || address_pin.pid() != identity.pid
        || address_pin.root() != target_root
        || address_pin.address_revision() != target_address_revision
        || !context_pin.revalidate()
        || context_pin.pid() != identity.pid
        || context_pin.revision() != context_revision
        || !target_context.is_valid_for(identity.pid)
        || target_context.spsr_el1 & 0xF != 0
        || ttbr_base(target_tables.l0_phys) != target_root
        || !target_proc_generation_matches(identity.pid, target_root, target_tables)
        || crate::memory::mapping_lease::execution_address_identity_for_pid(identity.pid)
            != Some((target_root, mapping_incarnation))
    {
        return Err(DirectDispatchPreparationErrorV1::at(-EBUSY));
    }
    let diagnostic_root_generation = address_pin.root_generation_for_scope_exact();
    Ok(PreparedDirectDispatchV1 {
        bookkeeping,
        local_return,
        context: DirectDispatchContextV1 {
            owner,
            address_pin,
            context_pin,
            target_context,
            target_tables,
            target_root,
            target_address_revision,
            context_revision,
            diagnostic_root_generation,
            diagnostic_mapping_incarnation: mapping_incarnation,
            return_claim: Some(return_claim),
        },
    })
}

#[inline(never)]
fn commit_selected_dispatch_frontier(
    mut sealed: SealedDirectDispatchV1,
    tf: &mut TrapFrame,
) -> DirectDispatchLocalReceiptV1 {
    let predecessor = sealed.prepared.bookkeeping.predecessor_kind();
    let context = &mut sealed.prepared.context;
    let identity = context.owner.identity();
    let source = context.owner.source_kind().into();
    sealed.prepared.bookkeeping.account_before_frontier();
    unsafe { activate_user_tables(context.target_tables) };
    if !active_ttbr0_root_matches_exact(context.target_root) {
        direct_dispatch_fail_stop();
    }
    tf.set_regs(&context.target_context.regs);
    unsafe {
        asm!(
            "msr sp_el0, {sp}",
            "msr elr_el1, {pc}",
            "msr spsr_el1, {psr}",
            "msr tpidr_el0, {tp}",
            sp = in(reg) context.target_context.sp_el0,
            pc = in(reg) context.target_context.elr_el1,
            psr = in(reg) context.target_context.spsr_el1,
            tp = in(reg) context.target_context.tpidr_el0,
            options(nostack, preserves_flags)
        );
    }
    stage_fp_state_to_trapframe(tf, &context.target_context);
    if let Some(local_return) = sealed.prepared.local_return.take() {
        local_return.commit_at_dispatch_frontier_infallible();
    }
    crate::proc::publish_current_pid_exact_infallible(
        identity.core_id,
        identity.expected_current_pid,
        identity.pid,
    );
    // Current now names the successor. Release the outgoing queue row before
    // ActiveEL0 publication or trace can take any cohort/diagnostic lock.
    if let Some(queue_seal) = sealed.queue_seal.take() {
        if let Err(queue_seal) = queue_seal.release_after_current_publication() {
            core::mem::forget(queue_seal);
            direct_dispatch_fail_stop();
        }
    }
    let PreparedDirectDispatchV1 {
        bookkeeping,
        local_return: _,
        mut context,
    } = sealed.prepared;
    let mut bookkeeping = bookkeeping.commit_after_frontier();
    context
        .return_claim
        .take()
        .unwrap_or_else(|| direct_dispatch_fail_stop())
        .publish_active_infallible();
    bookkeeping.complete_after_current_publication_infallible();
    context
        .owner
        .commit_after_current_publication_infallible(context.target_context.elr_el1);
    bookkeeping.complete_after_source_release();
    crate::proc::image_replacement_observer::timing::cpu_selected(
        identity.core_id,
        identity.pid,
        context.target_root,
        context.diagnostic_root_generation,
        context.diagnostic_mapping_incarnation,
        context.target_address_revision,
    );
    drop(context.context_pin);
    // Exact current publication is now the ambient execution authority. Keep
    // the target introduction alive while releasing the address pin so a
    // concurrent retirement cannot pass its introduction fence between the
    // two custody releases; then drop the armed=false owner explicitly.
    drop(context.address_pin);
    let receipt = DirectDispatchLocalReceiptV1 {
        dispatch_id: identity.dispatch_id,
        pid: identity.pid,
        core_id: identity.core_id,
        expected_current_pid: identity.expected_current_pid,
        root: context.target_root,
        address_revision: context.target_address_revision,
        context_revision: context.context_revision,
        source,
        predecessor,
        acceptance_eligible: false,
        release_proof: false,
    };
    drop(context.owner);
    receipt
}

/// Result of a typed scheduler-driven dispatch attempt. No scalar PID or
/// selected owner escapes the composed architecture frontier.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SwitchToNextDispatchOutcomeV1 {
    Empty,
    Switched {
        pid: u32,
        source: crate::sched::arch::SelectedDispatchSourceKindV1,
    },
}

/// Consume an already-selected typed owner through the same context/TTBR/current
/// publication frontier. The only scalar PID returned is part of the
/// post-publication local receipt; the caller can never separate it from the
/// live selected owner before the switch.
pub(crate) fn switch_selected_dispatch(
    owner: crate::sched::arch::SelectedDispatchV1,
    tf: &mut TrapFrame,
) -> Result<SwitchToNextDispatchOutcomeV1, isize> {
    switch_selected_dispatch_with_wait(owner, tf, None).map_err(|failure| match failure {
        crate::sched::timed_wait_dispatch_core::TimedWaitDispatchFailureV1::Contended => {
            -abi::errno::EBUSY
        }
        crate::sched::timed_wait_dispatch_core::TimedWaitDispatchFailureV1::Failed(error) => error,
    })
}

fn switch_selected_dispatch_with_wait(
    owner: crate::sched::arch::SelectedDispatchV1,
    tf: &mut TrapFrame,
    timed_wait: Option<crate::sched::waitset::TimedWaitDispatchCustodyV1<'static>>,
) -> Result<
    SwitchToNextDispatchOutcomeV1,
    crate::sched::timed_wait_dispatch_core::TimedWaitDispatchFailureV1,
> {
    let source = owner.source_kind();
    match switch_to_selected_dispatch(owner, tf, DirectDispatchPredecessorV1::Existing(timed_wait))
    {
        Ok(receipt)
            if receipt.source == source.into()
                && !receipt.acceptance_eligible
                && !receipt.release_proof =>
        {
            Ok(SwitchToNextDispatchOutcomeV1::Switched {
                pid: receipt.pid,
                source,
            })
        }
        Ok(_) => direct_dispatch_fail_stop(),
        Err(error) => Err(error.into_registered_wait_failure()),
    }
}

/// Only voluntary yield/handoff callers use the outgoing runnable row. The
/// final compositor verifies and retains that row; this request is not proof.
pub(crate) fn switch_selected_dispatch_from_run_queue(
    owner: crate::sched::arch::SelectedDispatchV1,
    tf: &mut TrapFrame,
) -> Result<SwitchToNextDispatchOutcomeV1, isize> {
    let source = owner.source_kind();
    match switch_to_selected_dispatch(owner, tf, DirectDispatchPredecessorV1::RunQueue) {
        Ok(receipt)
            if receipt.source == source.into()
                && receipt.predecessor
                    == crate::sched::arch::DirectSwitchPredecessorKindV1::RunQueue
                && !receipt.acceptance_eligible
                && !receipt.release_proof =>
        {
            Ok(SwitchToNextDispatchOutcomeV1::Switched {
                pid: receipt.pid,
                source,
            })
        }
        Ok(_) => direct_dispatch_fail_stop(),
        Err(error) => Err(error.into_errno()),
    }
}

#[allow(
    dead_code,
    reason = "production scheduler callsite migration follows this foundation slice"
)]
pub(crate) fn switch_to_next_dispatch_matching(
    tf: &mut TrapFrame,
    caller_matches: impl FnMut(u32) -> bool,
) -> Result<SwitchToNextDispatchOutcomeV1, isize> {
    use abi::errno::EBUSY;

    let owner = match crate::sched::arch::pull_next_dispatch_matching(caller_matches) {
        Ok(Some(owner)) => owner,
        Ok(None) => return Ok(SwitchToNextDispatchOutcomeV1::Empty),
        Err(_) => return Err(-EBUSY),
    };
    switch_selected_dispatch(owner, tf)
}

#[allow(
    dead_code,
    reason = "production scheduler callsite migration follows this foundation slice"
)]
pub(crate) fn switch_to_next_dispatch(
    tf: &mut TrapFrame,
) -> Result<SwitchToNextDispatchOutcomeV1, isize> {
    switch_to_next_dispatch_matching(tf, |_| true)
}

/// Explicit route for an EXO_WAITSET caller with a timer-backed resume source.
/// Selection happens first so an empty queue cannot carry a writer into WFI.
pub(crate) fn switch_to_next_dispatch_from_timed_wait(
    tf: &mut TrapFrame,
    registration: &crate::sched::waitset::WaitsetDispatchRegistrationV1,
) -> Result<
    SwitchToNextDispatchOutcomeV1,
    crate::sched::timed_wait_dispatch_core::TimedWaitDispatchFailureV1,
> {
    use crate::sched::timed_wait_dispatch_core::{
        TimedWaitDispatchFailureV1, dispatch_prepared_timed_wait,
    };
    let owner = match crate::sched::arch::pull_next_dispatch() {
        Ok(Some(owner)) => owner,
        Ok(None) => return Ok(SwitchToNextDispatchOutcomeV1::Empty),
        Err(error) if error.is_registered_wait_contention() => {
            return Err(TimedWaitDispatchFailureV1::Contended);
        }
        Err(_) => return Err(TimedWaitDispatchFailureV1::Failed(-abi::errno::EBUSY)),
    };
    dispatch_prepared_timed_wait(
        owner,
        crate::sched::waitset::prepare_timed_wait_dispatch(registration)
            .map(crate::sched::waitset::TimedWaitDispatchAttemptV1::into_wait),
        crate::sched::waitset::timed_wait_preparation_is_contended,
        SwitchToNextDispatchOutcomeV1::Empty,
        |owner, wait| switch_selected_dispatch_with_wait(owner, tf, Some(wait)),
    )
}

/// A blocking caller owns an exact registered wait rather than a preemption
/// event. Select first, then retain its configuration only across publication.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BlockedWaitDispatchOutcomeV1 {
    Empty,
    AlreadyReady,
    Switched,
}

enum RegisteredWaitDispatchStepV1 {
    Empty,
    AlreadyReady,
    Switched,
}

use crate::sched::waitset::BlockedWaitDispatchFailureV1;

pub(crate) fn switch_to_next_dispatch_from_blocked_wait(
    tf: &mut TrapFrame,
    registration: &crate::sched::waitset::WaitsetDispatchRegistrationV1,
) -> Result<BlockedWaitDispatchOutcomeV1, BlockedWaitDispatchFailureV1> {
    match switch_from_registered_wait_with(tf, crate::sched::arch::pull_next_dispatch, || {
        crate::sched::waitset::prepare_blocked_wait_dispatch(registration)
    })? {
        RegisteredWaitDispatchStepV1::Empty => Ok(BlockedWaitDispatchOutcomeV1::Empty),
        RegisteredWaitDispatchStepV1::AlreadyReady => {
            Ok(BlockedWaitDispatchOutcomeV1::AlreadyReady)
        }
        RegisteredWaitDispatchStepV1::Switched => Ok(BlockedWaitDispatchOutcomeV1::Switched),
    }
}

fn switch_from_registered_wait_with(
    tf: &mut TrapFrame,
    select: impl FnOnce() -> Result<
        Option<crate::sched::arch::SelectedDispatchV1>,
        crate::sched::arch::PullNextDispatchErrorV1,
    >,
    prepare_wait: impl FnOnce() -> Result<
        crate::sched::waitset::BlockedWaitDispatchAttemptV1<'static>,
        crate::sched::waitset::WaitsetAccessErrorV1,
    >,
) -> Result<RegisteredWaitDispatchStepV1, BlockedWaitDispatchFailureV1> {
    use crate::sched::waitset::BlockedWaitDispatchAttemptV1;
    let owner = match select() {
        Ok(Some(owner)) => owner,
        Ok(None) => return Ok(RegisteredWaitDispatchStepV1::Empty),
        Err(error) => return Err(BlockedWaitDispatchFailureV1::Selection(error)),
    };
    let wait = match prepare_wait() {
        Ok(BlockedWaitDispatchAttemptV1::Ready(wait)) => wait,
        Ok(BlockedWaitDispatchAttemptV1::AlreadyReady) => {
            return Ok(RegisteredWaitDispatchStepV1::AlreadyReady);
        }
        Err(error) => return Err(BlockedWaitDispatchFailureV1::Wait(error)),
    };
    let source = owner.source_kind();
    match switch_to_selected_dispatch(owner, tf, DirectDispatchPredecessorV1::BlockedWait(wait)) {
        Ok(receipt)
            if receipt.source == source.into()
                && receipt.predecessor
                    == crate::sched::arch::DirectSwitchPredecessorKindV1::BlockedWait
                && !receipt.acceptance_eligible
                && !receipt.release_proof =>
        {
            Ok(RegisteredWaitDispatchStepV1::Switched)
        }
        Ok(_) => direct_dispatch_fail_stop(),
        Err(error) => {
            let site = error.source_line();
            match error.into_registered_wait_failure() {
                crate::sched::timed_wait_dispatch_core::TimedWaitDispatchFailureV1::Contended => {
                    Err(BlockedWaitDispatchFailureV1::ReturnAdmissionDeferred)
                }
                crate::sched::timed_wait_dispatch_core::TimedWaitDispatchFailureV1::Failed(
                    error,
                ) => Err(BlockedWaitDispatchFailureV1::Publication { errno: error, site }),
            }
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// The final syscall return gate runs after temporary user-access scopes have
/// been released. A published wait owns the predecessor until real completion
/// or one actual dispatch; neither Empty nor a notification can return to EL0.
pub(crate) fn finish_registered_blocked_syscall(
    tf: &mut TrapFrame,
    pid: u32,
    mut preferred_target: impl FnMut(crate::sched::waitset::WaitStateSnapshot) -> Option<u32>,
) {
    use crate::sched::waitset::{BlockedReturnProbeV1, probe_current_blocked_return};
    let identity =
        match crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
        {
            Some(identity)
                if crate::proc::current_pid() == Some(pid)
                    && active_ttbr0_root_matches_exact(identity.root) =>
            {
                identity
            }
            _ => blocked_syscall_return_fail_stop(),
        };
    let baseline = crate::sched::waitset::local_registered_return_revision(pid)
        .ok()
        .flatten()
        .unwrap_or_else(|| blocked_syscall_return_fail_stop());
    let mapping_identity = crate::memory::mapping_lease::execution_address_identity_for_pid(pid)
        .filter(|(root, incarnation)| *root == identity.root && *incarnation != 0)
        .unwrap_or_else(|| blocked_syscall_return_fail_stop());
    // A process outside every generation cohort (a dynamically spawned Linux
    // process) has no admission; it must be verified uncohorted under an exact
    // pin, and stay without one while it waits.
    let cohort =
        crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_root(
            pid,
            identity.root,
        );
    if cohort.is_none()
        && (crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(identity)
            .and_then(|pin| pin.root_generation_for_scope_exact().ok())
                != Some(
                    crate::proc::execution_address_identity::PinnedProcRootGenerationV1::VerifiedUncohorted,
                ))
    {
        blocked_syscall_return_fail_stop();
    }
    let saved = super::context_snapshot_core::BlockedReturnContextV1::new(pid, baseline)
        .unwrap_or_else(|| blocked_syscall_return_fail_stop());
    let wait_core = crate::arch::aarch64::cpu::current_core_id();
    crate::sched::arch::extend_wait_wake_spin(wait_core);
    loop {
        // Sampled before the probe: a later publication ends the wait below.
        let wake_sequence = crate::sched::arch::wait_wake_sequence(wait_core);
        if crate::proc::current_pid() != Some(pid)
            || crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
                .is_none_or(|current| current.pid != pid || current.root != identity.root)
            || crate::memory::mapping_lease::execution_address_identity_for_pid(pid) != Some(mapping_identity)
            || crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_root(pid, identity.root) != cohort
            || !active_ttbr0_root_matches_exact(identity.root)
        {
            blocked_syscall_return_fail_stop();
        }
        let pending = match probe_current_blocked_return(pid) {
            Ok(BlockedReturnProbeV1::Completed(completed)) => {
                let current_identity = crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)
                    .filter(|current| current.pid == pid && current.root == identity.root)
                    .unwrap_or_else(|| blocked_syscall_return_fail_stop());
                let address_pin = crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(current_identity)
                    .unwrap_or_else(|| blocked_syscall_return_fail_stop());
                let (context, pin) = capture_user_context_pinned(pid)
                    .unwrap_or_else(|| blocked_syscall_return_fail_stop());
                if !address_pin.revalidate()
                    || !context.is_valid_for(pid)
                    || context.spsr_el1 & 0xf != 0
                    || crate::sched::waitset::is_blocked(pid)
                {
                    blocked_syscall_return_fail_stop();
                }
                if saved
                    .restore_completed(crate::proc::current_pid(), &pin, || {
                        tf.set_regs(&context.regs);
                        unsafe {
                            asm!(
                                "msr sp_el0, {sp}",
                                "msr elr_el1, {pc}",
                                "msr spsr_el1, {psr}",
                                "msr tpidr_el0, {tp}",
                                sp = in(reg) context.sp_el0,
                                pc = in(reg) context.elr_el1,
                                psr = in(reg) context.spsr_el1,
                                tp = in(reg) context.tpidr_el0,
                                options(nostack, preserves_flags)
                            );
                        }
                        stage_fp_state_to_trapframe(tf, &context);
                    })
                    .is_err()
                {
                    blocked_syscall_return_fail_stop();
                }
                if !completed.finish_local_return(baseline) {
                    blocked_syscall_return_fail_stop();
                }
                return;
            }
            Ok(BlockedReturnProbeV1::RegistrationChanged) => continue,
            Ok(BlockedReturnProbeV1::Pending(pending)) => pending,
            Err(error) if error.is_contended() => {
                wait_for_registered_notification();
                continue;
            }
            Err(error) => crate::stop::kernel_stop(
                abi::stop_record::StopClass::Invariant,
                crate::stop::ContextStopReason::DirectDispatch,
                &[abi::stop_record::HeldV1::new(
                    abi::stop_record::held_key::STATUS,
                    error.stop_detail(),
                )],
            ),
        };
        let target = preferred_target(pending.snapshot());
        let outcome = switch_from_registered_wait_with(
            tf,
            || {
                crate::sched::blocked_wait_dispatch_core::select_optional_preferred_target(
                    target,
                    crate::sched::arch::select_runnable_preferred_target,
                    crate::sched::arch::pull_next_dispatch,
                )
            },
            || crate::sched::waitset::prepare_blocked_return_dispatch(&pending),
        );
        // No registered operation pin, resume lock, selected owner, or writer
        // may cross WFI. Only successful publication transfers execution.
        drop(pending);
        match outcome {
            Ok(RegisteredWaitDispatchStepV1::Switched) => return,
            Ok(RegisteredWaitDispatchStepV1::AlreadyReady) => continue,
            Ok(RegisteredWaitDispatchStepV1::Empty) => wait_for_wake_after(wake_sequence),
            Err(error) if error.is_contended() => wait_for_registered_notification(),
            Err(error) => {
                use crate::stop::{ContextStopReason, held};
                use abi::stop_record::{StopClass, held_key as key};
                let (phase, code, site) = error.stop_detail();
                crate::stop::kernel_stop(
                    StopClass::Invariant,
                    ContextStopReason::DirectDispatch,
                    &[
                        held(key::PID, u64::from(pid)),
                        held(key::ROOT, identity.root),
                        held(key::PHASE, phase),
                        held(key::CODE, code),
                        held(key::SITE, site),
                        held(key::ERRNO, error.errno() as u64),
                        held(key::EXPECTED, u64::from(target.unwrap_or(0))),
                    ],
                );
            }
        }
    }
}

#[cfg(any(test, kagiroi_linux_personality_active))]
#[inline(never)]
#[track_caller]
fn blocked_syscall_return_fail_stop() -> ! {
    // Exact ELF PC/LR retains this terminal boundary. Error detail is not
    // fabricated into a fork/config receipt or returned with an owned request.
    direct_dispatch_fail_stop()
}

#[inline(always)]
pub(crate) fn wait_for_interrupt_preserving_exception_return() {
    wait_preserving_exception_return::<false>();
}

#[cfg(any(test, kagiroi_linux_personality_active))]
#[inline(always)]
fn wait_for_registered_notification() {
    wait_preserving_exception_return::<true>();
}

/// Wait for a wake publication newer than `observed` (sampled before the
/// caller's negative probe and selection) or for this core's next interrupt.
/// The core first polls its own sequence without taking a lock or a trap, then
/// enters WFI with interrupts masked, so a publication that arrives between
/// the final check and WFI is still pending and ends the wait at once. A WFI
/// that completes with neither a publication nor an interrupt is entered
/// again only within the bounded retry loop. The caller repeats its exact probe after every return; nothing
/// is completed here.
pub(crate) fn wait_for_wake_after(observed: u64) {
    let core_id = crate::arch::aarch64::cpu::current_core_id();
    unsafe {
        let mut daif = 0u64;
        let mut elr = 0u64;
        let mut spsr = 0u64;
        asm!(
            "mrs {daif}, daif",
            "mrs {elr}, elr_el1",
            "mrs {spsr}, spsr_el1",
            daif = out(reg) daif,
            elr = out(reg) elr,
            spsr = out(reg) spsr,
            options(nostack, preserves_flags)
        );
        const DAIF_I_BIT: u64 = 1 << 7;
        // Same masked EL1 exception-return frontier as the wait above.
        if (daif & DAIF_I_BIT) == 0 {
            direct_dispatch_fail_stop();
        }
        // Polling for the wake and WFI are both waiting, not execution.
        crate::sched::arch::pause_cpu_time();
        // This core has nothing to run: write queued serial output first.
        // The caller repeats its probe after every return, so work published
        // meanwhile is found before the next pass.
        if crate::arch::aarch64::uart::uart_drain_idle() {
            crate::sched::arch::resume_cpu_time();
            return;
        }
        let spin_until = crate::sched::arch::wait_wake_spin_deadline(core_id);
        let mut published = false;
        // From here a publication for an unheld PID may claim this core
        // instead of advancing every core's sequence.
        crate::sched::arch::wait_wake_begin(core_id);
        asm!("msr daifclr, #0b0010", options(nostack, preserves_flags));
        loop {
            if crate::sched::arch::wait_wake_sequence(core_id) != observed {
                published = true;
                break;
            }
            let now: u64;
            asm!("mrs {now}, cntvct_el0", now = out(reg) now, options(nomem, nostack, preserves_flags));
            if now >= spin_until {
                break;
            }
            core::hint::spin_loop();
        }
        asm!("msr daifset, #0b0010", options(nostack, preserves_flags));
        if published {
            crate::sched::arch::extend_wait_wake_spin(core_id);
        } else {
            let interrupts = crate::sched::arch::wait_wake_interrupts(core_id);
            // A spurious WFI may finish without a delivered IRQ. Bound those
            // retries so the caller regularly rechecks its exact wait state.
            for _ in 0..8 {
                if crate::sched::arch::wait_wake_begin_sleep(core_id, observed) {
                    // A pending interrupt ends WFI although it is masked here.
                    asm!("wfi", options(nostack, preserves_flags));
                }
                crate::sched::arch::wait_wake_end_sleep(core_id);
                // Take the pending interrupt at this frontier, then mask again.
                asm!(
                    "msr daifclr, #0b0010",
                    "isb",
                    "msr daifset, #0b0010",
                    options(nostack, preserves_flags)
                );
                if crate::sched::arch::wait_wake_sequence(core_id) != observed
                    || crate::sched::arch::wait_wake_interrupts(core_id) != interrupts
                {
                    break;
                }
            }
            if crate::sched::arch::wait_wake_sequence(core_id) != observed {
                crate::sched::arch::extend_wait_wake_spin(core_id);
            }
        }
        crate::sched::arch::wait_wake_end(core_id);
        asm!("msr daif, {daif}", daif = in(reg) daif, options(nostack, preserves_flags));
        asm!(
            "msr elr_el1, {elr}",
            "msr spsr_el1, {spsr}",
            elr = in(reg) elr,
            spsr = in(reg) spsr,
            options(nostack, preserves_flags)
        );
    }
    crate::sched::arch::resume_cpu_time();
}

#[inline(always)]
fn wait_preserving_exception_return<const ACCEPT_EVENT: bool>() {
    unsafe {
        let mut daif = 0u64;
        let mut elr = 0u64;
        let mut spsr = 0u64;
        asm!(
            "mrs {daif}, daif",
            "mrs {elr}, elr_el1",
            "mrs {spsr}, spsr_el1",
            daif = out(reg) daif,
            elr = out(reg) elr,
            spsr = out(reg) spsr,
            options(nostack, preserves_flags)
        );
        const DAIF_I_BIT: u64 = 1 << 7;
        // The caller owns a masked EL1 exception-return frontier. Allowing
        // an already-unmasked caller would race both capture and restore.
        if (daif & DAIF_I_BIT) == 0 {
            direct_dispatch_fail_stop();
        }
        crate::sched::arch::pause_cpu_time();
        asm!("msr daifclr, #0b0010", options(nostack, preserves_flags));
        if ACCEPT_EVENT {
            // An event may already be latched. Spurious events only cause the
            // caller to recheck its exact registration, never to return to EL0.
            asm!("wfe", options(nostack, preserves_flags));
        } else {
            asm!("wfi", options(nostack, preserves_flags));
        }
        asm!("msr daif, {daif}", daif = in(reg) daif, options(nostack, preserves_flags));
        asm!(
            "msr elr_el1, {elr}",
            "msr spsr_el1, {spsr}",
            elr = in(reg) elr,
            spsr = in(reg) spsr,
            options(nostack, preserves_flags)
        );
    }
    crate::sched::arch::resume_cpu_time();
}

/// Retire the ambient current identity once, then remain inside the typed
/// dispatch mechanism until a successor has been published. Empty or
/// transiently contended selection must never exception-return the retired
/// TrapFrame. The IRQ window preserves the interrupted EL0 return state until
/// the successful compositor replaces it with the successor state.
pub(crate) fn switch_after_current_retirement(tf: &mut TrapFrame) {
    crate::proc::clear_current_pid();
    // No identity remains on this core: replace the retired root before the
    // wait, so a retirement epoch can record this core as parked.
    if crate::arch::aarch64::paging::install_parked_ttbr0_for_idle_core() {
        let _ = crate::sched::execution_retirement::record_current_core_quiescence();
    }
    loop {
        match switch_to_next_dispatch(tf) {
            Ok(SwitchToNextDispatchOutcomeV1::Switched { .. }) => return,
            Ok(SwitchToNextDispatchOutcomeV1::Empty) | Err(_) => {
                wait_for_interrupt_preserving_exception_return();
            }
        }
    }
}

/// Retirement safe point immediately before an exception return, used by the
/// IRQ path after EOI and the synchronous EL0 path after dispatch. A frame
/// that returns to EL0 as a member of the published retirement epoch never
/// resumes it here: it switches to a non-member successor (the member stays
/// runnable, so an aborted epoch resumes it) or parks this core. Any other
/// core records its quiescence; a rejected record (a member still executing
/// in EL1, or another root installed) grants nothing.
pub(crate) fn retirement_safe_point_before_exception_return(core: usize, tf: &mut TrapFrame) {
    // From a timer IRQ this core's timer is off until the return frontier;
    // the retirement and successor waits below need its periodic interrupt.
    crate::arch::aarch64::irq::arm_disabled_timer_for_return_window_wait_v1();
    loop {
        let (spsr, elr): (u64, u64);
        unsafe {
            asm!(
                "mrs {spsr}, spsr_el1",
                "mrs {elr}, elr_el1",
                spsr = out(reg) spsr,
                elr = out(reg) elr,
                options(nostack, preserves_flags)
            );
        }
        let current = crate::proc::current_pid_for_core(core).unwrap_or(0);
        if current == 0 && crate::sched::execution_retirement::retirement_epoch_published() {
            // An idle secondary still holding its boot root moves to the
            // retirement park so it can record parked quiescence below.
            let _ =
                crate::arch::aarch64::entry::convert_secondary_park_for_retirement(core, spsr, elr);
        }
        if spsr & 0xF == 0
            && current != 0
            && crate::sched::execution_retirement::published_retirement_member_exact(current)
        {
            // A dispatch can publish a counted EL0 reader before this final
            // check. A revoked selection never reaches ERET, so there is no
            // later entry to retire it. Keep both identities until withdrawn.
            if !super::super::exception::withdraw_unexecuted_return(current) {
                wait_for_interrupt_preserving_exception_return();
                continue;
            }
            if !matches!(
                switch_to_next_dispatch(tf),
                Ok(SwitchToNextDispatchOutcomeV1::Switched { .. })
            ) {
                park_core_for_revoked_current(core, current, tf);
                return;
            }
            continue;
        }
        #[cfg(kagiroi_linux_personality_active)]
        if spsr & 0x1f == 0
            && crate::proc::thread_exit::before_linux_user_return(current, tf, spsr, || {
                super::super::exception::withdraw_unexecuted_return(current)
            })
        {
            continue;
        }
        // An execution can select a different CPU while it is running,
        // or continue another thread's frame on its behalf. Preserve the
        // precise EL0 return registers, publish a real runnable source, and
        // leave this core before executing another user instruction.
        #[cfg(kagiroi_linux_personality_active)]
        if spsr & 0x1f == 0
            && current != 0
            && crate::sched::config::selection_excludes_core(current, core)
        {
            if !super::super::exception::withdraw_unexecuted_return(current)
                || !save_user_context(current, tf)
                || matches!(
                    crate::sched::arch::wake_pid_with_outcome(current),
                    crate::sched::timer_wake_core::WakePublicationV1::Rejected(_)
                )
            {
                wait_for_interrupt_preserving_exception_return();
                continue;
            }
            park_core_with_saved_context(core);
            return;
        }
        break;
    }
    let _ = crate::sched::execution_retirement::record_current_core_quiescence();
}

/// Retirement park for an EL0-origin interrupt whose current member was
/// revoked while no non-member successor is selectable. The member's EL0
/// context is saved first, so an aborted epoch resumes it exactly. Current is
/// then cleared, the permanent parked root installed and quiescence recorded,
/// and the interrupt returns into the EL1 idle loop; the next timer tick
/// dispatches from there through the retirement park. It never returns to the
/// member, so a context that cannot be saved is terminal.
pub(crate) fn park_core_for_revoked_current(core: usize, pid: u32, tf: &mut TrapFrame) {
    if crate::proc::current_pid_for_core(core) != Some(pid) || !save_user_context(pid, tf) {
        direct_dispatch_fail_stop();
    }
    park_core_with_saved_context(core);
}

/// The outgoing context is saved and its resume source is durable.
/// Clearing current publishes the release to other eligible cores.
fn park_core_with_saved_context(core: usize) {
    crate::proc::clear_current_pid();
    if !crate::arch::aarch64::paging::install_parked_ttbr0_for_idle_core() {
        direct_dispatch_fail_stop();
    }
    let _ = crate::sched::execution_retirement::record_current_core_quiescence();
    let Some(idle_entry) = crate::arch::aarch64::entry::arm_retirement_park(core) else {
        direct_dispatch_fail_stop();
    };
    crate::stop::stamp_progress(abi::stop_record::ProgressPhase::Idle, None);
    // EL1h with only IRQs open; SP_EL1 resumes at this entry's stack top.
    const SPSR_EL1H_IRQ_OPEN: u64 = 0x5 | (1 << 9) | (1 << 8) | (1 << 6);
    unsafe {
        asm!(
            "msr elr_el1, {pc}",
            "msr spsr_el1, {psr}",
            pc = in(reg) idle_entry,
            psr = in(reg) SPSR_EL1H_IRQ_OPEN,
            options(nostack, preserves_flags)
        );
    }
}

fn switch_to_selected_dispatch(
    owner: crate::sched::arch::SelectedDispatchV1,
    tf: &mut TrapFrame,
    predecessor: DirectDispatchPredecessorV1,
) -> Result<DirectDispatchLocalReceiptV1, DirectDispatchPreparationErrorV1> {
    let prepared = prepare_selected_dispatch(owner, tf, predecessor)?;
    let queue_seal = prepared
        .bookkeeping
        .seal_run_queue_predecessor()
        .map_err(|_| DirectDispatchPreparationErrorV1::at(-abi::errno::EBUSY))?;
    let sealed = SealedDirectDispatchV1 {
        queue_seal,
        prepared,
    };
    Ok(commit_selected_dispatch_frontier(sealed, tf))
}

/// A direct switch to `target_pid`. A target with a registered wait runs only
/// after that wait completes under resume exclusion (`prepare_resume`), as a
/// selected candidate does; a refused read of its blocked flag counts as
/// blocked (`may_hold_wait`). A wait that cannot complete yet answers -EAGAIN and
/// nothing is switched: the caller runs another execution or tries again.
pub(crate) fn switch_to_pid(target_pid: u32, tf: &mut TrapFrame) -> isize {
    use abi::errno::{EAGAIN, EINVAL};

    if target_pid == 0 {
        return -EINVAL;
    }
    // current_pid が未設定の場面（exit 直後など）では、現在文脈を保存しない。
    // DISPLAYOS_PID へフォールバックすると、faulting/exit 側の tf を誤保存し得る。
    let current_pid = crate::proc::current_pid().unwrap_or(0);
    if target_pid == current_pid {
        return 0;
    }
    let owner = match crate::sched::arch::select_direct_dispatch(target_pid) {
        Ok(owner) => owner,
        Err(error) => return error.direct_switch_errno(),
    };
    let Some(owner) = crate::sched::blocked_wait_dispatch_core::prepare_resume_with_selected_owner(
        owner,
        |owner| owner.revalidate_custody() && owner.peer_current_is_clear(),
        |owner| {
            !crate::sched::waitset::may_hold_wait(owner.pid())
                || crate::sched::waitset::prepare_resume(owner.pid())
        },
    ) else {
        return -EAGAIN;
    };
    match switch_to_selected_dispatch(owner, tf, DirectDispatchPredecessorV1::Existing(None)) {
        Ok(receipt)
            if receipt.pid == target_pid
                && !receipt.acceptance_eligible
                && !receipt.release_proof =>
        {
            0
        }
        Ok(_) => direct_dispatch_fail_stop(),
        Err(error) => match error.into_registered_wait_failure() {
            crate::sched::timed_wait_dispatch_core::TimedWaitDispatchFailureV1::Contended => {
                -EAGAIN
            }
            crate::sched::timed_wait_dispatch_core::TimedWaitDispatchFailureV1::Failed(errno) => {
                errno
            }
        },
    }
}

#[inline(always)]
fn copy_fp_state_from_trapframe(tf: &TrapFrame, ctx: &mut UserContext) {
    let base = tf as *const TrapFrame as *const u8;
    unsafe {
        ptr::copy_nonoverlapping(
            base.add(TF_FP_REGS_OFFSET),
            ctx.fp_regs.as_mut_ptr() as *mut u8,
            TF_FP_REGS_BYTES,
        );
        ctx.fpcr = (base.add(TF_FPCR_OFFSET) as *const u64).read_unaligned();
        ctx.fpsr = (base.add(TF_FPSR_OFFSET) as *const u64).read_unaligned();
    }
}

#[inline(always)]
fn stage_fp_state_to_trapframe(tf: &mut TrapFrame, ctx: &UserContext) {
    let base = tf as *mut TrapFrame as *mut u8;
    unsafe {
        ptr::copy_nonoverlapping(
            ctx.fp_regs.as_ptr() as *const u8,
            base.add(TF_FP_REGS_OFFSET),
            TF_FP_REGS_BYTES,
        );
        (base.add(TF_FPCR_OFFSET) as *mut u64).write_unaligned(ctx.fpcr);
        (base.add(TF_FPSR_OFFSET) as *mut u64).write_unaligned(ctx.fpsr);
    }
}

pub(crate) fn invalidate_context(pid: u32) {
    invalidate_user_context(pid);
}

/// Reversible context-writer reservation for one retained, unprepared image.
/// The Proc mutex is already held by the publisher. A contended context mutex
/// or revision pin rejects before Proc changes; neither becomes a silent reset.
pub(crate) struct PreparedInitialImageContextResetV1<'a> {
    // Abort the writer before unlocking its payload, including on early return.
    writer: Option<ContextTerminalRevisionWriterV1>,
    contexts: MutexGuard<'static, [UserContext; crate::proc::MAX_ENVS]>,
    generation_phase: u8,
    _generation: crate::sched::config::RuntimeGenerationOperationGuardV1,
    image: &'a crate::proc::initial_image::InitialImageMutationCustodyV1,
}

impl<'a> PreparedInitialImageContextResetV1<'a> {
    /// `Err(true)`: another processor is saving or restoring a context just
    /// now, and the same request may be asked again. `Err(false)` is final.
    pub(crate) fn prepare(
        image: &'a crate::proc::initial_image::InitialImageMutationCustodyV1,
    ) -> Result<Self, bool> {
        let pid = image.pid();
        let generation =
            crate::sched::config::begin_runtime_generation_operation(pid).ok_or(false)?;
        let contexts = USER_CONTEXTS.try_lock().ok_or(true)?;
        let context = contexts.get(crate::proc::pid_index(pid)).ok_or(false)?;
        // Image preparation and architecture generation publication are
        // distinct: this syscall targets a visible generation whose image
        // remains CREATING, never a hidden RESERVED context.
        if context.owner_pid != pid || context.generation_phase != CONTEXT_GENERATION_ACTIVE {
            return Err(false);
        }
        let generation_phase = context.generation_phase;
        let writer = begin_user_context_write(pid, pid).ok_or(true)?;
        Ok(Self {
            writer: Some(writer),
            contexts,
            generation_phase,
            _generation: generation,
            image,
        })
    }

    pub(crate) fn commit_infallible(mut self) {
        let pid = self.image.pid();
        let context = &mut self.contexts[crate::proc::pid_index(pid)];
        if context.owner_pid != pid || context.generation_phase != self.generation_phase {
            context_terminal_fail_stop();
        }
        let writer = self
            .writer
            .take()
            .unwrap_or_else(|| context_terminal_fail_stop());
        *context = UserContext::empty();
        context.owner_pid = pid;
        context.generation_phase = self.generation_phase;
        writer.commit();
    }
}
