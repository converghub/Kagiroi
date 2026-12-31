//! A4.2 AArch64 clone origin
//! (`docs/plans/linux-process-lifecycle-transport-v1.md` section 7.2).
//!
//! The parent's trapped clone/clone3 is captured here: its frame is saved at
//! an exact user-context revision, a closed child PID is reserved, the
//! Kernel-built offer is published to the resident lifecycle endpoint, and
//! the parent parks in the canonical registered wait until exactly one
//! result resumes it with the child TID or a negative errno. No Linux flag
//! is interpreted here. Syscalls 220/435 enter `capture_thread_clone_v1`.
//!
//! Lock order: origin core, then custody, then waitset and lifecycle locks.
//! The resume handler only try-locks the origin, so it never inverts it.

use abi::execution_lifecycle_clone::{
    EXECUTION_CLONE_PAYLOAD_VERSION_V1, EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1,
    ExecutionLifecycleThreadClonePolicyPayloadV1,
};

use super::execution_clone_origin_core::{
    EXECUTION_CLONE_ORIGIN_CAPACITY_V1, ExecutionCloneCaptureV1, ExecutionCloneOriginPhaseV1,
    ExecutionCloneParentExitV1, ExecutionCloneParentResumeV1, ProductionExecutionCloneOriginCoreV1,
};
use super::execution_lifecycle_syscall::{
    ExecutionLifecycleSyscallErrorV1, publish_thread_clone_offer_v1,
};
use super::waitset::{BLOCK_REASON_EXECUTION_CLONE_ORIGIN, WaitsetDispatchRegistrationV1};
use crate::sync::Mutex;
use core::sync::atomic::{AtomicU32, Ordering};

/// Raw clone (220) or clone3 (435) arguments, copied without interpretation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct ExecutionCloneRawArgsV1 {
    pub raw_flags: u64,
    pub stack: u64,
    pub stack_size: u64,
    pub parent_tid_addr: u64,
    pub child_tid_addr: u64,
    pub tls: u64,
    pub pidfd_addr: u64,
    pub exit_signal: u64,
    pub set_tid_addr: u64,
    pub set_tid_size: u64,
    pub cgroup: u64,
}

/// The exact identity under which the parked parent's saved syscall result
/// is written when the capture resolves. `root_generation` is the parent's
/// published generation admission, or verified uncohorted for a parent
/// outside every generation cohort (a dynamically spawned Linux process); the
/// resume requires the same observation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct ParentResumeIdentityV1 {
    root: u64,
    address_revision: u64,
    root_generation: crate::proc::execution_address_identity::PinnedProcRootGenerationV1,
    address_space_incarnation: u64,
}

/// Move-only custody of one capture. The closed child PID stays reserved
/// until the clone build adopts it or the capture fails.
struct ExecutionCloneOriginCustodyV1 {
    parent_pid: u32,
    child: Option<crate::proc::ProcCloneChildPidReservationV1<'static>>,
    wait: WaitsetDispatchRegistrationV1,
    resume_identity: ParentResumeIdentityV1,
}

static PRODUCTION_EXECUTION_CLONE_ORIGIN_V1: Mutex<ProductionExecutionCloneOriginCoreV1> =
    Mutex::new(ProductionExecutionCloneOriginCoreV1::new());
static PRODUCTION_EXECUTION_CLONE_CUSTODY_V1: Mutex<
    [Option<ExecutionCloneOriginCustodyV1>; EXECUTION_CLONE_ORIGIN_CAPACITY_V1],
> = Mutex::new([const { None }; EXECUTION_CLONE_ORIGIN_CAPACITY_V1]);

/// Full PID of the parent parked by a capture in each PID slot, or 0. The
/// registered wait resume selector reads it without any lock, so a capture
/// never claims another wait's completion and never misses its own.
static PARKED_CLONE_PARENT_V1: [AtomicU32; crate::proc::MAX_ENVS] =
    [const { AtomicU32::new(0) }; crate::proc::MAX_ENVS];

fn mark_parked_clone_parent(parent_pid: u32) {
    if PARKED_CLONE_PARENT_V1[crate::proc::pid_index(parent_pid)]
        .compare_exchange(0, parent_pid, Ordering::AcqRel, Ordering::Acquire)
        .is_err()
    {
        clone_origin_fail_stop();
    }
}

fn clear_parked_clone_parent(parent_pid: u32) {
    let _ = PARKED_CLONE_PARENT_V1[crate::proc::pid_index(parent_pid)].compare_exchange(
        parent_pid,
        0,
        Ordering::AcqRel,
        Ordering::Acquire,
    );
}

fn clone_origin_fail_stop() -> ! {
    crate::arch::aarch64::usermode::context::fail_stop_scoped_ttbr0_transition()
}

fn capture_errno(error: ExecutionLifecycleSyscallErrorV1) -> isize {
    use abi::errno::{EAGAIN, EINVAL, ENOMEM};
    match error {
        // Endpoint absent or retiring, mailbox full, a stale origin: the
        // parent may retry; there is no legacy fallback.
        ExecutionLifecycleSyscallErrorV1::Busy
        | ExecutionLifecycleSyscallErrorV1::Full
        | ExecutionLifecycleSyscallErrorV1::Stale
        | ExecutionLifecycleSyscallErrorV1::Duplicate
        | ExecutionLifecycleSyscallErrorV1::Empty => -EAGAIN,
        ExecutionLifecycleSyscallErrorV1::Invariant => -ENOMEM,
        ExecutionLifecycleSyscallErrorV1::InvalidArgument
        | ExecutionLifecycleSyscallErrorV1::CopyFault
        | ExecutionLifecycleSyscallErrorV1::PermissionDenied
        | ExecutionLifecycleSyscallErrorV1::Unsupported => -EINVAL,
    }
}

fn parent_resume_identity(parent_pid: u32) -> Option<ParentResumeIdentityV1> {
    let identity =
        crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(
            parent_pid,
        )?;
    let (root, address_space_incarnation) =
        crate::memory::mapping_lease::execution_address_identity_for_pid(parent_pid)?;
    use crate::proc::execution_address_identity::PinnedProcRootGenerationV1 as RootGeneration;
    let root_generation =
        match crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(
            identity,
        )?
        .root_generation_for_scope_exact()
        .ok()?
        {
            RootGeneration::VerifiedUncohorted => RootGeneration::VerifiedUncohorted,
            // The saved result is checked against the published admission.
            RootGeneration::PublishedAtAcquisition(_) => RootGeneration::PublishedAtAcquisition(
                crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_root(
                    parent_pid, root,
                )?
                .identity()
                .root_generation(),
            ),
        };
    (identity.pid == parent_pid
        && identity.root == root
        && root != 0
        && identity.address_revision != 0
        && address_space_incarnation != 0)
        .then_some(ParentResumeIdentityV1 {
            root,
            address_revision: identity.address_revision,
            root_generation,
            address_space_incarnation,
        })
}

/// Diagnostic only. A pre-reservation failure has no child PID. Keep the
/// first busy refusal separate from PID pressure and waitset observations.
pub(crate) fn clone_busy(parent: u32, child: u32, stage: u64, detail: u64) -> isize {
    use abi::execution_rejection::{Record, Site};
    let errno = -abi::errno::EBUSY;
    let record = Record::new(Site::CloneBusy, stage, super::arch::current_core_id())
        .value(5, u64::from(parent))
        .value(12, u64::from(child))
        .value(13, detail)
        .value(14, errno as u64);
    crate::proc::image_replacement_observer::timing::execution_rejection(record);
    errno
}

/// First actual refusal conversion, before the parent receives its result.
pub(crate) fn observe_clone_refusal(
    parent: u32,
    child: u32,
    stage: u64,
    detail: u64,
    errno: isize,
) -> isize {
    if errno == -abi::errno::EBUSY {
        clone_busy(parent, child, stage, detail);
    } else if errno == -abi::errno::EAGAIN {
        use abi::execution_rejection::{Record, Site};
        let record = Record::new(Site::CloneAdmission, stage, super::arch::current_core_id())
            .value(5, u64::from(parent))
            .value(12, u64::from(child))
            .value(13, detail)
            .value(14, errno as u64);
        crate::proc::image_replacement_observer::timing::execution_rejection(record);
    }
    errno
}

/// Captures the current parent's clone and parks it. `Ok(())` means the
/// parent is registered in its canonical wait (the trap return gate parks
/// it); `Err` is the parent's immediate negative errno, after every capture
/// effect has been undone.
pub(crate) fn capture_thread_clone_v1(
    tf: &crate::arch::aarch64::usermode::TrapFrame,
    parent_pid: u32,
    syscall_nr: u16,
    args: ExecutionCloneRawArgsV1,
) -> Result<(), isize> {
    use abi::errno::{EAGAIN, EPERM};

    if crate::proc::current_pid() != Some(parent_pid) {
        return Err(-EPERM);
    }
    let resume_identity =
        parent_resume_identity(parent_pid).ok_or_else(|| clone_busy(parent_pid, 0, 1, 0))?;
    let mut origin = PRODUCTION_EXECUTION_CLONE_ORIGIN_V1.lock();
    let mut custody = PRODUCTION_EXECUTION_CLONE_CUSTODY_V1.lock();
    reap_exited_clone_parents_locked(&mut origin, &mut custody);
    origin
        .admits_parent(parent_pid)
        .map_err(|_| observe_clone_refusal(parent_pid, 0, 1, 0, -EAGAIN))?;
    let free = custody
        .iter()
        .position(Option::is_none)
        .ok_or_else(|| observe_clone_refusal(parent_pid, 0, 2, 0, -EAGAIN))?;

    let revision =
        crate::arch::aarch64::usermode::context::prepare_local_registered_syscall_context(
            parent_pid, tf,
        )
        .map_err(|error| clone_busy(parent_pid, 0, 2, error.stop_detail()))?;
    let cancel_local_return = || {
        if !super::waitset::cancel_local_registered_return(parent_pid, revision) {
            clone_origin_fail_stop();
        }
    };
    let child = match crate::proc::reserve_clone_child_pid() {
        Ok(child) => child,
        Err(_) => {
            cancel_local_return();
            return Err(observe_clone_refusal(parent_pid, 0, 3, 0, -EAGAIN));
        }
    };
    let child_pid = child.pid();
    let wait = match super::waitset::register_blocked_wait_dispatch(
        parent_pid,
        abi::waitset::WAITSET_EXECUTION_LIFECYCLE,
        None,
        BLOCK_REASON_EXECUTION_CLONE_ORIGIN,
    ) {
        Ok(wait) => wait,
        Err(error) => {
            child.abort();
            cancel_local_return();
            return Err(clone_busy(
                parent_pid,
                child_pid,
                3,
                u64::from(error.dispatch_wait_error_code()),
            ));
        }
    };
    let payload = ExecutionLifecycleThreadClonePolicyPayloadV1 {
        version: EXECUTION_CLONE_PAYLOAD_VERSION_V1,
        size: EXECUTION_LIFECYCLE_THREAD_CLONE_POLICY_PAYLOAD_SIZE_V1,
        flags: 0,
        syscall_nr,
        reserved0: 0,
        parent_pid,
        child_pid,
        reserved1: 0,
        raw_flags: args.raw_flags,
        stack: args.stack,
        stack_size: args.stack_size,
        parent_tid_addr: args.parent_tid_addr,
        child_tid_addr: args.child_tid_addr,
        tls: args.tls,
        pidfd_addr: args.pidfd_addr,
        exit_signal: args.exit_signal,
        set_tid_addr: args.set_tid_addr,
        set_tid_size: args.set_tid_size,
        cgroup: args.cgroup,
        parent_root: resume_identity.root,
        parent_address_space_incarnation: resume_identity.address_space_incarnation,
        parent_address_revision: resume_identity.address_revision,
        parent_trap_generation: revision,
        reserved2: [0; 16],
    };
    let published = match publish_thread_clone_offer_v1(payload) {
        Ok(published) => published,
        Err(error) => {
            // Nothing was published: undo the registration, the child PID
            // and the saved-return marker, in that order.
            super::waitset::complete_local_registered_wait(
                parent_pid,
                &wait,
                BLOCK_REASON_EXECUTION_CLONE_ORIGIN,
                |_| (),
            )
            .unwrap_or_else(|_| clone_origin_fail_stop());
            child.abort();
            cancel_local_return();
            return Err(observe_clone_refusal(
                parent_pid,
                child_pid,
                4,
                0,
                capture_errno(error),
            ));
        }
    };
    // The admission check above reserved this record; a published offer
    // without its capture would strand the parked parent.
    origin
        .capture(
            ExecutionCloneCaptureV1 {
                parent_pid,
                child_pid,
                parent_context_revision: revision,
                parent_root: resume_identity.root,
                parent_address_space_incarnation: resume_identity.address_space_incarnation,
                parent_address_revision: resume_identity.address_revision,
            },
            published.slot_index,
            published.slot_generation,
        )
        .unwrap_or_else(|_| clone_origin_fail_stop());
    custody[free] = Some(ExecutionCloneOriginCustodyV1 {
        parent_pid,
        child: Some(child),
        wait,
        resume_identity,
    });
    mark_parked_clone_parent(parent_pid);
    drop(custody);
    drop(origin);
    published.notify();
    Ok(())
}

/// Captures of exactly exited parents (no longer visible in the ProcTable):
/// a parked capture is retired with its custody, releasing the reserved
/// closed child PID; an executing one is orphaned, and its execution frees
/// the record when it ends. Runs under the origin and custody locks.
fn reap_exited_clone_parents_locked(
    origin: &mut ProductionExecutionCloneOriginCoreV1,
    custody: &mut [Option<ExecutionCloneOriginCustodyV1>; EXECUTION_CLONE_ORIGIN_CAPACITY_V1],
) {
    let mut exited = [0u32; EXECUTION_CLONE_ORIGIN_CAPACITY_V1];
    let mut count = 0;
    {
        let table = crate::proc::PROC_TABLE.lock();
        for parent_pid in origin.parents() {
            if table.get_opt(parent_pid).is_none() {
                exited[count] = parent_pid;
                count += 1;
            }
        }
    }
    for parent_pid in exited[..count].iter().copied() {
        let retired = match origin.retire_exited_parent(parent_pid) {
            Ok(ExecutionCloneParentExitV1::Retired(_)) => true,
            Ok(ExecutionCloneParentExitV1::Orphaned) => false,
            Err(_) => continue,
        };
        clear_parked_clone_parent(parent_pid);
        let entry = custody
            .iter_mut()
            .find(|entry| {
                entry
                    .as_ref()
                    .is_some_and(|entry| entry.parent_pid == parent_pid)
            })
            .and_then(Option::take);
        if let Some(entry) = entry
            && let Some(child) = entry.child
        {
            if !retired {
                clone_origin_fail_stop();
            }
            child.abort();
        }
    }
}

/// Whether this parked PID is owned by a clone capture. The registered wait
/// resume selector uses it so a capture never takes a generic completion.
pub(crate) fn has_pending_clone_origin(pid: u32) -> bool {
    pid != 0 && PARKED_CLONE_PARENT_V1[crate::proc::pid_index(pid)].load(Ordering::Acquire) == pid
}

/// Registered wait resume handler. Delivers the single resolved result into
/// the parent's saved syscall return and frees the capture; an unresolved or
/// contended capture stays owned (`false`).
pub(crate) fn prepare_clone_origin_resume(pid: u32) -> bool {
    let Some(mut origin) = PRODUCTION_EXECUTION_CLONE_ORIGIN_V1.try_lock() else {
        return false;
    };
    let Some(record) = origin.record(pid) else {
        return false;
    };
    let ExecutionCloneOriginPhaseV1::Resolved(resume) = record.phase else {
        return false;
    };
    let mut custody = PRODUCTION_EXECUTION_CLONE_CUSTODY_V1.lock();
    let index = custody
        .iter()
        .position(|entry| entry.as_ref().is_some_and(|entry| entry.parent_pid == pid))
        .unwrap_or_else(|| clone_origin_fail_stop());
    let (wait, identity) = custody[index]
        .as_ref()
        .map(|entry| (entry.wait, entry.resume_identity))
        .unwrap_or_else(|| clone_origin_fail_stop());
    let value = match resume {
        ExecutionCloneParentResumeV1::ChildTid(tid) => u64::from(tid),
        ExecutionCloneParentResumeV1::Errno(errno) => i64::from(errno) as u64,
    };
    let completed = super::waitset::try_registered_wait_completion(
        pid,
        Some(&wait),
        BLOCK_REASON_EXECUTION_CLONE_ORIGIN,
        |view| {
            let result =
                crate::arch::aarch64::usermode::context::prepare_saved_syscall_result_exact(
                    crate::proc::execution_address_identity::ProcExecutionAddressIdentityV1 {
                        pid,
                        root: identity.root,
                        address_revision: identity.address_revision,
                    },
                    identity.root_generation,
                    identity.address_space_incarnation,
                    value,
                    view,
                )?;
            // Publish the result before the same wait writer clears the
            // blocked configuration.
            result.commit_infallible();
            let _ = view.pop_ready(abi::waitset::WAITSET_EXECUTION_LIFECYCLE);
            Some(())
        },
    );
    if !matches!(completed, Ok(Some(()))) {
        return false;
    }
    let taken = origin
        .take_parent_resume(pid)
        .unwrap_or_else(|_| clone_origin_fail_stop());
    if taken != resume {
        clone_origin_fail_stop();
    }
    let entry = custody[index]
        .take()
        .unwrap_or_else(|| clone_origin_fail_stop());
    clear_parked_clone_parent(pid);
    drop(custody);
    drop(origin);
    // A resolved capture no longer holds the child PID: a failed one
    // releases it here, an admitted one was adopted by its build.
    if let Some(child) = entry.child {
        child.abort();
    }
    crate::sched::perf::record_wait_wakeup(abi::waitset::WAITSET_EXECUTION_LIFECYCLE);
    true
}

/// Resolves a capture before admission with a negative errno (a reject,
/// an invalidation or an executor failure) and wakes the parked parent.
pub(crate) fn fail_clone_capture_v1(
    parent_pid: u32,
    child_pid: u32,
    errno: i32,
) -> Result<(), super::execution_clone_origin_core::ExecutionCloneOriginErrorV1> {
    PRODUCTION_EXECUTION_CLONE_ORIGIN_V1
        .lock()
        .fail(parent_pid, child_pid, errno)?;
    resume_parked_parent(parent_pid);
    Ok(())
}

/// The Kernel-internal creator takes one exact capture for execution: the
/// captured facts and the reserved closed child PID move to the caller, and
/// no second decision can enter the capture.
pub(crate) fn begin_clone_execution_v1(
    parent_pid: u32,
    child_pid: u32,
    lifecycle_slot_index: usize,
    lifecycle_slot_generation: u64,
) -> Result<
    (
        ExecutionCloneCaptureV1,
        crate::proc::ProcCloneChildPidReservationV1<'static>,
    ),
    isize,
> {
    let mut origin = PRODUCTION_EXECUTION_CLONE_ORIGIN_V1.lock();
    let capture = origin
        .begin_execution(
            parent_pid,
            child_pid,
            lifecycle_slot_index,
            lifecycle_slot_generation,
        )
        .map_err(|_| -abi::errno::ESRCH)?;
    let child = PRODUCTION_EXECUTION_CLONE_CUSTODY_V1
        .lock()
        .iter_mut()
        .flatten()
        .find(|entry| entry.parent_pid == parent_pid)
        .and_then(|entry| entry.child.take())
        .unwrap_or_else(|| clone_origin_fail_stop());
    Ok((capture, child))
}

/// Before the commit that lets a vfork child run: the child finds its parent
/// (`vfork_parent_of_v1`) from its first instruction. Until this was so, a
/// name it asked for before the admission below was refused as a stranger's.
pub(crate) fn announce_vfork_child_v1(parent_pid: u32, child_pid: u32) {
    PRODUCTION_EXECUTION_CLONE_ORIGIN_V1
        .lock()
        .announce_vfork_child(parent_pid, child_pid)
        .unwrap_or_else(|_| clone_origin_fail_stop());
}

/// Admission resolves the executing capture; a non-vfork parent resumes with
/// the child TID now, a vfork parent stays parked for its child's exec/exit.
pub(crate) fn admit_clone_capture_v1(
    parent_pid: u32,
    child_pid: u32,
    child_tid: u32,
    vfork_parent: bool,
) {
    let resume = PRODUCTION_EXECUTION_CLONE_ORIGIN_V1
        .lock()
        .admit(parent_pid, child_pid, child_tid, vfork_parent)
        .unwrap_or_else(|_| clone_origin_fail_stop());
    if resume {
        resume_parked_parent(parent_pid);
    }
}

/// An executing capture that cannot admit: the parent resumes with `errno`.
pub(crate) fn resolve_failed_clone_execution_v1(parent_pid: u32, child_pid: u32, errno: isize) {
    let errno = i32::try_from(errno)
        .ok()
        .filter(|errno| *errno < 0)
        .unwrap_or(-(abi::errno::EIO as i32));
    fail_clone_capture_v1(parent_pid, child_pid, errno)
        .unwrap_or_else(|_| clone_origin_fail_stop());
}

/// The source of a registered image request. A shared child borrows the
/// physical root's allocator generation. Its own PID has no selector until
/// it has a private image. The parked caller can itself be a shared thread.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub(crate) enum ImageExecutionSourceV1 {
    Owned(crate::proc::unpublished_generation::ExecutionGenerationAdmissionBindingV1),
    Shared {
        child: u32,
        parent: u32,
        owner_pid: u32,
        root: u64,
        incarnation: u64,
        root_generation: u64,
    },
}

impl ImageExecutionSourceV1 {
    pub(crate) fn capture(pid: u32, root: u64, incarnation: u64) -> Option<Self> {
        use crate::proc::unpublished_generation::published_execution_generation_admission_for_pid_root as admission;
        if let Some(own) = admission(pid, root) {
            return Some(Self::Owned(own));
        }
        let parent = {
            let origin = PRODUCTION_EXECUTION_CLONE_ORIGIN_V1.lock();
            let parent = origin.vfork_parent_of(pid)?;
            let custody = PRODUCTION_EXECUTION_CLONE_CUSTODY_V1.lock();
            let parked = custody
                .iter()
                .flatten()
                .find(|entry| entry.parent_pid == parent)?;
            if parked.resume_identity.root != root
                || parked.resume_identity.address_space_incarnation != incarnation
            {
                return None;
            }
            parent
        };
        let owner_pid = crate::memory::proc_mem::shared_vm_owner_for_pid(pid);
        if owner_pid == pid
            || owner_pid != crate::memory::proc_mem::shared_vm_owner_for_pid(parent)
            || crate::memory::mapping_lease::execution_address_identity_for_pid(parent)
                != Some((root, incarnation))
            || crate::memory::mapping_lease::execution_address_identity_for_pid(owner_pid)
                != Some((root, incarnation))
        {
            return None;
        }
        let identity =
            crate::proc::execution_address_identity::proc_execution_address_identity_for_pid(pid)?;
        if identity.root != root
            || crate::memory::mapping_lease::execution_address_identity_for_pid(pid)
                != Some((root, incarnation))
        {
            return None;
        }
        let pin =
            crate::proc::execution_address_identity::pin_proc_execution_address_identity_exact(
                identity,
            )?;
        if pin.root_generation_for_scope_exact().ok()? != crate::proc::execution_address_identity::PinnedProcRootGenerationV1::VerifiedUncohorted {
            return None;
        }
        let root_generation =
            crate::arch::aarch64::paging::translation_root_generation_for_pin(&pin)?;
        Some(Self::Shared {
            child: pid,
            parent,
            owner_pid,
            root,
            incarnation,
            root_generation,
        })
    }

    pub(crate) fn root_generation(self) -> u64 {
        match self {
            Self::Owned(owner) => owner.identity().root_generation(),
            Self::Shared {
                root_generation, ..
            } => root_generation,
        }
    }

    pub(crate) fn current(self, pid: u32, root: u64, incarnation: u64) -> bool {
        Self::capture(pid, root, incarnation) == Some(self)
    }
}

/// A committed split releases only the capture for this exact full-PID pair.
pub(crate) fn release_image_parent_exact(parent: u32, child: u32) {
    let mut origin = PRODUCTION_EXECUTION_CLONE_ORIGIN_V1.lock();
    if origin.vfork_parent_of(child) != Some(parent) {
        return;
    }
    if origin.parked_vfork_parent_of(child).is_none() {
        // The admission has not parked it yet, and resumes it instead.
        origin.note_early_child_completion(child);
        return;
    }
    origin
        .release_vfork_parent(parent, child)
        .unwrap_or_else(|_| clone_origin_fail_stop());
    drop(origin);
    resume_parked_parent(parent);
}

/// The parent of vfork child `child_pid`, while it waits for the child.
pub(crate) fn vfork_parent_of_v1(child_pid: u32) -> Option<u32> {
    PRODUCTION_EXECUTION_CLONE_ORIGIN_V1
        .lock()
        .vfork_parent_of(child_pid)
}

/// A vfork child's exec or exit releases its parked parent with the child
/// TID (section 7.2, decision 4). A PID with no vfork-parked parent is
/// ignored, so every exit and exec may report here; returns whether a
/// parent was released.
pub(crate) fn release_vfork_parent_for_child_v1(child_pid: u32) -> bool {
    let parent_pid = {
        let mut origin = PRODUCTION_EXECUTION_CLONE_ORIGIN_V1.lock();
        let Some(parent_pid) = origin.parked_vfork_parent_of(child_pid) else {
            origin.note_early_child_completion(child_pid);
            return false;
        };
        origin
            .release_vfork_parent(parent_pid, child_pid)
            .unwrap_or_else(|_| clone_origin_fail_stop());
        parent_pid
    };
    resume_parked_parent(parent_pid);
    true
}

/// Signals and wakes the parked parent after its capture resolved, with no
/// origin lock held. The parent's own resume handler writes the result.
fn resume_parked_parent(parent_pid: u32) {
    if let super::waitset::WaitsetAccessOutcomeV1::Applied(()) =
        super::waitset::signal_exact(parent_pid, abi::waitset::WAITSET_EXECUTION_LIFECYCLE)
    {
        let _ = super::waitset::prepare_resume(parent_pid);
        crate::sched::wake_pid(parent_pid);
    }
}

#[cfg(kagiroi_linux_personality_active)]
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct LinuxCloneArgs {
    flags: u64,
    pidfd: u64,
    child_tid: u64,
    parent_tid: u64,
    exit_signal: u64,
    stack: u64,
    stack_size: u64,
    tls: u64,
    set_tid: u64,
    set_tid_size: u64,
    cgroup: u64,
}

#[cfg(kagiroi_linux_personality_active)]
fn read_clone3_args(ptr: u64, size: u64) -> Result<LinuxCloneArgs, isize> {
    use abi::errno::{EFAULT, EINVAL};

    if ptr == 0 {
        return Err(-EFAULT);
    }
    let min_len = core::mem::size_of::<u64>() * 8;
    if size < min_len as u64 {
        return Err(-EINVAL);
    }
    let mut raw = [0u8; core::mem::size_of::<LinuxCloneArgs>()];
    let take = core::cmp::min(size as usize, raw.len());
    // clone3 has not taken a thread, descriptor, or memory-change lock yet.
    // A concurrent address writer can finish before we capture these bytes.
    crate::memory::io_copy::read_current(435, ptr, &mut raw[..take])?;
    Ok(unsafe { core::ptr::read_unaligned(raw.as_ptr() as *const LinuxCloneArgs) })
}

/// Capture only the existing clone forms. Their raw fields travel to the
/// registered lifecycle service without interpreting their Linux flags.
#[cfg(kagiroi_linux_personality_active)]
pub(crate) fn capture_from_trap(
    tf: &mut crate::arch::aarch64::usermode::TrapFrame,
    pid: u32,
    nr: usize,
) -> bool {
    let result = (|| {
        let args = match nr {
            220 => ExecutionCloneRawArgsV1 {
                raw_flags: tf.x(0),
                stack: tf.x(1),
                parent_tid_addr: tf.x(2),
                tls: tf.x(3),
                child_tid_addr: tf.x(4),
                ..Default::default()
            },
            435 => {
                let args = read_clone3_args(tf.x(0), tf.x(1))?;
                ExecutionCloneRawArgsV1 {
                    raw_flags: args.flags,
                    stack: args.stack,
                    stack_size: args.stack_size,
                    parent_tid_addr: args.parent_tid,
                    child_tid_addr: args.child_tid,
                    tls: args.tls,
                    pidfd_addr: args.pidfd,
                    exit_signal: args.exit_signal,
                    set_tid_addr: args.set_tid,
                    set_tid_size: args.set_tid_size,
                    cgroup: args.cgroup,
                }
            }
            _ => return Err(-abi::errno::EINVAL),
        };
        capture_thread_clone_v1(tf, pid, nr as u16, args)
    })();
    if let Err(code) = result {
        tf.set_x(0, code as u64);
    }
    true
}
