use super::timed_wait_dispatch_core::*;
use core::cell::Cell;

#[test]
fn timed_prepare_contention_does_not_reclassify_publication_or_other_errors() {
    let error = -abi::errno::EBUSY;
    assert_eq!(
        dispatch_prepared_timed_wait(
            (),
            Ok::<_, u8>(Some(())),
            |_| true,
            (),
            |_, _| Err(TimedWaitDispatchFailureV1::Failed(error))
        ),
        Err(TimedWaitDispatchFailureV1::Failed(error)),
    );
    assert_eq!(
        dispatch_prepared_timed_wait(
            (),
            Err::<Option<()>, _>(7u8),
            |_| false,
            (),
            |_, _| panic!("failed preparation")
        ),
        Err(TimedWaitDispatchFailureV1::Failed(error)),
    );
}

#[test]
fn registered_once_lifetime_captures_one_value_and_only_finishes_once() {
    let mut owner = RegisteredWaitLifetimeV1::new(17u32);
    assert_eq!(*owner.registration(), 17);
    assert_eq!(owner.phase(), RegisteredWaitPhaseV1::Waiting);
    assert!(owner.finish_after_exact_cleanup().is_err());
    let value = CapturedWaitCompletionV1 {
        events: 4,
        result: 1,
    };
    assert!(owner.capture(value).is_ok());
    assert!(
        owner
            .capture(CapturedWaitCompletionV1 {
                events: 0,
                result: -1
            })
            .is_err()
    );
    assert!(owner.transfer_after_actual_handoff().is_err());
    assert_eq!(
        owner
            .finish_after_exact_cleanup()
            .unwrap()
            .into_completion(),
        value
    );
    assert_eq!(owner.phase(), RegisteredWaitPhaseV1::Finished);
    assert!(owner.finish_after_exact_cleanup().is_err());
}

#[test]
fn registered_once_lifetime_transfer_is_a_distinct_terminal_state() {
    let mut owner = RegisteredWaitLifetimeV1::new(18u32);
    assert!(owner.transfer_after_actual_handoff().is_ok());
    assert_eq!(owner.phase(), RegisteredWaitPhaseV1::OwnershipTransferred);
    assert!(
        owner
            .capture(CapturedWaitCompletionV1 {
                events: 0,
                result: 0
            })
            .is_err()
    );
    assert!(owner.finish_after_exact_cleanup().is_err());
    assert!(owner.transfer_after_actual_handoff().is_err());
}

#[test]
fn timeout_without_timer_never_forges_unrequested_timer_ready() {
    assert_eq!(
        empty_wait_completion(abi::waitset::WAITSET_IPC_STOR, 0, Some(10), 9),
        None
    );
    assert_eq!(
        empty_wait_completion(abi::waitset::WAITSET_IPC_STOR, 0, Some(10), 10),
        Some(0)
    );
    assert_eq!(
        empty_wait_completion(abi::waitset::WAITSET_TIMER0, 0, Some(10), 9),
        None
    );
    assert_eq!(
        empty_wait_completion(abi::waitset::WAITSET_TIMER0, 0, Some(10), 10),
        Some(abi::waitset::WAITSET_TIMER0)
    );
}

#[test]
fn matching_ipc_wins_without_forging_unrequested_or_future_timer_bits() {
    let ipc = abi::waitset::WAITSET_IPC_STOR;
    let timer = abi::waitset::WAITSET_TIMER0;
    assert_eq!(
        empty_wait_completion(ipc | timer, ipc, Some(101), 100),
        Some(ipc)
    );
    assert_eq!(empty_wait_completion(ipc, timer, Some(101), 100), None);
    assert_eq!(
        empty_wait_completion(ipc | timer, ipc, Some(101), 101),
        Some(ipc)
    );
}

struct Writer<'a>(&'a Cell<usize>);

impl Drop for Writer<'_> {
    fn drop(&mut self) {
        self.0.set(self.0.get() - 1);
    }
}

fn state() -> TimedWaitStateV1 {
    TimedWaitStateV1 {
        blocked: true,
        is_waitset: true,
        wait_mask: abi::waitset::WAITSET_TIMER0,
        ready_mask: 0,
        deadline_tick: 100,
        out_ptr: 0x8000,
        out_len: 8,
    }
}

fn registration() -> WaitRegistrationV1 {
    WaitRegistrationV1 {
        wait_mask: abi::waitset::WAITSET_TIMER0,
        deadline_tick: 100,
        out_ptr: 0x8000,
        out_len: 8,
    }
}

#[test]
fn timed_wait_custody_acquires_before_read_and_releases_after_frontier_owner_drop() {
    let active = Cell::new(0);
    let result = prepare_timed_wait_dispatch(
        4102,
        registration(),
        || {
            active.set(1);
            Ok::<_, ()>(Writer(&active))
        },
        || {
            assert_eq!(active.get(), 1);
            state()
        },
    )
    .unwrap();
    let TimedWaitDispatchAttemptV1::Ready(owner) = result else {
        panic!("wait owner")
    };
    assert_eq!(owner.pid(), 4102);
    assert_eq!(active.get(), 1);
    drop(owner);
    assert_eq!(active.get(), 0);
}

#[test]
fn timed_wait_custody_rejects_non_timer_source_without_retaining_writer() {
    for state in [
        TimedWaitStateV1 {
            blocked: false,
            ..state()
        },
        TimedWaitStateV1 {
            is_waitset: false,
            ..state()
        },
        TimedWaitStateV1 {
            wait_mask: abi::waitset::WAITSET_IPC_STOR,
            ..state()
        },
        TimedWaitStateV1 {
            deadline_tick: 0,
            ..state()
        },
        TimedWaitStateV1 {
            deadline_tick: 101,
            ..state()
        },
        TimedWaitStateV1 {
            out_ptr: 0x9000,
            ..state()
        },
        TimedWaitStateV1 {
            out_len: 16,
            ..state()
        },
        TimedWaitStateV1 {
            wait_mask: abi::waitset::WAITSET_TIMER0 | abi::waitset::WAITSET_IPC_STOR,
            ..state()
        },
        TimedWaitStateV1 {
            ready_mask: abi::waitset::WAITSET_TIMER0,
            deadline_tick: 101,
            ..state()
        },
    ] {
        let active = Cell::new(0);
        assert!(matches!(
            prepare_timed_wait_dispatch(
                4102,
                registration(),
                || {
                    active.set(1);
                    Ok::<_, ()>(Writer(&active))
                },
                || state,
            ),
            Err(TimedWaitDispatchErrorV1::InvalidState)
        ));
        assert_eq!(active.get(), 0);
    }
}

#[test]
fn failed_registration_keeps_the_old_wait_and_produces_no_registration() {
    let old_deadline = Cell::new(7);
    let result = register_wait(
        registration(),
        || Err::<(), _>("config_writer_busy"),
        |new| old_deadline.set(new.deadline_tick),
    );
    assert!(matches!(result, Err("config_writer_busy")));
    assert_eq!(old_deadline.get(), 7);
}

#[test]
fn timed_wait_custody_propagates_admission_rejection_before_read() {
    assert!(matches!(
        prepare_timed_wait_dispatch(
            4102,
            registration(),
            || Err::<(), _>("stale_generation"),
            || panic!("read after rejected acquisition"),
        ),
        Err(TimedWaitDispatchErrorV1::Acquisition("stale_generation"))
    ));
    assert!(matches!(
        prepare_timed_wait_dispatch(
            0,
            registration(),
            || panic!("zero PID must not acquire"),
            || state(),
        ) as Result<TimedWaitDispatchAttemptV1<()>, TimedWaitDispatchErrorV1<()>>,
        Err(TimedWaitDispatchErrorV1::InvalidState)
    ));
}

#[test]
fn timed_wait_readiness_remains_unconsumed_and_releases_writer() {
    let active = Cell::new(0);
    let ready = Cell::new(0);
    let result = prepare_timed_wait_dispatch(
        4102,
        registration(),
        || {
            active.set(1);
            Ok::<_, ()>(Writer(&active))
        },
        || {
            ready.set(abi::waitset::WAITSET_TIMER0);
            TimedWaitStateV1 {
                ready_mask: ready.get(),
                deadline_tick: 0,
                ..state()
            }
        },
    )
    .unwrap();
    assert!(matches!(result, TimedWaitDispatchAttemptV1::AlreadyReady));
    assert_eq!(ready.get(), abi::waitset::WAITSET_TIMER0);
    assert_eq!(active.get(), 0);
}
