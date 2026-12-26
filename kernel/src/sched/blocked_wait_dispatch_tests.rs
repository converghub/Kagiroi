use super::blocked_wait_dispatch_core::*;
use super::timed_wait_dispatch_core::WaitRegistrationV1;
use core::cell::Cell;

#[test]
fn direct_switch_reselects_after_peer_contention_only() {
    use PullNextDispatchErrorV1 as Error;
    let peer = admit_exact_source_take(true, || true).unwrap_err();
    assert_eq!(peer.direct_switch_errno(), -abi::errno::EAGAIN);
    assert_eq!(admit_exact_source_take(true, || false), Ok(()));
    for temporary in [
        Error::PidAlreadySelected,
        Error::RunnableSourceInFlight,
        Error::WakePublicationPending,
        Error::HintMailboxBusy,
    ] {
        assert_eq!(temporary.direct_switch_errno(), -abi::errno::EAGAIN);
    }
    assert_eq!(
        Error::InvalidDirectTarget.direct_switch_errno(),
        -abi::errno::EINVAL
    );
    for lost in [
        Error::CoreAlreadyOwnsSelection,
        Error::CurrentPidChanged,
        Error::HintIdentityStale(12),
        Error::LedgerNonceExhausted,
        Error::RunnableSourceInconsistent,
    ] {
        assert_eq!(lost.direct_switch_errno(), -abi::errno::EBUSY);
    }
}

/// Model of one target: a blocked wait that the resume completes, a
/// reservation that rejects blocked PIDs (as `run_eligibility_snapshot`
/// does), and owners that report how they were dropped.
struct Target {
    blocked: Cell<bool>,
    resumed: Cell<u32>,
    queued: Cell<u32>,
    stranded: Cell<u32>,
    reservation_open: Cell<bool>,
}
struct DirectOwner<'a>(&'a Target, bool);
impl Drop for DirectOwner<'_> {
    fn drop(&mut self) {
        // A Direct source restores nothing: a consumed wait is stranded.
        if self.1 && !self.0.blocked.get() {
            self.0.stranded.set(self.0.stranded.get() + 1);
        }
    }
}
struct QueuedOwner<'a>(&'a Target);
impl Drop for QueuedOwner<'_> {
    fn drop(&mut self) {
        self.0.queued.set(self.0.queued.get() + 1);
    }
}
fn target(blocked: bool, reservation_open: bool) -> Target {
    Target {
        blocked: Cell::new(blocked),
        resumed: Cell::new(0),
        queued: Cell::new(0),
        stranded: Cell::new(0),
        reservation_open: Cell::new(reservation_open),
    }
}
fn directed<'a>(
    t: &'a Target,
    peer_clear: bool,
) -> Result<QueuedOwner<'a>, DirectedResumeRefusalV1> {
    resume_selected_direct(
        DirectOwner(t, true),
        |_| peer_clear,
        |owner| {
            owner.0.resumed.set(owner.0.resumed.get() + 1);
            owner.0.blocked.set(false);
            true
        },
        |mut owner| {
            owner.1 = false;
            Some(QueuedOwner(owner.0))
        },
        |owner| !owner.0.blocked.get() && owner.0.reservation_open.get(),
    )
}

/// Review F1: a blocked target is dispatched after its wait completes;
/// reservation, which rejects blocked PIDs, is asked only afterwards.
#[test]
fn a_blocked_directed_target_is_resumed_before_reservation() {
    let t = target(true, true);
    let owner = directed(&t, true).expect("blocked target dispatches");
    assert_eq!((t.resumed.get(), t.blocked.get()), (1, false));
    core::mem::forget(owner);
    assert_eq!((t.queued.get(), t.stranded.get()), (0, 0));
}

/// Review F2: a refusal after the completion drops a run-queue owner, so
/// the woken target is restored to the queue rather than stranded.
#[test]
fn a_refusal_after_resume_restores_the_target_to_the_run_queue() {
    let t = target(true, false);
    assert_eq!(
        directed(&t, true).err(),
        Some(DirectedResumeRefusalV1::Reservation)
    );
    assert_eq!(
        (t.resumed.get(), t.queued.get(), t.stranded.get()),
        (1, 1, 0)
    );
    let t = target(true, true);
    let refused = resume_selected_direct(
        DirectOwner(&t, true),
        |_| true,
        |owner| {
            owner.0.blocked.set(false);
            true
        },
        |_owner| None::<QueuedOwner<'_>>,
        |_| true,
    );
    // Restoring a target whose retain step failed is that step's own
    // contract (it wakes before taking the source); the core only reports it.
    assert_eq!(refused.err(), Some(DirectedResumeRefusalV1::RunnableSource));
}

/// A custody/peer recheck that fails after the completion is a Resume
/// refusal: someone else now owns or runs the target, so the core does
/// not retain or admit it.
#[test]
fn a_recheck_failure_after_resume_is_refused_before_retain() {
    let t = target(true, true);
    let checks = Cell::new(0);
    let retained = Cell::new(false);
    let refused = resume_selected_direct(
        DirectOwner(&t, false),
        |_| {
            checks.set(checks.get() + 1);
            checks.get() == 1
        },
        |owner| {
            owner.0.blocked.set(false);
            owner.0.resumed.set(1);
            true
        },
        |owner| {
            retained.set(true);
            Some(QueuedOwner(owner.0))
        },
        |_| true,
    );
    assert_eq!(refused.err(), Some(DirectedResumeRefusalV1::Resume));
    assert_eq!(
        (checks.get(), t.resumed.get(), retained.get()),
        (2, 1, false)
    );
}

/// A peer-current waiter is refused before its wait is touched.
#[test]
fn a_peer_current_directed_target_is_refused_without_resume() {
    let t = target(true, true);
    assert_eq!(
        directed(&t, false).err(),
        Some(DirectedResumeRefusalV1::Resume)
    );
    assert_eq!((t.resumed.get(), t.blocked.get()), (0, true));
    assert_eq!((t.queued.get(), t.stranded.get()), (0, 0));
}

/// evid04 run6: a waiter still polling its registered wait on another core
/// must never have that wait completed from outside.
#[test]
fn a_running_waiter_is_never_completed_from_outside() {
    let completed = Cell::new(0);
    let complete = |pid: u32| {
        assert_eq!(pid, 4102);
        completed.set(completed.get() + 1);
        true
    };
    assert!(!complete_unowned_wait_unless_running(
        4102,
        |_| true,
        complete
    ));
    assert_eq!(completed.get(), 0);
    assert!(complete_unowned_wait_unless_running(
        4102,
        |_| false,
        complete
    ));
    assert_eq!(completed.get(), 1);
    // The running check names the exact waiter, and a completion that
    // itself refuses is reported as refused.
    let queried = Cell::new(0);
    let running = |pid: u32| {
        queried.set(pid);
        false
    };
    assert!(!complete_unowned_wait_unless_running(7, running, |_| false));
    assert_eq!(queried.get(), 7);
}

#[test]
fn peer_execution_is_an_optional_refusal_only_under_exact_custody_before_take() {
    use PullNextDispatchErrorV1 as E;
    assert_eq!(
        admit_exact_source_take(false, || panic!("stale claim")),
        Err(E::CurrentPidChanged)
    );
    assert_eq!(
        admit_exact_source_take(true, || true),
        Err(E::DirectTargetRunningElsewhere)
    );
    assert_eq!(admit_exact_source_take(true, || false), Ok(()));
}

#[test]
fn wait_preference_without_a_runnable_source_preserves_canonical_selection() {
    let next = select_optional_preferred_target(Some(7), |_| Ok(None), || Ok(Some(9)));
    assert_eq!(next, Ok(Some(9)));
    let empty = select_optional_preferred_target(Some(7), |_| Ok(None::<u32>), || Ok(None));
    assert_eq!(empty, Ok(None));
}

#[test]
fn optional_preference_refusal_enters_canonical_selection_once() {
    use PullNextDispatchErrorV1 as E;
    for error in [
        E::InvalidDirectTarget,
        E::ExecutionIntroductionClosed,
        E::PidStateOperationClosed,
        E::DirectTargetRunningElsewhere,
        E::RunnableSourceInFlight,
    ] {
        let preferred_calls = Cell::new(0);
        let canonical_calls = Cell::new(0);
        let result = select_optional_preferred_target(
            Some(7),
            |target| {
                assert_eq!(target, 7);
                preferred_calls.set(preferred_calls.get() + 1);
                Err::<Option<u32>, _>(error)
            },
            || {
                canonical_calls.set(canonical_calls.get() + 1);
                Ok(Some(9))
            },
        );
        assert_eq!(result, Ok(Some(9)));
        assert_eq!((preferred_calls.get(), canonical_calls.get()), (1, 1));
        // A canonical refusal is returned, never recursively selected again.
        assert_eq!(
            select_optional_preferred_target(
                Some(7),
                |_| Err::<Option<u32>, _>(error),
                || Err(E::CurrentPidChanged)
            ),
            Err(E::CurrentPidChanged)
        );
    }
}

#[test]
fn optional_preference_never_hides_custody_source_or_exhaustion_failure() {
    use PullNextDispatchErrorV1 as E;
    for error in [
        E::CurrentPidChanged,
        E::HintMailboxBusy,
        E::HintIdentityStale(0),
        E::RunnableSourceInconsistent,
        E::CoreAlreadyOwnsSelection,
        E::PidAlreadySelected,
        E::LedgerNonceExhausted,
    ] {
        let result = select_optional_preferred_target(
            Some(7),
            |_| Err::<Option<u32>, _>(error),
            || panic!("an invariant or source failure is not an absent preference"),
        );
        assert_eq!(result, Err(error));
    }
}

#[test]
fn coherent_tuple_controls_matching_deadline_unblocked_and_pending_paths() {
    use abi::waitset::{WAITSET_EVENTFD, WAITSET_IPC_STOR, WAITSET_TIMER0};
    let baseline = RegisteredWaitSnapshotV1 {
        blocked: true,
        blocked_reason: 42,
        wait_mask: WAITSET_EVENTFD | WAITSET_TIMER0,
        ready_mask: WAITSET_IPC_STOR,
        deadline_tick: 100,
    };
    for (input, now, callback_result, expected, count) in [
        (baseline, 99, true, RegisteredWaitResumeV1::NotReady, 0),
        (baseline, 100, true, RegisteredWaitResumeV1::Prepared, 1),
        (
            RegisteredWaitSnapshotV1 {
                ready_mask: WAITSET_EVENTFD | WAITSET_IPC_STOR,
                ..baseline
            },
            99,
            false,
            RegisteredWaitResumeV1::Pending,
            1,
        ),
        (
            RegisteredWaitSnapshotV1 {
                blocked: false,
                wait_mask: 0,
                ..baseline
            },
            99,
            false,
            RegisteredWaitResumeV1::Pending,
            1,
        ),
        (
            RegisteredWaitSnapshotV1 {
                blocked: false,
                wait_mask: 0,
                ..baseline
            },
            99,
            true,
            RegisteredWaitResumeV1::Prepared,
            1,
        ),
    ] {
        let callbacks = Cell::new(0);
        let decision = prepare_registered_wait_resume_from_snapshot(Ok(input), now, || {
            callbacks.set(callbacks.get() + 1);
            callback_result
        });
        assert_eq!((decision.verdict, callbacks.get()), (expected, count));
        assert_eq!(decision.input, Ok(input));
        assert_eq!(decision.decision_tick, now);
    }
    let unknown = prepare_registered_wait_resume_from_snapshot(Err(6), 100, || {
        panic!("unknown cannot resume")
    });
    assert_eq!(unknown.verdict, RegisteredWaitResumeV1::StateUnavailable);
    assert_eq!(unknown.input, Err(6));
}

struct Writer<'a>(&'a Cell<u32>);
impl Drop for Writer<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}
fn config() -> WaitRegistrationV1 {
    WaitRegistrationV1 {
        wait_mask: abi::waitset::WAITSET_IPC_STOR,
        deadline_tick: 0,
        out_ptr: 0,
        out_len: 0,
    }
}
fn state() -> BlockedWaitStateV1 {
    BlockedWaitStateV1 {
        blocked: true,
        reason: 42,
        configuration: config(),
        ready_mask: 0,
    }
}
#[test]
fn non_timer_wait_holds_real_writer_until_custody_release() {
    let writers = Cell::new(0);
    let ready = Cell::new(0);
    let result = prepare_blocked_wait_dispatch(
        4102,
        config(),
        42,
        || {
            writers.set(1);
            Ok::<_, ()>(Writer(&writers))
        },
        || {
            assert_eq!(writers.get(), 1);
            state()
        },
    )
    .unwrap();
    let BlockedWaitDispatchAttemptV1::Ready(owner) = result else {
        panic!("wait owner")
    };
    assert_eq!(owner.pid(), 4102);
    assert_eq!(writers.get(), 1);
    ready.set(abi::waitset::WAITSET_IPC_STOR);
    drop(owner);
    assert_eq!(writers.get(), 0);
    assert_eq!(ready.get(), abi::waitset::WAITSET_IPC_STOR);
}
#[test]
fn drift_or_unavailable_owner_cannot_cross_the_frontier() {
    for case in 0..6 {
        let writers = Cell::new(0);
        let mut changed = state();
        match case {
            0 => changed.blocked = false,
            1 => changed.reason += 1,
            2 => changed.configuration.wait_mask ^= 1 << 3,
            3 => changed.configuration.deadline_tick = 99,
            4 => changed.configuration.out_ptr = 0x8000,
            _ => changed.configuration.out_len = 8,
        }
        assert!(matches!(
            prepare_blocked_wait_dispatch(
                4102,
                config(),
                42,
                || {
                    writers.set(1);
                    Ok::<_, ()>(Writer(&writers))
                },
                || changed
            ),
            Err(BlockedWaitDispatchErrorV1::InvalidState)
        ));
        assert_eq!(writers.get(), 0);
    }
    assert!(matches!(
        prepare_blocked_wait_dispatch(
            4102,
            config(),
            42,
            || Err::<(), _>("stale_owner"),
            || panic!("read without writer")
        ),
        Err(BlockedWaitDispatchErrorV1::Acquisition("stale_owner"))
    ));
}
#[test]
fn absent_resume_source_is_rejected_before_writer_acquisition() {
    for (pid, mask, reason) in [
        (0, config().wait_mask, 42),
        (4102, 0, 42),
        (4102, config().wait_mask, 0),
        (4102, abi::waitset::WAITSET_TIMER0, 42),
    ] {
        let mut config = config();
        config.wait_mask = mask;
        assert!(matches!(
            prepare_blocked_wait_dispatch(
                pid,
                config,
                reason,
                || -> Result<(), ()> { panic!("invalid source acquired") },
                || state()
            ),
            Err(BlockedWaitDispatchErrorV1::InvalidState)
        ));
    }
}
#[test]
fn readiness_race_releases_custody_without_consuming_ready_bits() {
    let writers = Cell::new(0);
    for (deadline, ready) in [
        (0, abi::waitset::WAITSET_IPC_STOR),
        (100, abi::waitset::WAITSET_TIMER0),
    ] {
        let mut registration = config();
        registration.wait_mask |= ready;
        registration.deadline_tick = deadline;
        let mut current = state();
        current.configuration = registration;
        current.configuration.deadline_tick = 0;
        current.ready_mask = ready;
        let result = prepare_blocked_wait_dispatch(
            4102,
            registration,
            42,
            || {
                writers.set(1);
                Ok::<_, ()>(Writer(&writers))
            },
            || current,
        )
        .unwrap();
        assert!(matches!(result, BlockedWaitDispatchAttemptV1::AlreadyReady));
        assert_eq!(writers.get(), 0);
        assert_eq!(current.ready_mask, ready);
    }
}
