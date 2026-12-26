// Exact production registration/writer/timer/notification/completion bodies.
// Copyout and pending resource disposal are callback effects, not real EL0 I/O.
#[cfg(test)]
mod registered_completion_contract {
    use super::{COHORT_WAITSET_TEST_LOCK, RegisteredEmptyWaitFixture, poll_recheck_snapshot};
    use crate::sched::waitset as ws;
    use abi::waitset::{WAITSET_EVENTFD, WAITSET_TIMER0};
    use core::cell::Cell;

    /// 12-08 (filter_wait 199): a selector read the candidate's blocked flag
    /// while a timer publication held the slot's writer. The refused read
    /// answered "not blocked", so the waiter was dispatched with its wait
    /// still registered; the slot stayed blocked and the thread's clone was
    /// refused. Dispatch admission must treat that read as blocked.
    #[test]
    fn a_refused_blocked_read_never_admits_a_registered_waiter() {
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x06a8 << abi::proc::PID_INDEX_BITS_V1) | 0x0f86;
        let fixture = RegisteredEmptyWaitFixture::new(pid);
        let registration = fixture.register();
        assert!(ws::is_blocked(pid) && ws::may_be_blocked(pid));
        // Another execution holds this slot's writer, as on_tick does while
        // it publishes TIMER0 at the deadline.
        ws::try_registered_wait_completion(
            pid,
            Some(&registration),
            ws::BLOCK_REASON_EXO_WAITSET,
            |_| {
                assert!(matches!(
                    ws::is_blocked_exact(pid),
                    ws::WaitsetAccessOutcomeV1::Rejected(
                        ws::WaitsetAccessErrorV1::ConfigWriterBusy { .. }
                    )
                ));
                // The old admission answer, and the one admission now uses.
                assert!(!ws::is_blocked(pid));
                assert!(ws::may_be_blocked(pid));
                None::<()>
            },
        )
        .unwrap();
        assert!(poll_recheck_snapshot(pid).blocked);
        assert!(ws::may_be_blocked(pid));
        ws::try_registered_wait_completion(
            pid,
            Some(&registration),
            ws::BLOCK_REASON_EXO_WAITSET,
            |_| Some(()),
        )
        .unwrap();
        assert!(!ws::may_be_blocked(pid));
        drop(fixture);
    }

    /// evid04 run6: a directed resumer reached the generic completion while
    /// the waiter was still polling its EXO_WAITSET registration on another
    /// core. The actual `prepare_resume` must refuse before any slot effect
    /// (the host copyout/saved-frame stubs panic if it completes), and the
    /// waiter's own poll then finishes its exact wait.
    #[test]
    fn generic_resume_never_completes_a_waiter_still_current_on_a_peer_core() {
        use crate::sched::waitset::{RegisteredWaitOwnerV1, RegisteredWaitPollV1};
        use abi::waitset::WAITSET_IPC_STOR;
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0698 << abi::proc::PID_INDEX_BITS_V1) | 0x0f98;
        let fixture = RegisteredEmptyWaitFixture::new(pid);
        let registration = fixture.register();
        let mut local = RegisteredWaitOwnerV1::new(registration);
        ws::signal(pid, WAITSET_IPC_STOR);
        let before = poll_recheck_snapshot(pid);
        assert!(before.blocked);
        crate::proc::set_registered_wait_peer_current_fixture(pid);
        let refused = !ws::prepare_resume(pid);
        let retained = poll_recheck_snapshot(pid);
        crate::proc::set_registered_wait_peer_current_fixture(0);
        assert!(refused);
        assert!(retained.blocked);
        assert_eq!(retained.ready_mask, before.ready_mask);
        assert_eq!(retained.wait_mask, before.wait_mask);
        assert_eq!(retained.deadline_tick, before.deadline_tick);
        let RegisteredWaitPollV1::Finished(permit) = local.poll(pid, 0, 100) else {
            panic!("the running waiter's own poll must finish its retained wait");
        };
        assert_eq!(permit.into_completion().events, WAITSET_IPC_STOR);
        assert!(!poll_recheck_snapshot(pid).blocked);
    }

    #[test]
    fn futex_notification_survives_enrollment_before_generic_wait() {
        use abi::waitset::{WAITSET_FUTEX, WAITSET_TIMER0};
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0696 << abi::proc::PID_INDEX_BITS_V1) | 0x0f96;
        let _fixture = RegisteredEmptyWaitFixture::new(pid);
        assert_eq!(
            ws::signal_exact(pid, WAITSET_FUTEX),
            ws::WaitsetAccessOutcomeV1::Applied(())
        );
        let registration =
            ws::register_waitset_dispatch(pid, WAITSET_FUTEX | WAITSET_TIMER0, Some(140), 0, 0)
                .unwrap();
        let mut owner = ws::RegisteredWaitOwnerV1::new(registration);
        let ws::RegisteredWaitPollV1::Finished(permit) = owner.poll(pid, 0, 100) else {
            panic!("an enrolled notification must remain visible to the common wait");
        };
        assert_eq!(permit.into_completion().events, WAITSET_FUTEX);
        assert!(!poll_recheck_snapshot(pid).blocked);
        assert_eq!(ws::pop_ready(pid, WAITSET_FUTEX), 0);
    }

    #[test]
    fn timer_no_work_avoids_writer_but_due_and_deadline_zero_debt_still_publish() {
        use crate::sched::timer_wake_core::{WakePublicationV1 as W, WakeRejectReasonV1 as R};
        use core::sync::atomic::Ordering;
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0692 << abi::proc::PID_INDEX_BITS_V1) | 0x0f92;
        let _fixture = RegisteredEmptyWaitFixture::new(pid);
        let index = crate::proc::pid_index(pid);
        let control = &ws::SLOT_CONTROLS[index];
        let mut metrics = abi::image_replacement_timing::TimerMaintenanceLocal::default();
        let before = control.config_sequence.load(Ordering::Acquire);
        assert_eq!(
            ws::drive_timer_wake_with(
                pid,
                10,
                |probe| assert_eq!(probe, ws::TimerWorkProbeV1::NoWork),
                |_| panic!("idle slot must not publish"),
                &mut metrics
            ),
            Ok(None)
        );
        assert_eq!(control.config_sequence.load(Ordering::Acquire), before);
        ws::register_blocked_wait_dispatch(
            pid,
            WAITSET_TIMER0 | WAITSET_EVENTFD,
            Some(100),
            super::CALLER_WAIT_REASON,
        )
        .unwrap();
        ws::signal(pid, WAITSET_EVENTFD);
        let before = control.config_sequence.load(Ordering::Acquire);
        assert_eq!(
            ws::drive_timer_wake_with(
                pid,
                99,
                |probe| assert_eq!(probe, ws::TimerWorkProbeV1::NoWork),
                |_| panic!("deadline is not due"),
                &mut metrics
            ),
            Ok(None)
        );
        assert_eq!(control.config_sequence.load(Ordering::Acquire), before);
        let rejected = W::Rejected(R::RunQueueOwnerBusy);
        assert_eq!(
            ws::drive_timer_wake_with(
                pid,
                100,
                |probe| assert_eq!(probe, ws::TimerWorkProbeV1::MaybeWork),
                |_| rejected,
                &mut metrics
            ),
            Ok(Some(rejected))
        );
        assert_eq!(control.config_sequence.load(Ordering::Acquire), before + 2);
        assert_eq!(ws::WAIT_DEADLINE_TICK[index].load(Ordering::Acquire), 0);
        assert!(control.timer_wake.pending_debt_hint());
        assert!(ws::TIMER_SCAN_SLOTS.due(index, 101));
        assert_eq!(
            ws::drive_timer_wake_with(
                pid,
                101,
                |probe| assert_eq!(probe, ws::TimerWorkProbeV1::MaybeWork),
                |_| W::Queued,
                &mut metrics
            ),
            Ok(Some(W::Queued))
        );
        assert!(!control.timer_wake.pending_debt_hint());
        let after = control.config_sequence.load(Ordering::Acquire);
        assert_eq!(
            ws::drive_timer_wake_with(
                pid,
                102,
                |probe| assert_eq!(probe, ws::TimerWorkProbeV1::NoWork),
                |_| panic!("debt already handed off"),
                &mut metrics
            ),
            Ok(None)
        );
        assert_eq!(control.config_sequence.load(Ordering::Acquire), after);
        assert_eq!(
            poll_recheck_snapshot(pid).ready_mask,
            WAITSET_TIMER0 | WAITSET_EVENTFD
        );
        assert!(poll_recheck_snapshot(pid).blocked); // publication does not complete I/O
        assert_eq!(control.active_operations.load(Ordering::Acquire), 0);
        use abi::image_replacement_timing::TimerMaintenanceCounter as C;
        for (field, expected) in [
            (C::Slots, 5),
            (C::NoWork, 3),
            (C::MaybeWork, 2),
            (C::WriterAttempts, 2),
            (C::WritersAcquired, 2),
            (C::CompletedWriterSequenceSteps, 4),
            (C::DueUnderWriter, 1),
            (C::DebtUnderWriter, 1),
            (C::Queued, 1),
            (C::WakeRejected, 1),
        ] {
            assert_eq!(metrics.words()[field as usize], expected, "{field:?}");
        }
    }

    #[test]
    fn timer_probe_busy_or_changed_never_reports_no_work() {
        use core::sync::atomic::Ordering;
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0693 << abi::proc::PID_INDEX_BITS_V1) | 0x0f93;
        let _fixture = RegisteredEmptyWaitFixture::new(pid);
        let index = crate::proc::pid_index(pid);
        let control = &ws::SLOT_CONTROLS[index];
        let writer = ws::begin_config_write(control, pid).unwrap();
        let before = control.config_sequence.load(Ordering::Acquire);
        assert!(matches!(
            ws::drive_timer_wake_with(
                pid,
                50,
                |probe| assert!(matches!(
                    probe,
                    ws::TimerWorkProbeV1::Unknown(
                        ws::WaitsetAccessErrorV1::ConfigWriterBusy { .. }
                    )
                )),
                |_| panic!("writer busy"),
                &mut abi::image_replacement_timing::TimerMaintenanceLocal::default()
            ),
            Err(ws::WaitsetAccessErrorV1::ConfigWriterBusy { .. })
        ));
        assert_eq!(control.config_sequence.load(Ordering::Acquire), before);
        drop(writer);
        let observation = ws::probe_timer_work_with(pid, 50, |index| {
            let old = (
                ws::WAIT_DEADLINE_TICK[index].load(Ordering::Acquire),
                control.timer_wake.pending_debt_hint(),
            );
            // A real new registration between payload reads and the final
            // sequence check invalidates the apparent old NoWork snapshot.
            ws::register_blocked_wait_dispatch(
                pid,
                WAITSET_TIMER0,
                Some(50),
                super::CALLER_WAIT_REASON,
            )
            .unwrap();
            old
        });
        assert_eq!(
            observation,
            ws::TimerWorkProbeV1::Unknown(ws::WaitsetAccessErrorV1::ConfigSnapshotChanged)
        );
        assert_eq!(
            ws::probe_timer_work_exact(pid, 50),
            ws::TimerWorkProbeV1::MaybeWork
        );
    }

    #[test]
    fn last_pipe_writer_notification_survives_admission_failure_and_busy_runnable_queue() {
        use crate::descriptor_retirement::dispatch_waiters;
        use crate::ipc::channel_queue::{Pipe, PipeFdEndV1};
        use crate::sched::blocked_wait_dispatch_core::{
            RegisteredWaitResumeV1, RegisteredWaitSnapshotV1,
            prepare_registered_wait_resume_from_snapshot, probe_registered_io,
        };
        use crate::sched::timer_wake_core::WakePublicationV1;
        use abi::waitset::WAITSET_IPC_STOR;
        use alloc::collections::VecDeque;
        use core::cell::RefCell;

        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0690 << abi::proc::PID_INDEX_BITS_V1) | 0x0f90;
        let _fixture = RegisteredEmptyWaitFixture::new(pid);
        let registration = ws::register_blocked_wait_dispatch(
            pid,
            WAITSET_IPC_STOR,
            None,
            super::CALLER_WAIT_REASON,
        )
        .unwrap();
        let index = crate::proc::pid_index(pid);
        let pipe = RefCell::new(Pipe::new());
        pipe.borrow_mut().retain_fd_end(PipeFdEndV1::Write);
        pipe.borrow_mut().register_read_waiter(pid);

        // Only the architecture publication boundary is a host fixture. The
        // real signal admission rejects while that publication is absent.
        assert!(crate::proc::retire_registered_wait_fixture(pid));
        let waiters = pipe.borrow_mut().release_fd_end(PipeFdEndV1::Write);
        dispatch_waiters(waiters, ws::signal_and_publish);
        assert!(pipe.borrow().closed_write);
        assert!(ws::SLOT_CONTROLS[index].notification_wake.has_work());
        assert_eq!(
            ws::READY_MASKS[index].load(core::sync::atomic::Ordering::Acquire),
            0
        );
        assert!(crate::proc::publish_registered_wait_fixture(pid));

        // Queue/admission are the minimal injected boundaries; real slot,
        // adapter, worklist, guard decision and registered completion execute.
        // Other work keeps this queue nonempty throughout publication. No
        // timer deadline, new producer, or test-only completion rescue occurs.
        let queue = RefCell::new(VecDeque::from([17u32]));
        let io_attempts = Cell::new(0);
        let unavailable = Cell::new(true);
        let saved_x0 = Cell::new(None);
        let mut other_work = 0;
        for _ in 0..40 {
            // The same bounded service called at each production selector
            // entry. Progress does not depend on observing an empty queue.
            ws::service_notification_publications_with(|target| {
                assert_eq!(target, pid);
                assert!(pipe.try_borrow_mut().is_ok());
                let mut queue = queue.borrow_mut();
                if !queue.contains(&target) {
                    queue.push_back(target);
                }
                WakePublicationV1::Queued
            });
            let selected = queue.borrow_mut().pop_front().unwrap();
            if selected != pid {
                other_work += 1;
                queue.borrow_mut().push_back(selected);
                continue;
            }
            let state = poll_recheck_snapshot(pid);
            let decision = prepare_registered_wait_resume_from_snapshot(
                Ok(RegisteredWaitSnapshotV1 {
                    blocked: state.blocked,
                    blocked_reason: state.blocked_reason,
                    wait_mask: state.wait_mask,
                    ready_mask: state.ready_mask,
                    deadline_tick: state.deadline_tick,
                }),
                0,
                || {
                    ws::try_registered_wait_completion(
                        pid,
                        Some(&registration),
                        super::CALLER_WAIT_REASON,
                        |view| {
                            let snapshot = view.snapshot();
                            let result = probe_registered_io(
                                snapshot.ready_mask,
                                snapshot.wait_mask,
                                false,
                                |mask| {
                                    view.pop_ready(mask);
                                },
                                || {},
                                |mask| {
                                    view.restore_ready(mask);
                                },
                                || {
                                    (|| {
                                        io_attempts.set(io_attempts.get() + 1);
                                        if unavailable.replace(false) {
                                            return None;
                                        }
                                        assert!(pipe.borrow().closed_write);
                                        assert!(pipe.borrow().buf.is_empty());
                                        Some(0)
                                    })()
                                    .ok_or(())
                                },
                            )
                            .ok()
                            .flatten()?;
                            saved_x0.set(Some(result));
                            Some(result)
                        },
                    )
                    .unwrap()
                    .is_some()
                },
            );
            if decision.verdict == RegisteredWaitResumeV1::Prepared {
                break;
            }
            assert_eq!(decision.verdict, RegisteredWaitResumeV1::Pending);
            // Actual selection rolls its candidate source back on Pending;
            // this queue operation models only that architecture boundary.
            queue.borrow_mut().push_back(pid);
        }
        assert!(other_work > 0);
        assert_eq!(io_attempts.get(), 2);
        assert_eq!(saved_x0.get(), Some(0));
        assert!(!poll_recheck_snapshot(pid).blocked);
        assert!(!ws::SLOT_CONTROLS[index].notification_wake.has_work());
        assert!(
            ws::try_registered_wait_completion(
                pid,
                Some(&registration),
                super::CALLER_WAIT_REASON,
                |_| -> Option<()> { panic!("completed EOF cannot repeat") },
            )
            .is_err()
        );
    }

    #[test]
    fn pending_terminal_owner_arms_after_the_real_notification_pin_drains() {
        use crate::sched::execution_retirement_core::ExactPidSetV1;
        use crate::sched::waitset as ws;
        use ws::WaitsetTerminalCommitPrepareOutcomeV1::{Armed, Pending};

        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0692 << abi::proc::PID_INDEX_BITS_V1) | 0x0f92;
        let _fixture = RegisteredEmptyWaitFixture::new(pid);
        let wake = &ws::SLOT_CONTROLS[crate::proc::pid_index(pid)].notification_wake;
        let pin = wake.pin(pid).unwrap();
        let members = ExactPidSetV1::<1>::from_sorted(&[pid]).unwrap();
        let seal =
            ws::arm_group_terminal_seal(members).unwrap_or_else(|_| panic!("exact waitset seal"));
        let Pending(pending) = seal.try_arm_commit() else {
            panic!("pin still owns a publication")
        };
        let Pending(pending) = pending.retry() else {
            panic!("pin has not drained")
        };
        drop(pin);
        let Armed(armed) = pending.retry() else {
            panic!("same owner should arm after drain")
        };
        assert_eq!(armed.exact_members().as_slice(), &[pid]);
        armed.abort();
        assert!(wake.pin(pid).is_ok());
    }

    #[test]
    fn notification_during_actual_terminal_pending_survives_abort_and_wait_replacement() {
        use crate::sched::execution_retirement_core::ExactPidSetV1;
        use crate::sched::timer_wake_core::WakePublicationV1;
        use abi::waitset::WAITSET_IPC_STOR;
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0691 << abi::proc::PID_INDEX_BITS_V1) | 0x0f91;
        let _fixture = RegisteredEmptyWaitFixture::new(pid);
        let index = crate::proc::pid_index(pid);
        let old = ws::register_blocked_wait_dispatch(
            pid,
            WAITSET_IPC_STOR,
            None,
            super::CALLER_WAIT_REASON,
        )
        .unwrap();
        let active = ws::SLOT_CONTROLS[index].notification_wake.pin(pid).unwrap();
        let seal = ws::arm_group_terminal_seal(ExactPidSetV1::<1>::from_sorted(&[pid]).unwrap())
            .unwrap_or_else(|_| panic!("actual terminal seal"));
        let pending = match seal.try_arm_commit() {
            ws::WaitsetTerminalCommitPrepareOutcomeV1::Pending(pending) => pending,
            _ => panic!("real publication pin must drain before commit"),
        };
        ws::signal_and_publish(pid); // one final EOF while closed
        assert!(ws::SLOT_CONTROLS[index].notification_wake.has_work());
        drop(active);
        pending.abort();
        assert!(ws::SLOT_CONTROLS[index].notification_wake.has_work());
        let replacement = ws::register_blocked_wait_dispatch(
            pid,
            WAITSET_IPC_STOR,
            None,
            super::CALLER_WAIT_REASON,
        )
        .unwrap();
        assert!(!old.same_wait(replacement));
        let mut publications = 0;
        for _ in 0..34 {
            ws::service_notification_publications_with(|target| {
                assert_eq!(target, pid);
                publications += 1;
                WakePublicationV1::ExistingSource
            });
        }
        assert_eq!(publications, 1);
        assert_eq!(poll_recheck_snapshot(pid).ready_mask, WAITSET_IPC_STOR);
        assert!(poll_recheck_snapshot(pid).blocked); // source is not completion
        assert!(!ws::SLOT_CONTROLS[index].notification_wake.has_work());
    }

    #[test]
    fn blocked_return_prepublication_context_survives_completion_before_final_helper() {
        use crate::context_snapshot_core::{
            BlockedReturnContextV1, ContextSnapshotRevisionLedgerV1,
        };
        use abi::waitset::WAITSET_IPC_STOR;
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0623 << abi::proc::PID_INDEX_BITS_V1) | 0x0fb3;
        let _fixture = RegisteredEmptyWaitFixture::new(pid);
        let contexts = ContextSnapshotRevisionLedgerV1::<1>::new();
        contexts.begin_write(0, 0, pid).unwrap().commit();
        let saved = Cell::new([77, 0x12340004]); // current syscall result placeholder, PC
        let baseline = ws::prepare_local_registered_return(pid, || {
            Some(contexts.pin_exact(0, pid).unwrap().revision())
        })
        .unwrap();
        let owner = BlockedReturnContextV1::new(pid, baseline).unwrap();
        let registration = ws::register_blocked_wait_dispatch(
            pid,
            WAITSET_IPC_STOR,
            None,
            ws::BLOCK_REASON_EXO_WAITSET,
        )
        .unwrap();
        ws::signal(pid, WAITSET_IPC_STOR);
        // The actual registered completion runs after publication but before
        // the trap's final helper. The early saved PC is already authoritative.
        assert!(
            ws::try_registered_wait_completion(
                pid,
                Some(&registration),
                ws::BLOCK_REASON_EXO_WAITSET,
                |_| {
                    let writer = contexts.begin_write(0, pid, pid).unwrap();
                    saved.set([0, saved.get()[1]]);
                    writer.commit();
                    Some(())
                }
            )
            .unwrap()
            .is_some()
        );
        assert_eq!(
            ws::local_registered_return_revision(pid),
            Ok(Some(baseline))
        );
        let done =
            match ws::probe_blocked_return_with(pid, 1, || panic!("completion must not repeat"))
                .unwrap()
            {
                ws::BlockedReturnProbeV1::Completed(done) => done,
                _ => panic!("already completed"),
            };
        let live = Cell::new([77, 0x12340004]);
        let pin = contexts.pin_exact(0, pid).unwrap();
        assert!(
            owner
                .restore_completed(Some(pid), &pin, || live.set(saved.get()))
                .is_ok()
        );
        assert_eq!(live.get(), [0, 0x12340004]);
        assert!(done.finish_local_return(baseline));
        drop(pin);
        // Pre-delivery failure can abandon only its own unblocked baseline.
        let second = ws::prepare_local_registered_return(pid, || Some(3)).unwrap();
        assert!(!ws::cancel_local_registered_return(pid, second + 1));
        assert_eq!(ws::local_registered_return_revision(pid), Ok(Some(second)));
        assert!(ws::cancel_local_registered_return(pid, second));
        // An actual dispatch transfers the local owner; no later frame save
        // can mistake it for this still-executing syscall's return authority.
        ws::prepare_local_registered_return(pid, || Some(4)).unwrap();
        let staged = ws::prepare_local_registered_return_transfer(pid)
            .unwrap()
            .unwrap();
        drop(staged); // all prefrontier rejection paths retain the local owner
        assert_eq!(ws::local_registered_return_revision(pid), Ok(Some(4)));
        ws::prepare_local_registered_return_transfer(pid)
            .unwrap()
            .unwrap()
            .commit_at_dispatch_frontier_infallible();
        assert_eq!(ws::local_registered_return_revision(pid), Ok(None));
    }

    #[test]
    fn expired_timer_keeps_the_registered_image_origin_and_local_revision() {
        use crate::sched::timer_wake_core::WakePublicationV1;
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x06a8 << abi::proc::PID_INDEX_BITS_V1) | 0x0fa8;
        let fixture = RegisteredEmptyWaitFixture::new(pid);
        let revision = ws::prepare_local_registered_return(pid, || Some(23)).unwrap();
        let original = fixture.register();
        let deadline = original.deadline_tick();
        let mut metrics = abi::image_replacement_timing::TimerMaintenanceLocal::default();
        let mut expire = || {
            assert_eq!(
                ws::drive_timer_wake_with(
                    pid,
                    deadline,
                    |_| {},
                    |_| WakePublicationV1::Queued,
                    &mut metrics,
                ),
                Ok(Some(WakePublicationV1::Queued))
            );
        };
        // Expire between the probe's two observations. The callback retains
        // the operation; no other wait was registered for this generation.
        ws::signal(pid, abi::waitset::WAITSET_IPC_STOR);
        let outcome = ws::probe_blocked_return_with(pid, deadline, || {
            expire();
            Some(false)
        })
        .unwrap();
        let ws::BlockedReturnProbeV1::Pending(pending) = outcome else {
            panic!("timer publication must retain the original registration");
        };
        assert_eq!(pending.snapshot().deadline_tick, 0);
        assert_ne!(pending.snapshot().ready_mask & WAITSET_TIMER0, 0);
        let (observed, saved_revision) = pending.registered_origin_binding();
        assert!(original.same_wait(observed));
        assert_eq!(saved_revision, revision);
        assert!(matches!(
            ws::prepare_blocked_return_dispatch(&pending).unwrap(),
            ws::BlockedWaitDispatchAttemptV1::Ready(_)
        ));
        drop(pending);
        // A fresh wait with identical arguments still has a distinct identity.
        let next = fixture.register();
        assert!(!original.same_wait(next));
        assert!(ws::prepare_blocked_wait_dispatch(&original).is_err());
        ws::finish_registered_wait(&next, pid).unwrap();
        assert!(ws::cancel_local_registered_return(pid, revision));
    }

    #[test]
    fn blocked_return_existing_registration_replacement_invalidates_old_pending_receipt() {
        use abi::waitset::WAITSET_IPC_STOR;
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0621 << abi::proc::PID_INDEX_BITS_V1) | 0x0fb1;
        let _fixture = RegisteredEmptyWaitFixture::new(pid);
        let old = ws::register_blocked_wait_dispatch(
            pid,
            WAITSET_IPC_STOR | WAITSET_TIMER0,
            Some(101),
            ws::BLOCK_REASON_EXO_WAITSET,
        )
        .unwrap();
        ws::signal(pid, WAITSET_TIMER0);
        let outcome = ws::probe_blocked_return_with(pid, 101, || {
            // Existing callback policy, not the generic return gate, replaces a wait.
            assert_eq!(
                ws::begin_wait_exact(pid, WAITSET_IPC_STOR | WAITSET_TIMER0, Some(201), 0, 0),
                ws::WaitsetAccessOutcomeV1::Applied(())
            );
            Some(false)
        })
        .unwrap();
        assert!(matches!(
            outcome,
            ws::BlockedReturnProbeV1::RegistrationChanged
        ));
        assert!(ws::prepare_blocked_wait_dispatch(&old).is_err());
        let generation = ws::SLOT_CONTROLS[crate::proc::pid_index(pid)]
            .timer_wake
            .current_registration_exact(pid)
            .unwrap();
        assert_ne!(generation, old.generation);
        let pending =
            match ws::probe_blocked_return_with(pid, 102, || panic!("no notification or expiry"))
                .unwrap()
            {
                ws::BlockedReturnProbeV1::Pending(pending) => pending,
                _ => panic!("new registration is exact and waiting"),
            };
        assert_eq!(pending.registration.generation, generation);
        assert_eq!(pending.snapshot().deadline_tick, 201);
        assert!(!pending.callback_pending);
        assert!(matches!(
            ws::prepare_blocked_return_dispatch(&pending).unwrap(),
            ws::BlockedWaitDispatchAttemptV1::Ready(_)
        ));
        assert_eq!(
            ws::SLOT_CONTROLS[crate::proc::pid_index(pid)]
                .timer_wake
                .current_registration_exact(pid),
            Some(generation)
        );
    }

    #[test]
    fn blocked_return_busy_incoherent_callback_and_foreign_context_never_return_normally() {
        use crate::context_snapshot_core::{
            BlockedReturnContextV1, ContextSnapshotRevisionLedgerV1,
        };
        use abi::waitset::WAITSET_IPC_STOR;
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0622 << abi::proc::PID_INDEX_BITS_V1) | 0x0fb2;
        let _fixture = RegisteredEmptyWaitFixture::new(pid);
        let registration = ws::register_blocked_wait_dispatch(
            pid,
            WAITSET_IPC_STOR,
            None,
            ws::BLOCK_REASON_EXO_WAITSET,
        )
        .unwrap();
        ws::signal(pid, WAITSET_IPC_STOR);
        let writer =
            ws::begin_config_write(&ws::SLOT_CONTROLS[crate::proc::pid_index(pid)], pid).unwrap();
        let error =
            match ws::probe_blocked_return_with(pid, 1, || panic!("busy cannot run callback")) {
                Err(error) => error,
                _ => panic!("writer conflict"),
            };
        assert!(matches!(
            error,
            ws::BlockedReturnProbeErrorV1::Wait(ws::WaitsetAccessErrorV1::ConfigWriterBusy { .. })
        ));
        assert!(error.is_contended());
        drop(writer);
        assert!(matches!(
            ws::probe_blocked_return_with(pid, 1, || None),
            Err(ws::BlockedReturnProbeErrorV1::MissingHandler)
        ));
        assert!(poll_recheck_snapshot(pid).blocked);
        assert_eq!(
            poll_recheck_snapshot(pid).ready_mask & WAITSET_IPC_STOR,
            WAITSET_IPC_STOR
        );
        assert!(matches!(
            ws::probe_blocked_return_with(pid, 1, || Some(true)),
            Err(ws::BlockedReturnProbeErrorV1::WaitStillBlockedAfterResult)
        ));
        assert!(poll_recheck_snapshot(pid).blocked);
        assert!(matches!(
            ws::probe_blocked_return_with(pid, 1, || {
                assert!(
                    ws::try_registered_wait_completion(
                        pid,
                        Some(&registration),
                        ws::BLOCK_REASON_EXO_WAITSET,
                        |_| Some(())
                    )
                    .unwrap()
                    .is_some()
                );
                Some(false)
            }),
            Err(ws::BlockedReturnProbeErrorV1::WaitClearedWithoutResult)
        ));
        assert!(!ws::BlockedReturnProbeErrorV1::InvalidCompletion.is_contended());
        assert!(
            !ws::BlockedReturnProbeErrorV1::Wait(ws::WaitsetAccessErrorV1::ConfigSnapshotChanged)
                .is_contended()
        );
        let ledger = ContextSnapshotRevisionLedgerV1::<2>::new();
        ledger.begin_write(0, 0, pid).unwrap().commit();
        ledger.begin_write(1, 0, pid + 1).unwrap().commit();
        ledger.begin_write(0, pid, pid).unwrap().commit();
        let exact = ledger.pin_exact(0, pid).unwrap();
        let foreign = ledger.pin_exact(1, pid + 1).unwrap();
        let token = BlockedReturnContextV1::new(pid, 1).unwrap();
        let token = token
            .restore_completed(Some(pid), &foreign, || panic!("foreign context"))
            .err()
            .unwrap();
        let token = token
            .restore_completed(Some(pid + 1), &exact, || panic!("foreign current"))
            .err()
            .unwrap();
        assert!(token.restore_completed(Some(pid), &exact, || {}).is_ok());
        assert!(BlockedReturnContextV1::new(pid, 0).is_none());
        assert!(BlockedReturnContextV1::new(0, 1).is_none());
    }

    #[test]
    fn registered_completion_busy_preserves_every_effect_and_finishes_with_one_writer() {
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0600 << abi::proc::PID_INDEX_BITS_V1) | 0x0fb0;
        let _fixture = RegisteredEmptyWaitFixture::new(pid);
        let mask = WAITSET_EVENTFD | WAITSET_TIMER0;
        let _old_receipt =
            ws::register_blocked_wait_dispatch(pid, mask, Some(250), super::CALLER_WAIT_REASON)
                .unwrap();
        ws::signal(pid, WAITSET_EVENTFD);
        let idx = crate::proc::pid_index(pid);
        // Reproduce the lost first write; clearing under the next writer must
        // retire the complete wait even though the separate unblock was busy.
        let writer = ws::begin_config_write(&ws::SLOT_CONTROLS[idx], pid).unwrap();
        ws::set_blocked(pid, false);
        drop(writer);
        ws::clear_wait(pid);
        let cleared = poll_recheck_snapshot(pid);
        assert!(!cleared.blocked);
        assert_eq!(cleared.blocked_reason, ws::BLOCK_REASON_NONE);
        assert_eq!((cleared.wait_mask, cleared.deadline_tick), (0, 0));
        let receipt =
            ws::register_blocked_wait_dispatch(pid, mask, Some(250), super::CALLER_WAIT_REASON)
                .unwrap();
        let before = poll_recheck_snapshot(pid);
        let effects = Cell::new(0);
        let writer = ws::begin_config_write(&ws::SLOT_CONTROLS[idx], pid).unwrap();
        let attempt = ws::try_registered_wait_completion(
            pid,
            Some(&receipt),
            super::CALLER_WAIT_REASON,
            |_| {
                effects.set(effects.get() + 1);
                Some(7)
            },
        );
        assert!(matches!(
            attempt,
            Err(ws::WaitsetAccessErrorV1::ConfigWriterBusy { .. })
        ));
        assert_eq!(effects.get(), 0);
        drop(writer);
        let kept = poll_recheck_snapshot(pid);
        assert_eq!(
            (
                kept.blocked,
                kept.wait_mask,
                kept.ready_mask,
                kept.deadline_tick
            ),
            (
                before.blocked,
                before.wait_mask,
                before.ready_mask,
                before.deadline_tick
            )
        );
        let complete = ws::try_registered_wait_completion(
            pid,
            Some(&receipt),
            super::CALLER_WAIT_REASON,
            |view| {
                assert_eq!(view.pop_ready(mask), WAITSET_EVENTFD);
                assert!(matches!(
                    ws::begin_config_write(&ws::SLOT_CONTROLS[idx], pid),
                    Err(ws::WaitsetAccessErrorV1::ConfigWriterBusy { .. })
                ));
                // A timer writer colliding during bounded caller work cannot split
                // final unblock/config clear. No fresh writer is acquired later.
                ws::on_tick(250);
                effects.set(effects.get() + 1); // read/scan/copyout/unregister boundary
                assert!(view.snapshot().blocked);
                Some(7)
            },
        )
        .unwrap();
        assert_eq!(complete, Some(7));
        assert_eq!(effects.get(), 1);
        let after = poll_recheck_snapshot(pid);
        assert!(!after.blocked);
        assert_eq!(
            (
                after.blocked_reason,
                after.blocked_since_tick,
                after.wait_mask,
                after.deadline_tick,
                after.out_ptr,
                after.out_len,
                after.handoff_target
            ),
            (0, 0, 0, 0, 0, 0, 0)
        );
    }

    #[test]
    fn registered_completion_unbound_or_wrong_identity_never_enters_caller() {
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0601 << abi::proc::PID_INDEX_BITS_V1) | 0x0fb1;
        let _fixture = RegisteredEmptyWaitFixture::new(pid);
        let receipt = ws::register_blocked_wait_dispatch(
            pid,
            WAITSET_EVENTFD,
            None,
            super::CALLER_WAIT_REASON,
        )
        .unwrap();
        ws::signal(pid, WAITSET_EVENTFD);
        let before = poll_recheck_snapshot(pid);
        for (target, token, reason) in [
            (pid, None, super::CALLER_WAIT_REASON),
            (
                pid + (1 << abi::proc::PID_INDEX_BITS_V1),
                Some(&receipt),
                super::CALLER_WAIT_REASON,
            ),
            (pid, Some(&receipt), super::OTHER_CALLER_WAIT_REASON),
        ] {
            let result: Result<Option<()>, _> =
                ws::try_registered_wait_completion(target, token, reason, |_| {
                    panic!("invalid callback")
                });
            assert!(result.is_err());
        }
        let after = poll_recheck_snapshot(pid);
        assert_eq!(
            (after.wait_mask, after.ready_mask, after.blocked),
            (before.wait_mask, before.ready_mask, before.blocked)
        );
        assert_eq!(
            ws::try_registered_wait_completion(
                pid,
                Some(&receipt),
                super::CALLER_WAIT_REASON,
                |_| Some(1)
            ),
            Ok(Some(1))
        );
    }

    #[test]
    fn registered_completion_replaced_generation_and_duplicate_do_not_clear_or_repeat_effects() {
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0602 << abi::proc::PID_INDEX_BITS_V1) | 0x0fb2;
        let _fixture = RegisteredEmptyWaitFixture::new(pid);
        let old = ws::register_blocked_wait_dispatch(
            pid,
            WAITSET_EVENTFD,
            None,
            super::CALLER_WAIT_REASON,
        )
        .unwrap();
        let fresh = ws::register_blocked_wait_dispatch(
            pid,
            WAITSET_EVENTFD | WAITSET_TIMER0,
            Some(300),
            super::CALLER_WAIT_REASON,
        )
        .unwrap();
        assert_ne!(old.generation, fresh.generation);
        let before = poll_recheck_snapshot(pid);
        let invalid: Result<Option<()>, _> =
            ws::try_registered_wait_completion(pid, Some(&old), super::CALLER_WAIT_REASON, |_| {
                panic!("old generation callback")
            });
        assert!(invalid.is_err());
        assert_eq!(
            poll_recheck_snapshot(pid).deadline_tick,
            before.deadline_tick
        );
        let effects = Cell::new(0);
        assert_eq!(
            ws::try_registered_wait_completion(
                pid,
                Some(&fresh),
                super::CALLER_WAIT_REASON,
                |_| {
                    effects.set(effects.get() + 1);
                    Some(2)
                }
            ),
            Ok(Some(2))
        );
        let duplicate: Result<Option<()>, _> = ws::try_registered_wait_completion(
            pid,
            Some(&fresh),
            super::CALLER_WAIT_REASON,
            |_| panic!("duplicate callback"),
        );
        assert!(duplicate.is_err());
        assert_eq!(effects.get(), 1);
    }

    #[test]
    fn registered_completion_waiting_preserves_postscan_signal_and_original_timer() {
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0603 << abi::proc::PID_INDEX_BITS_V1) | 0x0fb3;
        let _fixture = RegisteredEmptyWaitFixture::new(pid);
        let mask = WAITSET_EVENTFD | WAITSET_TIMER0;
        let receipt =
            ws::register_blocked_wait_dispatch(pid, mask, Some(250), super::CALLER_WAIT_REASON)
                .unwrap();
        ws::signal(pid, WAITSET_EVENTFD);
        let waiting: Result<Option<()>, _> = ws::try_registered_wait_completion(
            pid,
            Some(&receipt),
            super::CALLER_WAIT_REASON,
            |view| {
                assert_eq!(view.pop_ready(WAITSET_EVENTFD), WAITSET_EVENTFD);
                ws::signal(pid, WAITSET_EVENTFD); // after the final non-ready FD scan
                None
            },
        );
        assert_eq!(waiting, Ok(None));
        let state = poll_recheck_snapshot(pid);
        assert!(state.blocked);
        assert_eq!(state.wait_mask, mask);
        assert_eq!(state.deadline_tick, 250);
        assert_ne!(state.ready_mask & WAITSET_EVENTFD, 0);
        ws::on_tick(250);
        assert_eq!(
            ws::try_registered_wait_completion(
                pid,
                Some(&receipt),
                super::CALLER_WAIT_REASON,
                |view| {
                    let state = view.snapshot();
                    assert_eq!(state.deadline_tick, 0);
                    assert_ne!(state.ready_mask & WAITSET_TIMER0, 0);
                    view.pop_ready(mask);
                    ws::signal(pid, WAITSET_EVENTFD);
                    Some(0)
                }
            ),
            Ok(Some(0))
        );
        let state = poll_recheck_snapshot(pid);
        assert!(!state.blocked);
        assert_ne!(state.ready_mask & WAITSET_EVENTFD, 0); // finish never discards later producer
    }

    #[test]
    fn registered_completion_local_binding_waits_for_dispatch_receipt_before_resumer_effects() {
        let _serial = COHORT_WAITSET_TEST_LOCK.lock();
        let pid = (0x0604 << abi::proc::PID_INDEX_BITS_V1) | 0x0fb4;
        let _fixture = RegisteredEmptyWaitFixture::new(pid);
        let receipt = ws::register_blocked_wait_dispatch(
            pid,
            WAITSET_EVENTFD,
            None,
            super::CALLER_WAIT_REASON,
        )
        .unwrap();
        ws::signal(pid, WAITSET_EVENTFD);
        let mut owner = ws::RegisteredPendingWaitV1::new();
        for phase in 0..2 {
            let token = owner.deferred_receipt();
            let result: Result<Option<()>, _> = ws::try_registered_wait_completion(
                pid,
                token.as_ref(),
                super::CALLER_WAIT_REASON,
                |_| panic!("untransferred callback"),
            );
            assert!(result.is_err());
            assert_ne!(poll_recheck_snapshot(pid).ready_mask & WAITSET_EVENTFD, 0);
            if phase == 0 {
                assert!(owner.bind_local(receipt));
            }
        }
        assert!(owner.local_receipt().unwrap().same_wait(receipt));
        assert!(!owner.bind_local(receipt));
        let mut wrong = receipt;
        wrong.generation += 1;
        assert!(!owner.transfer_after_dispatch(wrong));
        assert!(owner.deferred_receipt().is_none());
        assert!(owner.transfer_after_dispatch(receipt));
        assert!(owner.local_receipt().is_none());
        assert!(!owner.transfer_after_dispatch(receipt));
        let token = owner.deferred_receipt();
        assert_eq!(
            ws::try_registered_wait_completion(
                pid,
                token.as_ref(),
                super::CALLER_WAIT_REASON,
                |view| {
                    assert_ne!(view.pop_ready(WAITSET_EVENTFD), 0);
                    Some(4)
                }
            ),
            Ok(Some(4))
        );
    }
}
