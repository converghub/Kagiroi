//! Exact custody for an already published blocking wait. The real waitset
//! writer is supplied by the adapter; this core cannot mint one or consume a
//! wakeup/preemption event. Reasons are opaque, not Linux scheduling policy.
use super::timed_wait_dispatch_core::WaitRegistrationV1;

/// The adapter must supply real selected custody. It remains live across the
/// effectful resume callback and is returned without a scalar/reselection gap.
/// A rejected owner never enters the callback; every exit drops it exactly once.
#[cfg(any(not(test), feature = "host-registered-wait-contract"))]
pub(crate) fn prepare_resume_with_selected_owner<Owner>(
    owner: Owner,
    exact_and_peer_clear: impl Fn(&Owner) -> bool,
    resume: impl FnOnce(&Owner) -> bool,
) -> Option<Owner> {
    if !exact_and_peer_clear(&owner) || !resume(&owner) || !exact_and_peer_clear(&owner) {
        return None;
    }
    Some(owner)
}

/// Generic completion of a blocked wait on behalf of its owner. A waiter that
/// is current on any core is still inside its own wait syscall: it observes the
/// published readiness and completes that wait itself. Completing it from
/// outside would rewrite the registration beneath its running poll, so such a
/// waiter is refused before `complete` runs. Nothing is retried here.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn complete_unowned_wait_unless_running(
    pid: u32,
    running_on_any_core: impl FnOnce(u32) -> bool,
    complete: impl FnOnce(u32) -> bool,
) -> bool {
    !running_on_any_core(pid) && complete(pid)
}

/// Why a directed (yield/handoff) dispatch of a selected Direct target stopped.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DirectedResumeRefusalV1 {
    /// Custody/peer-current exclusion failed, or the blocked wait could not
    /// be completed under the selection.
    Resume,
    /// The woken target could not be taken back as its run-queue source.
    RunnableSource,
    /// Reservation refused the target after its wait completed.
    Reservation,
}

/// Directed dispatch of a selected Direct target, in the IRQ path's order.
/// A blocked wait completes only under the selected custody with peer-current
/// exclusion. The owner then becomes the run-queue source, so a later refusal
/// drops a runnable owner (restored to the queue) instead of a Direct one that
/// would strand a consumed wait. Reservation is asked last because it rejects
/// every blocked PID: asking first would refuse every blocked target.
#[cfg_attr(
    not(target_arch = "aarch64"),
    allow(
        dead_code,
        reason = "only the aarch64 yield/handoff syscalls dispatch directly"
    )
)]
pub(crate) fn resume_selected_direct<Owner, Runnable>(
    owner: Owner,
    exact_and_peer_clear: impl Fn(&Owner) -> bool,
    resume: impl FnOnce(&Owner) -> bool,
    retain_runnable: impl FnOnce(Owner) -> Option<Runnable>,
    reservation_admits: impl FnOnce(&Runnable) -> bool,
) -> Result<Runnable, DirectedResumeRefusalV1> {
    if !exact_and_peer_clear(&owner) || !resume(&owner) || !exact_and_peer_clear(&owner) {
        return Err(DirectedResumeRefusalV1::Resume);
    }
    let runnable = retain_runnable(owner).ok_or(DirectedResumeRefusalV1::RunnableSource)?;
    if !reservation_admits(&runnable) {
        return Err(DirectedResumeRefusalV1::Reservation);
    }
    Ok(runnable)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[allow(
    dead_code,
    reason = "typed dispatch callsite migration is outside the scheduler custody slice"
)]
pub(crate) enum PullNextDispatchErrorV1 {
    InvalidDirectTarget,
    ExecutionIntroductionClosed,
    PidStateOperationClosed,
    CurrentPidChanged,
    /// Captured at the failed selection check, before dropping its source.
    SelectionCustodyLost {
        pid: u32,
        site: u16,
        check: u16,
    },
    /// Exact Direct selection retained custody, but the target became current
    /// on a peer. No hint/runqueue source has been taken at this boundary.
    DirectTargetRunningElsewhere,
    HintMailboxBusy,
    HintIdentityStale(u32),
    RunnableSourceInconsistent,
    WakePublicationPending,
    /// The exact run-queue owner word is set but no queue entry exists yet:
    /// a wake owns it before publication, or a peer selected dispatch holds
    /// the taken source until its commit/restore. Nothing was taken here.
    RunnableSourceInFlight,
    CoreAlreadyOwnsSelection,
    PidAlreadySelected,
    LedgerNonceExhausted,
}

/// Test the current caller and peer under the selection ledger before any
/// exact hint or queue entry is removed. The peer observation is meaningful
/// only after establishing that the calling core still owns this selection.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn admit_exact_source_take(
    custody_is_exact: bool,
    peer_running: impl FnOnce() -> bool,
) -> Result<(), PullNextDispatchErrorV1> {
    if !custody_is_exact {
        return Err(PullNextDispatchErrorV1::CurrentPidChanged);
    }
    if peer_running() {
        return Err(PullNextDispatchErrorV1::DirectTargetRunningElsewhere);
    }
    Ok(())
}

#[cfg(any(test, kagiroi_linux_personality_active))]
/// A preference is optional only at candidate selection, before dispatch.
/// These exact refusals own no removed hint/runqueue source. All custody,
/// source-identity, exhaustion and later publication failures remain errors.
/// This performs one canonical selection, never a retry of the preferred PID.
#[cfg(any(target_arch = "aarch64", test))]
pub(crate) fn select_optional_preferred_target<Owner>(
    preferred: Option<u32>,
    select_preferred: impl FnOnce(u32) -> Result<Option<Owner>, PullNextDispatchErrorV1>,
    select_next: impl FnOnce() -> Result<Option<Owner>, PullNextDispatchErrorV1>,
) -> Result<Option<Owner>, PullNextDispatchErrorV1> {
    let Some(target) = preferred else {
        return select_next();
    };
    match select_preferred(target) {
        Ok(Some(owner)) => Ok(Some(owner)),
        Ok(None) => select_next(),
        Err(
            PullNextDispatchErrorV1::InvalidDirectTarget
            | PullNextDispatchErrorV1::ExecutionIntroductionClosed
            | PullNextDispatchErrorV1::PidStateOperationClosed
            | PullNextDispatchErrorV1::DirectTargetRunningElsewhere
            | PullNextDispatchErrorV1::RunnableSourceInFlight,
        ) => select_next(),
        Err(error) => Err(error),
    }
}

impl PullNextDispatchErrorV1 {
    /// No source remains held on this edge. Only a peer-owned target or
    /// known pre-take contention permits a fresh direct selection.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) const fn direct_switch_errno(self) -> isize {
        match self {
            Self::InvalidDirectTarget => -abi::errno::EINVAL,
            Self::DirectTargetRunningElsewhere => -abi::errno::EAGAIN,
            error if error.is_registered_wait_contention() => -abi::errno::EAGAIN,
            _ => -abi::errno::EBUSY,
        }
    }

    /// These failures occur before source take. A peer can release the
    /// mailbox/PID claim; the caller retains its registered wait meanwhile.
    /// Same-core ownership, stale identities and exhausted nonces are errors.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) const fn is_registered_wait_contention(self) -> bool {
        matches!(
            self,
            Self::HintMailboxBusy
                | Self::PidAlreadySelected
                | Self::WakePublicationPending
                | Self::RunnableSourceInFlight
        )
    }

    /// Valid only before a candidate's source is taken. Another core may own
    /// this PID's selection; leave that exact source available and continue
    /// the bounded scan. Core-owner/invariant/exhaustion errors stay errors.
    #[cfg(any(test, target_arch = "aarch64"))]
    pub(crate) const fn skip_reason_before_source_take(self) -> Option<&'static str> {
        match self {
            Self::ExecutionIntroductionClosed => Some("execution_introduction_closed"),
            Self::PidStateOperationClosed => Some("pid_state_operation_closed"),
            Self::PidAlreadySelected => Some("pid_already_selected"),
            _ => None,
        }
    }
}

/// Readiness is only a resource notification. Consume the matching bits before
/// rearming the resource and doing real I/O, so a later producer cannot lose
/// its wake to a post-I/O pop. The adapter holds the exact registered writer;
/// this helper neither finishes a wait nor turns a notification into a value.
/// `io` returns a typed refusal when this context cannot run the waiter's I/O at all (its
/// address space is not enterable here, or pre-copy reader admission is
/// temporarily closed before any resource effect). That is not an I/O result: the
/// consumed bits are restored and the wait stays registered for a later
/// resumer, so a one-shot event such as EOF is neither lost nor rewritten.
/// A local initial probe must retain its recheck responsibility on Err; only
/// an actual EAGAIN permits transferring an unnotified registration.
/// Host lib tests reach the real adapter only with the registered-wait contract.
/// Its Kernel caller, the deferred blocking I/O of a Linux transfer, was
/// retired in stage 4b-3 (the libOS waits); the contract tests keep it.
#[cfg(all(test, feature = "host-registered-wait-contract"))]
pub(crate) fn probe_registered_io<E>(
    ready: u64,
    wait_mask: u64,
    initial_recheck: bool,
    consume: impl FnOnce(u64),
    rearm: impl FnOnce(),
    restore: impl FnOnce(u64),
    io: impl FnOnce() -> Result<isize, E>,
) -> Result<Option<isize>, E> {
    let matching = ready & wait_mask;
    if matching == 0 && !initial_recheck {
        return Ok(None);
    }
    consume(matching);
    rearm();
    let result = match io() {
        Ok(result) => result,
        Err(unavailable) => {
            restore(matching);
            return Err(unavailable);
        }
    };
    Ok((result != -abi::errno::EAGAIN).then_some(result))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RegisteredWaitResumeV1 {
    StateUnavailable,
    NotReady,
    Pending,
    Prepared,
}

/// The guard's single coherent input. Readiness is non-consuming; reasons
/// remain opaque and no protocol or scheduling policy is introduced here.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RegisteredWaitSnapshotV1 {
    pub blocked: bool,
    pub blocked_reason: u32,
    pub wait_mask: u64,
    pub ready_mask: u64,
    pub deadline_tick: u64,
}

impl RegisteredWaitSnapshotV1 {
    pub(crate) fn ready_or_expired(self, now_tick: u64) -> bool {
        self.wait_mask != 0
            && (self.ready_mask & self.wait_mask != 0
                || (self.wait_mask & abi::waitset::WAITSET_TIMER0 != 0
                    && self.blocked
                    && self.deadline_tick != 0
                    && now_tick >= self.deadline_tick))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct RegisteredWaitDecisionV1 {
    pub input: Result<RegisteredWaitSnapshotV1, u16>,
    pub decision_tick: u64,
    pub verdict: RegisteredWaitResumeV1,
}

/// Retain exactly the input that determined callback eligibility. Neither the
/// callback's mutations nor a later waitset query can rewrite this decision.
pub(crate) fn prepare_registered_wait_resume_from_snapshot(
    input: Result<RegisteredWaitSnapshotV1, u16>,
    decision_tick: u64,
    prepare: impl FnOnce() -> bool,
) -> RegisteredWaitDecisionV1 {
    let snapshot = input.ok();
    let verdict = prepare_registered_wait_resume(
        snapshot.map(|state| state.blocked),
        || snapshot.is_some_and(|state| state.ready_or_expired(decision_tick)),
        prepare,
    );
    RegisteredWaitDecisionV1 {
        input,
        decision_tick,
        verdict,
    }
}

/// The adapter supplies coherent, non-consuming waitset observations. A
/// blocked candidate cannot run a pending callback before its registered wake
/// or deadline. Unblocked pending work does not need a registered wait mask.
/// This core owns neither readiness nor runnable-source custody.
pub(crate) fn prepare_registered_wait_resume(
    blocked: Option<bool>,
    ready_or_expired: impl FnOnce() -> bool,
    prepare: impl FnOnce() -> bool,
) -> RegisteredWaitResumeV1 {
    let Some(blocked) = blocked else {
        return RegisteredWaitResumeV1::StateUnavailable;
    };
    if blocked && !ready_or_expired() {
        return RegisteredWaitResumeV1::NotReady;
    }
    if prepare() {
        RegisteredWaitResumeV1::Prepared
    } else {
        RegisteredWaitResumeV1::Pending
    }
}

#[derive(Clone, Copy)]
pub(crate) struct BlockedWaitStateV1 {
    pub blocked: bool,
    pub reason: u32,
    pub configuration: WaitRegistrationV1,
    pub ready_mask: u64,
}

#[must_use]
pub(crate) struct BlockedWaitDispatchCustodyV1<Writer> {
    pid: u32,
    _writer: Writer,
    _not_send_sync: core::marker::PhantomData<*mut ()>,
}
impl<Writer> BlockedWaitDispatchCustodyV1<Writer> {
    pub(crate) fn pid(&self) -> u32 {
        self.pid
    }
}
pub(crate) enum BlockedWaitDispatchAttemptV1<Writer> {
    Ready(BlockedWaitDispatchCustodyV1<Writer>),
    AlreadyReady,
}
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum BlockedWaitDispatchErrorV1<Error> {
    Acquisition(Error),
    InvalidState,
}

pub(crate) fn prepare_blocked_wait_dispatch<Writer, Error>(
    pid: u32,
    registration: WaitRegistrationV1,
    reason: u32,
    acquire: impl FnOnce() -> Result<Writer, Error>,
    read: impl FnOnce() -> BlockedWaitStateV1,
) -> Result<BlockedWaitDispatchAttemptV1<Writer>, BlockedWaitDispatchErrorV1<Error>> {
    prepare_blocked_wait_dispatch_with_notification(pid, registration, reason, false, acquire, read)
}

/// Only the waitset adapter's still-exact, owned callback-pending receipt may
/// choose this entry. A notification is retained for the next real completion
/// probe; it is not a syscall result or permission to exception-return.
#[cfg(any(not(test), feature = "host-registered-wait-contract"))]
pub(crate) fn prepare_callback_pending_dispatch<Writer, Error>(
    pid: u32,
    registration: WaitRegistrationV1,
    reason: u32,
    acquire: impl FnOnce() -> Result<Writer, Error>,
    read: impl FnOnce() -> BlockedWaitStateV1,
) -> Result<BlockedWaitDispatchAttemptV1<Writer>, BlockedWaitDispatchErrorV1<Error>> {
    prepare_blocked_wait_dispatch_with_notification(pid, registration, reason, true, acquire, read)
}

fn prepare_blocked_wait_dispatch_with_notification<Writer, Error>(
    pid: u32,
    registration: WaitRegistrationV1,
    reason: u32,
    callback_pending: bool,
    acquire: impl FnOnce() -> Result<Writer, Error>,
    read: impl FnOnce() -> BlockedWaitStateV1,
) -> Result<BlockedWaitDispatchAttemptV1<Writer>, BlockedWaitDispatchErrorV1<Error>> {
    use abi::waitset::WAITSET_TIMER0;
    if pid == 0
        || reason == 0
        || registration.wait_mask == 0
        || (registration.wait_mask & !WAITSET_TIMER0 == 0 && registration.deadline_tick == 0)
    {
        return Err(BlockedWaitDispatchErrorV1::InvalidState);
    }
    let writer = acquire().map_err(BlockedWaitDispatchErrorV1::Acquisition)?;
    let state = read();
    let actual = state.configuration;
    if !state.blocked
        || state.reason != reason
        || actual.wait_mask != registration.wait_mask
        || actual.out_ptr != registration.out_ptr
        || actual.out_len != registration.out_len
        || (actual.deadline_tick != registration.deadline_tick
            && !(actual.deadline_tick == 0 && state.ready_mask & WAITSET_TIMER0 != 0))
    {
        return Err(BlockedWaitDispatchErrorV1::InvalidState);
    }
    if state.ready_mask & actual.wait_mask != 0 && !callback_pending {
        return Ok(BlockedWaitDispatchAttemptV1::AlreadyReady);
    }
    Ok(BlockedWaitDispatchAttemptV1::Ready(
        BlockedWaitDispatchCustodyV1 {
            pid,
            _writer: writer,
            _not_send_sync: core::marker::PhantomData,
        },
    ))
}

#[cfg(all(test, feature = "host-registered-wait-contract"))]
mod tests {
    use super::*;
    use core::cell::Cell;

    /// 選ばれた持ち主を再開する前と後の両方で、別の CPU にいないことを確かめる。
    #[test]
    fn a_selected_owner_resumes_only_while_it_excludes_the_peer() {
        struct Owner<'a>(&'a Cell<u32>);
        impl Drop for Owner<'_> {
            fn drop(&mut self) {
                self.0.set(self.0.get() + 1);
            }
        }
        for (before, resumed, after, effects) in [
            (false, true, true, 0),
            (true, false, true, 1),
            (true, true, false, 1),
            (true, true, true, 1),
        ] {
            let (drops, checks, ran) = (Cell::new(0), Cell::new(0), Cell::new(0));
            let owner = prepare_resume_with_selected_owner(
                Owner(&drops),
                |_| {
                    checks.set(checks.get() + 1);
                    if checks.get() == 1 { before } else { after }
                },
                |_| {
                    ran.set(ran.get() + 1);
                    resumed
                },
            );
            assert_eq!(owner.is_some(), before && resumed && after);
            assert_eq!(ran.get(), effects);
            // 断られた持ち主はちょうど 1 回だけ放される。
            assert_eq!(drops.get(), u32::from(owner.is_none()));
        }
    }
}
