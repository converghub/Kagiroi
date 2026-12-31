//! Signal upcall (signal migration stages B2-1 and B2-2, `abi::signal_upcall`): the
//! frame the libOS writes and its own `rt_sigreturn` reads back, and the
//! source shape of the return safe point, the fetch and kill. The
//! registration the Kernel keeps with the SVC redirect is held in
//! `kernel/tests/svc_redirect.rs`.
extern crate alloc;

#[path = "fixtures/source_order.rs"]
mod source_order;
use source_order::in_order;
#[allow(dead_code)]
#[path = "../../libraryOS/linux_libos/src/child_wait.rs"]
mod child_wait;
#[allow(dead_code)]
#[path = "../src/proc/exit_completion_value.rs"]
mod exit_completion_value;
#[allow(dead_code)]
#[path = "../../libraryOS/linux_libos/src/signal_wait.rs"]
mod signal_wait;

#[allow(dead_code)]
#[path = "../../libraryOS/linux_libos/src/signal_frame.rs"]
mod libos_frame;

#[path = "../src/proc/task_signals.rs"]
mod task_signals;

use abi::signal_upcall::{self as wire, RecordV1};

fn record() -> RecordV1 {
    let mut r = RecordV1 {
        sp: 0x7fff_e000,
        pc: 0x40_1234,
        pstate: 0x6000_0000,
        signo: 15,
        mask: 0x4005,
        ss_sp: 0x10_0000,
        ss_size: 0x4000,
        ss_flags: wire::SS_AUTODISARM,
        ..Default::default()
    };
    for (i, x) in r.x.iter_mut().enumerate() {
        *x = 0x9000 + i as u64;
    }
    r
}

#[test]
fn synchronous_frames_keep_linux_trap_facts_and_the_kernel_return_contract() {
    let mut r = record();
    let simd = [0x52; libos_frame::SIMD_BYTES];
    let causes = [
        wire::SyncCauseV1::Seccomp { nr: 174, data: 37 },
        wire::SyncCauseV1::Instruction {
            signal: wire::InstructionSignalV1::Illegal,
            address: 0x40_1234,
            esr: 0x0200_0000,
        },
        wire::SyncCauseV1::Instruction {
            signal: wire::InstructionSignalV1::Breakpoint,
            address: 0x40_5678,
            esr: 0xf200_00a1,
        },
    ];
    for cause in causes {
        r.set_synchronous(cause);
        let mut frame = [0; libos_frame::TOTAL];
        libos_frame::encode(&mut frame, &r, &simd, r.ss_flags).unwrap();

        // Linux's trap facts: si_signo, si_code, and per cause the call or
        // the fault address (the Kernel's own frame writer, retired in
        // stage B2-2, wrote the same bytes).
        let word32 = |at: usize| u32::from_le_bytes(frame[at..at + 4].try_into().unwrap());
        let word64 = |at: usize| u64::from_le_bytes(frame[at..at + 8].try_into().unwrap());
        assert_eq!(word32(0), cause.signo());
        assert_eq!(word32(8), 1);
        match cause {
            wire::SyncCauseV1::Seccomp { nr, data } => {
                assert_eq!(word32(4), u32::from(data));
                assert_eq!(word64(16), r.pc);
                assert_eq!(word32(24), nr);
                assert_eq!(word32(28), wire::AUDIT_ARCH_AARCH64);
            }
            wire::SyncCauseV1::Instruction { address, esr, .. } => {
                assert_eq!(word64(16), address);
                assert_eq!(word64(128 + 176), address, "fault_address");
                let at = 128 + 176 + 288 + libos_frame::FPSIMD_BYTES;
                assert_eq!(
                    (word32(at), word32(at + 4), word64(at + 8)),
                    (0x4553_5201, 16, esr)
                );
            }
        }
        let restored =
            libos_frame::decode(&frame).expect("the libOS reads the Linux sigreturn layout");
        assert_eq!(restored.pc, r.pc);
    }
    r.info_tag = u32::MAX;
    let mut untouched = [0xa5; libos_frame::TOTAL];
    assert!(libos_frame::encode(&mut untouched, &r, &simd, 0).is_err());
    assert_eq!(untouched, [0xa5; libos_frame::TOTAL]);
}

#[test]
fn synchronous_traps_require_the_opted_in_address_space_and_cannot_resume_on_refusal() {
    // An instruction exception inside the libOS is never the application's.
    in_order(
        "proc/event_upcall.rs",
        "    pub(crate) fn synchronous(",
        &[
            "svc_redirect::signal_upcall(pid)",
            "!upcall.synchronous",
            "instruction && upcall.excludes(&config, pc)",
            "slot_occupied(identity)",
        ],
    );
    in_order(
        "proc/event_upcall.rs",
        "\npub(crate) fn synchronous(",
        &[
            "Delivery::synchronous(pid, pc, pstate, instruction)",
            "signals.handler_mask(bit)",
            "record.set_synchronous(cause)",
            "delivery.enter(tf, stack, record)",
        ],
    );
    in_order(
        "proc/event_upcall.rs",
        "pub(crate) fn enter(",
        &["slots.insert(", "set_user_control("],
    );
    // A refused delivery ends the process.
    in_order(
        "arch/aarch64/syscall/el0_abort_access.rs",
        "pub(super) fn handle_user_fault(",
        &[
            "event_upcall::synchronous(pid, tf, elr, spsr, cause)",
            "thread_exit::force_exit_group_from_fault(",
        ],
    );
    in_order(
        "proc/call_filter_active.rs",
        "fn trap(",
        &[
            "if !super::event_upcall::synchronous(",
            "terminate(pid, true);",
        ],
    );
}

/// The return safe point never enters the libOS from inside it, keeps the
/// interrupted registers itself, and hands a record over once.
#[test]
fn the_safe_point_enters_the_libos_only_outside_it_and_writes_no_user_memory() {
    in_order(
        "proc/event_upcall.rs",
        "pub(crate) fn before_return(",
        &[
            "Delivery::asynchronous(pid, pstate)",
            "dequeue(pid, &delivery,",
            "delivery.enter(tf, stack, record)",
        ],
    );
    in_order(
        "proc/event_upcall.rs",
        "pub(crate) fn asynchronous(",
        &["upcall.excludes(&config, pc)", "slot_occupied(identity)"],
    );
    // Only a successful copy consumes the observed delivery.
    in_order(
        "proc/event_upcall.rs",
        "pub(crate) fn fetch(",
        &[
            "copy(&held.record.to_bytes())?",
            "slots.get(&pid) != Some(&held)",
            "slots.remove(&pid);",
        ],
    );
    in_order(
        "proc/event_upcall.rs",
        "pub(crate) fn notify_parent(",
        &[".queue_notice(", "publish_event(target)"],
    );
}

/// An exec by a thread that is not the leader: the leader takes its frame and
/// its image, in that order, before that thread can end; nothing changes
/// before every check has passed; and nobody but the leader returns.
#[test]
fn a_leader_goes_on_as_the_thread_that_finished_an_image() {
    in_order(
        "proc/succession.rs",
        "fn answer(leader: u32, heir: u32, tf: &mut TrapFrame) {",
        &[
            "judge(heir, leader).ok().and_then(|()| crate::sched::config::prepare_affinity_transfer(heir, leader))",
            "let Some(placement) = placement.filter(|_| own_image_custody::succeed(heir, leader)) else {",
            "CLAIMS.lock().refuse(leader)",
            "return;",
            "CLAIMS.lock().take(leader)",
            "drop(placement); own_image_custody::discard_owner(leader); return;",
            "placement.commit();",
            "state.signals.succeed(signals)",
            "frame.enter(tf);",
        ],
    );
    in_order(
        "proc/succession.rs",
        "fn judge(heir: u32, leader: u32)",
        &[
            "own_image_custody::inheritable(heir, leader)?;",
            "!lives(leader, &members) || !only_these_run(heir, &members)",
            "alike(ours, theirs)",
        ],
    );
    // The leader is alone in the address space before the claim ends.
    in_order(
        "proc/succession.rs",
        "fn outlast(leader: u32, tf: &mut TrapFrame) {",
        &[
            "retained_exit::try_retain(member, RetainedExit::Thread, 0)",
            "membership::roster_len(leader) > 1",
            "only_these_run(leader, &[leader])",
            "finish(leader)",
            "tf.set_x(0, 0);",
        ],
    );
    // A wait that ends writes its count over x0: the answer comes after it.
    in_order(
        "proc/succession.rs",
        "pub(crate) fn before_return(",
        &[
            "end_wait(pid);",
            "Part::Await => park(",
            "Part::Collect =>",
            "finish(membership::leader(pid));",
            "tf.set_x(0, -EBUSY as u64);",
        ],
    );
    // A kill or a group's exit comes first, and either ends the claim.
    in_order(
        "proc/thread_exit.rs",
        "pub(crate) fn before_linux_user_return(",
        &[
            "let Some((group, wait_for_peers, reason)) = intent else {",
            "if super::succession::before_return(pid, tf, withdraw) { return true; }",
            "return super::event_upcall::before_return(pid, tf, pstate);",
            "super::succession::abandon(pid);",
        ],
    );
    // An image for the leader is no image of the thread that built it.
    in_order(
        "proc/own_image_custody.rs",
        "fn swap(caller: u32,",
        &[
            "if stage.subject() != caller { put_back(stage); return Err(-EBUSY); }",
            "stage.reserve_own_swap()",
        ],
    );
}

/// A refused synchronous termination marks the group: a kill is not lost.
#[test]
fn kill_is_asynchronous_and_dispositions_are_shared_by_the_group() {
    in_order(
        "proc/thread_exit.rs",
        "fn linux_deliver_signal(",
        &[
            "event_upcall::needs_termination(",
            "TASKS.terminate_group(",
            "linux_cleanup_thread_group_exit(",
        ],
    );
    in_order(
        "proc/call_filter_active.rs",
        "pub(crate) fn terminate_group(",
        &[
            "if release(&members)",
            "let mut states = self.lock();",
            "mark_fatal(&mut states, survivor, true, signal);",
            "drop(states);",
            // Without it a member asleep on another core lives on until its
            // wait ends (about a second).
            "super::event_upcall::wake_waiter(tid);",
        ],
    );
    in_order(
        "proc/event_upcall.rs",
        "pub(crate) fn offer_event(",
        &[
            "domain == Some(target.pid_ns.domain_id())",
            "target.signals.offer(",
            "admit_init(same, handled)",
            "if outcome == Offer::Queued {",
            "publish_event(tid)",
        ],
    );
}

/// The ready bit alone left a waiter whose core had taken other work asleep
/// until its own deadline (12-28): it has no run-queue row to be found by.
#[test]
fn every_signal_wake_also_makes_its_waiter_runnable() {
    in_order(
        "proc/event_upcall.rs",
        "pub(crate) fn wake_waiter(",
        &[
            "crate::sched::waitset::signal(tid, abi::waitset::WAITSET_SIGNAL);",
            "crate::sched::wake_pid(tid);",
        ],
    );
    in_order(
        "proc/event_upcall.rs",
        "fn publish_event(",
        &["arm(tid);", "wake_waiter(tid);"],
    );
    in_order(
        "proc/event_upcall.rs",
        "fn wake_peers(",
        &["publish_event(tid);", "wake_waiter(tid);"],
    );
}

/// A copy must finish before its claim. A failed copy never consumed the
/// signal, so concurrent discards cannot be undone.
#[test]
fn a_take_reports_a_pending_signal_of_the_set_and_loses_none() {
    in_order(
        "proc/event_upcall.rs",
        "fn take_in_set(",
        &[
            "if !wire::take_valid_v1(out, flags) {",
            "signals.begin_copy(set, wire::SIGCHLD)",
            "if let Err(errno) = io_copy::write_current(",
            "return errno;",
            "signals.commit_copy(read)",
        ],
    );
}

#[test]
fn event_admission_and_pending_delivery_share_the_exact_disposition() {
    use task_signals::{Offer, TaskSignals};
    for flags in 0u8..64 {
        let handled = flags & 1 != 0;
        let ignored = flags & 2 != 0;
        let blocked = flags & 4 != 0;
        let forced = flags & 8 != 0;
        let fatal = flags & 16 != 0;
        let reject = flags & 32 != 0;
        let bit = 1u64 << 63;
        let mut task = TaskSignals::<u64>::new();
        task.set_disposition(bit, handled, ignored, false);
        task.replace_mask(if blocked { bit } else { 0 });
        task.queue(1);
        let actual = task.offer(bit, forced, fatal, |seen| {
            assert_eq!(seen, handled);
            if reject {
                Err(-abi::errno::EPERM)
            } else {
                Ok(())
            }
        });
        let expected = if reject {
            Err(-abi::errno::EPERM)
        } else if forced {
            Ok(Offer::Fatal)
        } else if blocked || handled {
            Ok(Offer::Queued)
        } else if ignored || !fatal {
            Ok(Offer::Discarded)
        } else {
            Ok(Offer::Fatal)
        };
        assert_eq!(actual, expected, "flags={flags}");
        assert_eq!(
            task.peek(bit),
            (expected == Ok(Offer::Queued)).then_some(64)
        );
        assert_eq!(task.peek(1), Some(1));
    }
}

#[test]
fn one_execution_owns_the_selected_signal_and_restored_mask() {
    use task_signals::{PendingSignal, TaskSignals};

    let mut task = TaskSignals::new();
    let bit = 1 << 14;
    task.set_disposition(bit, true, false, false);
    task.replace_mask(bit);
    task.queue(bit);
    assert_eq!(task.peek(bit), Some(15));
    assert_eq!(task.handler_mask(bit), None);
    assert!(
        task.suspend(4, Some(0), false, u64::MAX, wire::SIGCHLD, |_| false)
            .unwrap()
    );
    assert!(task.interrupt(4, None, u64::MAX, wire::SIGCHLD, |_| false));
    assert_eq!(
        task.suspend(5, None, false, u64::MAX, wire::SIGCHLD, |_| false),
        Err(-abi::errno::ESTALE)
    );
    assert!(
        task.dequeue(5, u64::MAX, wire::SIGCHLD, |_| false)
            .is_none()
    );
    let (PendingSignal::Handler { sig, mask, .. }, restore) =
        task.dequeue(4, u64::MAX, wire::SIGCHLD, |_| false).unwrap()
    else {
        panic!("the selection belongs to execution 4");
    };
    assert_eq!((sig, mask, restore, task.mask()), (15, 0, Some(bit), bit));
    assert!(
        task.dequeue(4, u64::MAX, wire::SIGCHLD, |_| false)
            .is_none()
    );
    task.reset_caught();
    assert_eq!(task.disposition_masks(), (0, 0));
    task.after_clone();
}

/// A leader that goes on as another thread of its group blocks what that one
/// blocked; what waited for either still waits, and a wait's own mask is gone.
#[test]
fn a_thread_that_goes_on_as_another_keeps_that_ones_mask_and_both_ones_signals() {
    use task_signals::TaskSignals;
    let (own, heirs) = (1u64 << 9, 1u64 << 11);
    let mut leader = TaskSignals::<u64>::new();
    leader.set_disposition(own | heirs, true, false, false);
    leader.replace_mask(own);
    leader.queue(own);
    assert!(
        leader
            .suspend(4, Some(0), false, 0, wire::SIGCHLD, |_| false)
            .is_ok()
    );
    let mut heir = TaskSignals::<u64>::new();
    heir.replace_mask(heirs);
    heir.queue(heirs);
    leader.succeed(&mut heir);
    assert_eq!(leader.mask(), heirs);
    assert_eq!(leader.peek(own | heirs), Some(10));
    assert!(leader.ordinary_pending(own) && leader.ordinary_pending(heirs));
    // Dispositions are the group's, and no wait restores the old mask.
    assert_eq!(leader.disposition_masks(), (own | heirs, 0));
    assert_eq!(
        leader.suspend(4, None, true, 0, wire::SIGCHLD, |_| false),
        Err(-abi::errno::ESTALE)
    );
    assert_eq!(leader.mask(), heirs);
}

#[test]
fn a_thread_that_goes_on_as_another_has_what_was_sent_to_that_one_alone() {
    use task_signals::TaskSignals;
    let bit = |sig: u32| 1u64 << (sig - 1);
    let (own, heirs, groups) = (bit(10), bit(12), bit(34));
    let all = own | heirs | groups;
    let send = |to: &mut TaskSignals<u64>, bit, member, sender| {
        to.queue(bit);
        to.record_origin(bit, false, member, Some((sender, 7)), 1)
            .unwrap();
    };
    for captured in [true, false] {
        let mut leader = TaskSignals::<u64>::new();
        leader.replace_mask(all);
        leader.capture_origins(groups).unwrap();
        let mut heir = leader.clone();
        heir.after_clone();
        heir.capture_origins(groups).unwrap();
        if !captured {
            // The leader alone has another registration by now.
            leader = TaskSignals::<u64>::new();
            leader.replace_mask(all);
        }
        send(&mut leader, own, true, 81);
        send(&mut heir, heirs, true, 82);
        send(&mut heir, groups, false, 83);
        leader.succeed(&mut heir);
        if captured {
            // As on Linux: the leader's own ends with the thread it was.
            assert_eq!(leader.peek(own), None);
            let (sig, sent, _) = leader.take(heirs, wire::SIGCHLD).unwrap();
            assert_eq!((sig, sent.unwrap().info().pid), (12, 82));
            assert_eq!(leader.peek(groups), Some(34));
        } else {
            // Missing sender registration does not erase the destination.
            assert_eq!(leader.peek(own), None);
            assert_eq!(leader.peek(heirs), Some(12));
        }
    }
}

#[test]
fn failed_delivery_restores_a_notice_and_only_one_peer_claims_it() {
    use alloc::sync::Arc;
    use task_signals::{Notice, PendingSignal, TaskSignals};

    let mut a = TaskSignals::<u64>::new();
    let mut b = TaskSignals::<u64>::new();
    let bit = 1 << (wire::SIGCHLD - 1);
    let record = exit_completion_value::ExitReason::Exited(23).child_record(91);
    let notice = Arc::new(Notice::new(record, 7));
    a.set_disposition(bit, true, false, false);
    b.set_disposition(bit, true, false, false);
    a.queue_notice(bit, &notice);
    b.queue_notice(bit, &notice);
    let read = a.begin_copy(bit, wire::SIGCHLD).unwrap();
    assert_eq!(read.info().pid, 91);
    drop(read);
    let (
        PendingSignal::Handler {
            child: Some(child), ..
        },
        _,
    ) = a.dequeue(1, bit, wire::SIGCHLD, |_| false).unwrap()
    else {
        panic!("the restored record must be delivered");
    };
    assert_eq!(
        (child.pid, child.uid, child.code, child.status),
        (91, 7, 1, 23)
    );
    assert!(b.dequeue(2, bit, wire::SIGCHLD, |_| false).is_none());
    let anonymous = Arc::new(Notice::unrecorded());
    a.queue_notice(bit, &anonymous);
    b.queue_notice(bit, &anonymous);
    let read = a.begin_copy(bit, wire::SIGCHLD).unwrap();
    assert_eq!(read.info().code, wire::SI_USER);
    assert!(a.commit_copy(read));
    assert!(b.dequeue(2, bit, wire::SIGCHLD, |_| false).is_none());
    assert_eq!(b.peek(bit), None);
    b.queue(1);
    let (PendingSignal::Fatal(number), _) = b.dequeue(2, 1, wire::SIGCHLD, |_| true).unwrap()
    else {
        panic!("default action supplied by the personality");
    };
    assert_eq!(number, 1);
}

#[test]
fn all_child_observers_agree_without_losing_the_full_terminal_outcome() {
    use exit_completion_value::ExitReason::{Exited, Signal};
    for (reason, expected_code, expected_status) in [
        (Exited(-1), 1, 255),
        (Exited(0x1234), 1, 0x34),
        (Exited(137), 1, 137),
        (Signal(9), 2, 9),
    ] {
        let record = reason.child_record(91);
        let notice = task_signals::Notice::new(record, 7).info();
        assert_eq!(notice.status, record.status);
        assert_eq!(notice.signo, wire::SIGCHLD);
        let wait = child_wait::waitid_siginfo(record);
        let taken = signal_wait::siginfo(&notice);
        let fd = signal_wait::signalfd_siginfo(&notice);
        let mut frame = [0; libos_frame::TOTAL];
        let upcall = RecordV1 {
            signo: notice.signo,
            code: notice.code,
            pid: notice.pid,
            uid: notice.uid,
            status: notice.status,
            ..Default::default()
        };
        libos_frame::encode(&mut frame, &upcall, &[0; libos_frame::SIMD_BYTES], 0).unwrap();
        for (bytes, at) in [
            (&wait[..], 24),
            (&taken[..], 24),
            (&fd[..], 40),
            (&frame[..], 24),
        ] {
            let word =
                |offset: usize| i32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap());
            assert_eq!(word(8), expected_code);
            assert_eq!(word(at), expected_status);
        }
    }
}

#[test]
fn counter_events_are_bounded_to_one_group_and_one_claim() {
    use task_signals::{Counters, TaskSignals};
    let mut task = TaskSignals::<u32>::new();
    let mut peer = task.clone();
    peer.after_clone();
    let bit = 1 << 13;
    let tag = 0x1234_5678_accd_9944;
    for (slot, sig, tick, cookie, reserved) in [
        (wire::COUNTER_SLOTS_V1 as u64, 1, 1, 1, 0),
        (0, 0, 1, 1, 0),
        (0, 14, 0, 1, 0),
        (0, 14, 1, 0, 0),
        (0, 14, 1, 1, 1),
        (0, 9, 1, 1, 0),
        (0, 19, 1, 1, 0),
        (0, 65, 1, 1, 0),
        (0, 1 << 32 | 2, 1, 1, 0),
        (1 << 32, 1, 1, 1, 0),
    ] {
        assert_eq!(
            task.counter_event(slot, sig, tick, cookie, reserved),
            Err(-abi::errno::EINVAL)
        );
    }
    task.counter_event(0, 14, 10, tag, 0).unwrap();
    assert!(task_signals::counters_active());
    peer.observe(9);
    assert_eq!(peer.peek(bit), None);
    peer.observe(10);
    task.observe(10);
    assert!(peer.counter_due());
    peer.replace_mask(bit);
    assert!(!peer.counter_due());
    assert_eq!(peer.peek(bit), Some(14));
    let mut fork = task.clone();
    fork.after_clone();
    fork.fork_group(Counters::default());
    fork.observe(20);
    assert_eq!(fork.peek(bit), None);
    let event = task.begin_copy(bit, wire::SIGCHLD).unwrap();
    // Failed copy. The very same event remains available.
    assert_eq!(event.info().signo, 14);
    drop(event);
    assert_eq!(task.peek(bit), Some(14));
    let a = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    let b = peer.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    let info = b.info();
    assert_eq!(info.code, wire::COUNTER_EVENT_V1);
    assert_eq!(u64::from(info.pid) | (u64::from(info.uid) << 32), tag);
    assert!(b.claim());
    assert!(!a.claim());
    assert_eq!(task.peek(bit), None);
    assert_eq!(peer.peek(bit), None);
    task.counter_event(0, 14, 5, 2, 0).unwrap();
    let old = task.begin_copy(bit, wire::SIGCHLD).unwrap();
    peer.counter_event(0, 14, 100, 3, 0).unwrap();
    assert!(!old.event.as_ref().unwrap().claim());
    assert!(!task.commit_copy(old));
    assert_eq!(task.peek(bit), None);
    task.observe(100);
    assert_eq!(task.peek(bit), Some(14));
    peer.counter_event(0, 0, 0, 0, 0).unwrap();
    assert_eq!(task.peek(bit), None);
    peer.counter_event(31, 14, 1, 4, 0).unwrap();
    drop(peer);
    assert_eq!(task.peek(bit), Some(14));
    let retired = task.separate_group(Counters::default());
    task.reset_caught();
    task.observe(u64::MAX);
    assert_eq!(task.peek(bit), None);
    drop(retired);
}

#[test]
fn timed_notice_and_ordinary_events_have_independent_pending_records() {
    use task_signals::{PendingSignal, TaskSignals};
    let mut task = TaskSignals::<u32>::new();
    let bit = 1 << 13;
    task.set_disposition(bit, true, false, false);
    task.counter_event(3, 14, 5, 20, 0).unwrap();
    task.counter_event(0, 14, 6, 21, 0).unwrap();
    task.observe(6);
    task.queue(bit);
    assert!(task.take(bit, wire::SIGCHLD).unwrap().1.is_none());
    task.replace_mask(bit);
    assert!(!task.interrupt(1, None, u64::MAX, wire::SIGCHLD, |_| false));
    assert!(
        task.suspend(1, Some(0), false, u64::MAX, wire::SIGCHLD, |_| false)
            .unwrap()
    );
    let Some((
        PendingSignal::Handler {
            sig: 14,
            child: Some(info),
            ..
        },
        Some(old),
    )) = task.dequeue(1, u64::MAX, wire::SIGCHLD, |_| false)
    else {
        panic!()
    };
    assert_eq!(
        (old, info.pid, info.code),
        (bit, 20, wire::COUNTER_EVENT_V1)
    );
    assert_eq!(
        task.take(bit, wire::SIGCHLD).unwrap().1.unwrap().info().pid,
        21
    );
}

#[test]
fn timer_payload_and_overrun_use_the_timer_union_on_every_path() {
    let mut r = record();
    r.signo = wire::SIGCHLD;
    r.code = signal_wait::SI_TIMER;
    r.pid = 17;
    r.uid = 74;
    r.status = 0xfedcba98u32 as i32;
    r.info_extra = 0x9abcdef0;
    let t = wire::TakenV1 {
        signo: r.signo,
        code: r.code,
        pid: r.pid,
        uid: r.uid,
        status: r.status,
        reserved: r.info_extra,
    };
    let info = signal_wait::siginfo(&t);
    let descriptor = signal_wait::signalfd_siginfo(&t);
    let mut frame = [0u8; libos_frame::TOTAL];
    libos_frame::encode(&mut frame, &r, &[0; libos_frame::SIMD_BYTES], 0).unwrap();
    assert_eq!(frame[..128], info);
    let read = |bytes: &[u8], i: usize| u32::from_le_bytes(bytes[i..i + 4].try_into().unwrap());
    assert_eq!(
        [8, 16, 20, 24, 28].map(|i| read(&info, i)),
        [(-2i32) as u32, 17, 74, 0xfedcba98, 0x9abcdef0]
    );
    assert_eq!(
        [8, 12, 16, 24, 32, 40, 44, 48, 52].map(|i| read(&descriptor, i)),
        [
            (-2i32) as u32,
            0,
            0,
            17,
            74,
            0,
            0xfedcba98,
            0xfedcba98,
            0x9abcdef0
        ]
    );
}

#[test]
fn an_eligible_edge_survives_stop_but_not_full_retirement() {
    use task_signals::TaskSignals;
    let mut task = TaskSignals::<u32>::new();
    assert!(task.same_counters(&task.clone()));
    let bit = 1 << 13;
    let keep = wire::COUNTER_KEEP_READY_V1;
    task.counter_event(1, 14, 100, 1001, 0).unwrap();
    task.observe(99);
    assert_eq!(task.counter_event(1, 0, 0, 0, keep), Ok(0));
    task.observe(100);
    assert_eq!(task.peek(bit), None);
    task.counter_event(1, 14, 100, 1002, 0).unwrap();
    assert_eq!(task.counter_event(1, 0, 0, 0, keep), Ok(1));
    let a = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    assert_eq!(a.info().pid, 1002);
    task.counter_event(1, 14, 100, 1002, 0).unwrap();
    assert!(!a.claim());
    task.set_disposition(bit, false, true, true);
    assert!(!task.interrupt(1, None, u64::MAX, wire::SIGCHLD, |_| true));
    assert!(task.counter_discarded(1, 1002));
    assert!(!task.counter_discarded(1, 1001));
    task.counter_event(1, 14, 100, 1003, 0).unwrap();
    assert!(!task.counter_discarded(1, 1002));
    assert_eq!(task.counter_event(1, 14, 101, 1004, keep), Ok(1));
    assert_eq!(task.peek(bit), Some(14));
    task.counter_event(1, 0, 0, 0, 0).unwrap();
    assert_eq!(task.peek(bit), None);
}

#[test]
fn a_combined_claim_is_atomic_even_when_the_first_copy_loses() {
    use task_signals::TaskSignals;
    let mut a = TaskSignals::<u32>::new();
    let bit = 1u64 << 13;
    let keep = wire::COUNTER_KEEP_READY_V1;
    a.observe(10);
    a.counter_event(2, 14, 10, 200, keep).unwrap();
    let first = a.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    assert_eq!(a.counter_event(2, 14, 11, 201, keep), Ok(1));
    a.observe(11);
    let both = a.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    assert_eq!((both.info().pid, both.info().status), (201, 1));
    // A peer commits the initial ready edge between copy and claim.
    assert!(first.claim());
    assert!(!both.claim());
    let rest = a.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    assert_eq!((rest.info().pid, rest.info().status), (201, 0));
    assert!(rest.claim());
    assert_eq!(a.peek(bit), None);
    for cookie in 300..304 {
        a.counter_event(2, 14, 11, cookie, keep).unwrap();
    }
    let joined = a.begin_copy(bit, wire::SIGCHLD).unwrap();
    assert_eq!((joined.info().pid, joined.info().status), (303, 3));
    // A failed copy changes neither count nor identity.
    drop(joined);
    assert_eq!(a.counter_event(2, 0, 0, 0, keep), Ok(1));
    assert_eq!(a.counter_event(2, 0, 0, 0, keep), Ok(2));
    let joined = a.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    assert_eq!((joined.info().pid, joined.info().status), (303, 3));
    assert!(joined.claim());
    assert_eq!(a.peek(bit), None);
}

#[test]
fn a_discard_retires_only_eligible_edges_on_the_same_channel() {
    use task_signals::TaskSignals;
    let mut task = TaskSignals::<u32>::new();
    let bit = 1 << 13;
    let keep = wire::COUNTER_KEEP_READY_V1;
    task.observe(10);
    task.counter_event(0, 14, 9, 91, keep).unwrap();
    task.counter_event(0, 14, 10, 92, keep).unwrap();
    task.counter_event(1, 14, 11, 93, keep).unwrap();
    task.counter_event(2, 15, 10, 94, keep).unwrap();
    let mut other = task.clone();
    let outstanding = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    other.set_disposition(bit, false, true, true);
    assert!(!outstanding.claim());
    assert_eq!(task.peek(bit), None);
    assert_eq!(task.peek(!0), Some(15));
    assert!(task.counter_discarded(0, 91));
    assert!(task.counter_discarded(0, 92));
    assert!(!task.counter_discarded(1, 93));
    task.observe(11);
    let fresh = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    assert_eq!(fresh.info().pid, 93);
    assert!(fresh.claim());
}

#[test]
fn folding_an_ordinary_offer_is_opt_in_and_obeys_the_addressing_class() {
    use task_signals::TaskSignals;
    let fold = wire::COUNTER_FOLD_OFFER_V1;
    let bit = 1 << 13;
    for (flags, tick, group, folded) in [
        (fold, 10, true, true),
        (fold, 11, true, false),
        (fold, 10, false, false),
        (0, 10, true, false),
    ] {
        let mut task = TaskSignals::<u32>::new();
        task.observe(10);
        task.counter_event(0, 14, tick, 1, flags).unwrap();
        assert!(!task.ordinary_pending(bit));
        task.queue(bit);
        if group {
            task.fold_group_offer(bit, 10);
        }
        assert_eq!(task.ordinary_pending(bit), !folded);
        task.observe(11);
        if !folded {
            assert!(task.take(bit, wire::SIGCHLD).unwrap().1.is_none());
        }
        let edge = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
        assert!(edge.claim());
        assert_eq!(task.peek(bit), None);
    }
    assert!(!wire::counter_event_valid_v1(0, 0, 0, 0, fold));
}

#[test]
fn shared_claim_collects_only_opted_in_due_edges_on_the_same_channel() {
    use task_signals::TaskSignals;
    let join = wire::COUNTER_JOIN_EARLIER_V1;
    let bit = 1 << 13;
    assert!(!wire::counter_event_valid_v1(0, 0, 0, 0, join));
    assert!(!wire::counter_event_valid_v1(0, 14, 3, 5, join | 16));
    for member in [false, true] {
        let mut task = TaskSignals::<u32>::new();
        task.capture_origins(0).unwrap();
        task.queue(bit);
        task.record_origin(bit, false, member, Some((21, 4)), 7)
            .unwrap();
        task.counter_event(32, 14, 9, 102, join).unwrap();
        task.counter_event(31, 14, 9, 103, 0).unwrap();
        task.counter_event(30, 15, 9, 104, join).unwrap();
        task.counter_event(29, 14, 12, 105, join).unwrap();
        task.observe(10);
        let attempt = task.begin_copy(bit, wire::SIGCHLD).unwrap();
        assert_eq!(attempt.info().pid, 21);
        drop(attempt);
        assert!(!task.counter_joined(32, 102));
        let first = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
        let stale = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
        assert!(first.claim());
        assert!(!stale.claim());
        assert_eq!(task.counter_joined(32, 102), !member);
        assert!(!task.counter_discarded(32, 102));
        for (slot, cookie) in [(32, 101), (31, 103), (30, 104), (29, 105)] {
            assert!(!task.counter_joined(slot, cookie));
        }
        if member {
            let next = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
            assert_eq!(next.info().pid, 102);
            assert!(next.claim());
        }
        let last = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
        assert_eq!(last.info().pid, 103);
        assert!(last.claim());
        assert_eq!(task.peek(bit), None);
        assert_eq!(task.peek(!0), Some(15));
        task.observe(12);
        assert_eq!(task.peek(!0), Some(14));
    }
}

#[test]
fn shared_claim_binds_the_sampled_generation_including_retained_edges() {
    use task_signals::TaskSignals;
    let join = wire::COUNTER_JOIN_EARLIER_V1;
    let bit = 1 << 13;
    let mut task = TaskSignals::<u32>::new();
    task.counter_event(0, 14, 7, 100, 0).unwrap();
    task.counter_event(1, 14, 9, 101, join).unwrap();
    task.observe(10);
    let earlier = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    assert_eq!(earlier.info().pid, 100);
    assert_eq!(
        task.counter_event(1, 14, 9, 102, join | wire::COUNTER_KEEP_READY_V1),
        Ok(1)
    );
    assert!(earlier.claim());
    assert!(task.counter_joined(1, 101));
    assert!(!task.counter_joined(1, 102));
    let fresh = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    assert_eq!(fresh.info().pid, 102);
    assert!(fresh.claim());
    assert!(!task.counter_joined(1, 102));

    task.counter_event(0, 14, 7, 103, 0).unwrap();
    task.counter_event(1, 14, 9, 104, join).unwrap();
    let replaced = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    task.counter_event(0, 14, 12, 105, 0).unwrap();
    assert!(!replaced.claim());
    assert!(!task.counter_joined(1, 104));
    let fresh = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    assert_eq!(fresh.info().pid, 104);
    assert!(fresh.claim());
}

#[test]
fn a_counter_bank_follows_the_exact_execution_group_and_image() {
    in_order(
        "proc/task_resources.rs",
        "pub(crate) fn clone_child(",
        &[
            "if child_group == child_pid {",
            ".fork_group(super::task_signals::Counters::prepare()?)",
            "child.signals.after_clone();",
        ],
    );
    in_order(
        "proc/task_resources.rs",
        "pub(crate) fn commit_after_selector<T>(",
        &[
            "state.replace_proc_image(next_image)",
            "state.signals.separate_group(self.counter_slots)",
            "state.signals.reset_caught()",
            "RetiredResources {",
        ],
    );
    in_order(
        "proc/resident_call.rs",
        "fn signal_target(",
        &[
            "!matches!(target, Number(Thread(_, _)))",
            "TASKS.receiver(group, mask)",
            "event_upcall::Destination { tid, group_offer }",
        ],
    );
    in_order(
        "proc/event_upcall.rs",
        "pub(crate) fn offer_event(",
        &[
            "target.signals.ordinary_pending(bit)",
            "target.signals.offer(",
            "destination.group_offer && !existed",
            "target.signals.fold_group_offer(",
            "publish_event(tid)",
        ],
    );
}

fn offer_to(
    task: &mut task_signals::TaskSignals<u32>,
    signo: u32,
    member: bool,
    pid: u32,
    uid: u32,
    now: u64,
) -> Result<(), isize> {
    let bit = 1 << (signo - 1);
    let existed = task.ordinary_pending(bit);
    task.queue(bit);
    if !member && !existed {
        task.fold_group_offer(bit, now);
    }
    let sender = task.captures_origins().then_some((pid, uid));
    task.record_origin(bit, existed, member, sender, now)
}

#[test]
fn child_and_group_offers_keep_the_first_record_and_leave_member_offers_distinct() {
    use alloc::sync::Arc;
    use task_signals::{Notice, PendingSlot, TaskSignals};
    let sig = wire::SIGCHLD;
    let bit = 1u64 << (sig - 1);
    for capture in [false, true] {
        for child_first in [false, true] {
            let mut a = TaskSignals::<u32>::new();
            a.replace_mask(bit);
            let mut b = a.clone();
            b.after_clone();
            if capture {
                a.capture_origins(0).unwrap();
                b.capture_origins(0).unwrap();
            }
            let record = exit_completion_value::ExitReason::Exited(23).child_record(91);
            let child = Arc::new(Notice::new(record, 7));
            if child_first {
                a.queue_notice(bit, &child);
                offer_to(&mut b, sig, false, 81, 0, 1).unwrap();
            } else {
                offer_to(&mut b, sig, false, 81, 0, 1).unwrap();
                a.queue_notice(bit, &child);
            }
            offer_to(&mut a, sig, true, 82, 0, 2).unwrap();
            let private = a.begin_copy(bit, sig).unwrap();
            assert_eq!(private.info().pid, if capture { 82 } else { 0 });
            if !capture {
                assert_eq!(private.slot, PendingSlot::Member);
            }
            assert!(a.commit_copy(private));
            let first = b.begin_copy(bit, sig).unwrap();
            let expected = match (child_first, capture) {
                (true, _) => 91,
                (false, true) => 81,
                (false, false) => 0,
            };
            assert_eq!(first.info().pid, expected);
            assert!(b.commit_copy(first));
            // The last wake can follow a successful copy on a peer.
            b.queue_notice(bit, &child);
            assert_eq!(a.peek(bit), None);
            assert_eq!(b.peek(bit), None);
        }
    }
}

#[test]
fn refusing_a_copy_preserves_dormant_senders_at_each_address() {
    use task_signals::{Counters, PendingSlot, TaskSignals};
    for member in [false, true] {
        let bit = 1u64 << 9;
        let mut owner = TaskSignals::<u32>::new();
        owner.capture_origins_for(0, true).unwrap();
        offer_to(&mut owner, 10, member, 51, 7, 4).unwrap();
        drop(owner.separate_group(Counters::default()));
        owner.reset_caught();
        let mut peer = owner.clone();
        peer.after_clone();
        let attempt = if member {
            owner.begin_copy(bit, wire::SIGCHLD)
        } else {
            peer.begin_copy(bit, wire::SIGCHLD)
        }
        .unwrap();
        assert_eq!(attempt.info().pid, 0);
        assert_eq!(
            attempt.slot,
            if member {
                PendingSlot::Member
            } else {
                PendingSlot::Group
            }
        );
        drop(attempt);
        owner.capture_origins_for(0, true).unwrap();
        let exact = owner.begin_copy(bit, wire::SIGCHLD).unwrap();
        assert_eq!((exact.info().pid, exact.info().uid), (51, 7));
        assert!(owner.commit_copy(exact));
        assert_eq!(owner.peek(bit), None);
        assert_eq!(peer.peek(bit), None);
    }
}

#[test]
fn stale_anonymous_copies_cannot_restore_or_steal_a_replacement() {
    use task_signals::TaskSignals;
    let bit = 1u64 << 9;
    for member in [false, true] {
        for replacement in [false, true] {
            for copied in [false, true] {
                let mut task = TaskSignals::<u32>::new();
                let mut peer = task.clone();
                peer.after_clone();
                offer_to(&mut task, 10, member, 71, 2, 1).unwrap();
                let old = task.begin_copy(bit, wire::SIGCHLD).unwrap();
                task.set_disposition(bit, false, true, true);
                peer.set_disposition(bit, false, true, true);
                if replacement {
                    task.set_disposition(bit, true, false, false);
                    offer_to(&mut task, 10, member, 72, 2, 2).unwrap();
                }
                if copied {
                    assert!(!task.commit_copy(old));
                } else {
                    drop(old);
                }
                assert_eq!(task.peek(bit), replacement.then_some(10));
                assert_eq!(peer.peek(bit), (replacement && !member).then_some(10));
                if replacement {
                    let new = task.begin_copy(bit, wire::SIGCHLD).unwrap();
                    assert!(task.commit_copy(new));
                }
                assert_eq!(task.peek(bit), None);
                assert_eq!(peer.peek(bit), None);
            }
        }
    }
}

#[test]
fn an_old_private_copy_cannot_complete_a_reissued_read() {
    let mut owner = task_signals::TaskSignals::<u32>::new();
    let bit = 1u64 << 9;
    owner.raise(bit);
    let old = owner.begin_copy(bit, wire::SIGCHLD).unwrap();
    owner.set_disposition(bit, false, true, true);
    owner.set_disposition(bit, true, false, false);
    owner.raise(bit);
    let current = owner.begin_copy(bit, wire::SIGCHLD).unwrap();
    assert!(!owner.commit_copy(old));
    assert!(owner.commit_copy(current));
    assert_eq!(owner.peek(!0), None);
}

#[test]
fn returning_an_event_targets_only_the_member_that_raised_it() {
    use task_signals::{PendingSlot, TaskSignals};
    in_order(
        "proc/event_upcall.rs",
        "pub(crate) fn queue_event(",
        &[
            "self.with_signals(tid, |signals| signals.raise(bit))",
            "publish_event(tid)",
        ],
    );
    let mut leader = TaskSignals::<u32>::new();
    let mut caller = leader.clone();
    caller.after_clone();
    let (old, survivor, group) = (1u64 << 9, 1u64 << 11, 1u64 << 1);
    leader.raise(old);
    caller.raise(survivor);
    offer_to(&mut leader, 2, false, 11, 1, 1).unwrap();
    assert_eq!(leader.peek(survivor), None);
    assert_eq!(caller.peek(old), None);
    leader.succeed(&mut caller);
    assert_eq!(leader.peek(old), None);
    assert_eq!(leader.peek(!0), Some(12));
    let first = leader.begin_copy(!0, wire::SIGCHLD).unwrap();
    assert_eq!((first.sig, first.slot), (12, PendingSlot::Member));
    assert!(leader.commit_copy(first));
    assert_eq!(leader.peek(group), Some(2));
}

#[test]
fn succession_carries_exact_addresses_with_or_without_sender_registration() {
    use task_signals::{Counters, PendingSlot, TaskSignals};
    let (own, heirs) = (1 << 9, 1 << 11);
    for (old, new) in [(false, false), (true, false), (false, true), (true, true)] {
        // The group may have selected a third thread. Its exit must not
        // consume a shared event, even on the old leader's own channel.
        for order in [None, Some(false), Some(true)] {
            let mut leader = TaskSignals::<u32>::new();
            leader.replace_mask(own | heirs);
            let mut heir = leader.clone();
            heir.after_clone();
            let mut peer = leader.clone();
            peer.after_clone();
            if old {
                leader.capture_origins(0).unwrap();
            }
            if new {
                heir.capture_origins(0).unwrap();
                peer.capture_origins(0).unwrap();
            }
            if order == Some(true) {
                offer_to(&mut peer, 10, false, 40, 1, 1).unwrap();
            }
            offer_to(&mut leader, 10, true, 41, 1, 2).unwrap();
            offer_to(&mut heir, 12, true, 42, 1, 3).unwrap();
            if order == Some(false) {
                offer_to(&mut peer, 10, false, 43, 1, 4).unwrap();
            }
            assert_eq!(leader.peek(own), Some(10));
            assert_eq!(heir.peek(own), order.map(|_| 10));
            assert_eq!(heir.peek(heirs), Some(12));
            assert_eq!(leader.peek(heirs), None);
            assert_eq!(peer.peek(heirs), None);
            leader.succeed(&mut heir.clone());
            drop((peer, heir));
            drop(leader.separate_group(Counters::default()));
            leader.reset_caught();
            assert!(!leader.captures_origins());
            assert_eq!(leader.mask(), own | heirs);
            let (sig, sender, address) = leader.take(!0, wire::SIGCHLD).unwrap();
            assert_eq!((sig, address), (12, PendingSlot::Member));
            assert!(sender.is_none());
            if order.is_some() {
                let (sig, sender, address) = leader.take(!0, wire::SIGCHLD).unwrap();
                assert_eq!((sig, address), (10, PendingSlot::Group));
                assert!(sender.is_none());
            }
            assert_eq!(leader.peek(!0), None);
        }
    }
}

#[test]
fn failed_copy_and_interrupt_preserve_two_addresses_on_the_same_channel() {
    use task_signals::{Counters, Offer, PendingSignal, PendingSlot, TaskSignals};
    let bit = 1 << 9;
    let mut member = TaskSignals::<u32>::new();
    member.set_disposition(bit, true, false, false);
    let mut peer = member.clone();
    peer.after_clone();
    offer_to(&mut member, 10, true, 1, 1, 1).unwrap();
    offer_to(&mut member, 10, true, 2, 1, 2).unwrap();
    assert_eq!(peer.peek(bit), None);
    let read = member.begin_copy(bit, wire::SIGCHLD).unwrap();
    assert_eq!(read.slot, PendingSlot::Member);
    assert!(read.event.is_none());
    offer_to(&mut peer, 10, false, 3, 1, 3).unwrap();
    drop(read);
    let mut fork = member.clone();
    fork.fork_group(Counters::default());
    fork.after_clone();
    assert_eq!(fork.peek(bit), None);
    let read = peer.begin_copy(bit, wire::SIGCHLD).unwrap();
    assert_eq!(read.slot, PendingSlot::Group);
    assert!(read.event.is_none());
    assert_eq!(peer.peek(bit), None);
    assert_eq!(member.peek(bit), Some(10));
    drop(read);
    assert_eq!(
        member.offer(bit, false, true, |_| Err(-abi::errno::EPERM)),
        Err(-abi::errno::EPERM)
    );
    assert_eq!(member.offer(bit, true, true, |_| Ok(())), Ok(Offer::Fatal));
    assert!(member.interrupt(1, Some(bit), bit, wire::SIGCHLD, |_| false));
    assert_eq!(member.peek(bit), Some(10));
    assert_eq!(peer.take(bit, wire::SIGCHLD).unwrap().2, PendingSlot::Group);
    assert_eq!(member.peek(bit), None);
    assert!(matches!(
        member.dequeue(1, bit, wire::SIGCHLD, |_| false),
        Some((PendingSignal::Handler { sig: 10, child: None, .. }, Some(saved))) if saved == bit
    ));
    assert_eq!(member.mask(), bit);
    assert_eq!(peer.peek(bit), None);
}

#[test]
fn taking_a_dormant_offer_invalidates_only_its_own_sender() {
    use task_signals::{Counters, PendingSlot, TaskSignals};
    let bit = 1 << 9;
    for take_member in [true, false] {
        let mut task = TaskSignals::<u32>::new();
        task.capture_origins_for(0, true).unwrap();
        offer_to(&mut task, 10, true, 51, 7, 1).unwrap();
        offer_to(&mut task, 10, false, 52, 7, 2).unwrap();
        drop(task.separate_group(Counters::default()));
        task.reset_caught();
        let mut peer = task.clone();
        peer.after_clone();
        let (owner, expected) = if take_member {
            (&mut task, PendingSlot::Member)
        } else {
            (&mut peer, PendingSlot::Group)
        };
        let (_, sender, slot) = owner.take(bit, wire::SIGCHLD).unwrap();
        assert!(sender.is_none());
        assert_eq!(slot, expected);
        offer_to(owner, 10, take_member, 53, 7, 3).unwrap();
        task.capture_origins_for(0, true).unwrap();
        // The replacement bit is anonymous. Only the opposite address
        // can recover a sender from the preceding image.
        for member in [true, false] {
            let (_, sender, slot) = task.take(bit, wire::SIGCHLD).unwrap();
            if take_member == member {
                assert!(sender.is_none());
                assert_eq!(slot, expected);
            } else {
                let origin = sender.unwrap();
                assert_eq!(origin.info().pid, if member { 51 } else { 52 });
                assert!(origin.claim());
            }
        }
        assert_eq!(task.peek(bit), None);
        assert_eq!(peer.peek(bit), None);
    }
}

#[test]
fn discard_and_timer_folding_respect_anonymous_destinations() {
    use task_signals::{PendingSlot, TaskSignals};
    let bit = 1 << 13;
    let mut task = TaskSignals::<u32>::new();
    let mut peer = task.clone();
    peer.after_clone();
    task.counter_event(0, 14, 4, 1, wire::COUNTER_FOLD_OFFER_V1)
        .unwrap();
    task.observe(5);
    offer_to(&mut task, 14, true, 61, 1, 4).unwrap();
    offer_to(&mut task, 14, false, 62, 1, 5).unwrap();
    assert_eq!(
        task.take(bit, wire::SIGCHLD).unwrap().2,
        PendingSlot::Member
    );
    let timer = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    assert_eq!(timer.info().code, wire::COUNTER_EVENT_V1);
    assert!(timer.claim());
    assert_eq!(task.peek(bit), None);
    offer_to(&mut task, 14, true, 63, 1, 6).unwrap();
    offer_to(&mut task, 14, false, 64, 1, 7).unwrap();
    assert_eq!(peer.peek(bit), Some(14));
    task.set_disposition(bit, false, true, true);
    assert_eq!(task.peek(bit), None);
    assert_eq!(peer.peek(bit), None);
}

#[test]
fn the_first_edge_orders_a_coalesced_alarm_but_the_latest_arm_owns_its_claim() {
    let keep = wire::COUNTER_KEEP_READY_V1;
    let join = wire::COUNTER_JOIN_EARLIER_V1;
    for later in [8, 9] {
        let mut t = task_signals::TaskSignals::<u32>::new();
        t.counter_event(1, 14, 8, 101, keep | join).unwrap();
        t.counter_event(2, 14, later, 202, keep).unwrap();
        t.observe(10);
        assert_eq!(t.counter_event(1, 14, 11, 303, keep | join), Ok(1));
        t.observe(12);
        assert_eq!(t.counter_event(1, 0, 0, 0, keep), Ok(1));
        let a = t.take(!0, wire::SIGCHLD).unwrap().1.unwrap();
        assert_eq!((a.info().pid, a.info().status), (303, 1));
        assert!(a.claim());
        let b = t.take(!0, wire::SIGCHLD).unwrap().1.unwrap();
        assert_eq!(b.info().pid, 202);
        assert!(b.claim());
        assert_eq!(t.peek(!0), None);
    }
}

#[test]
fn pending_origins_survive_a_matching_exclusive_image_exchange_once() {
    use task_signals::{Counters, TaskSignals};
    let mut t = TaskSignals::<u32>::new();
    t.capture_origins_for(1 << 35, true).unwrap();
    offer_to(&mut t, 14, false, 5, 60, 5).unwrap();
    offer_to(&mut t, 14, true, 6, 61, 6).unwrap();
    for n in [7, 8] {
        offer_to(&mut t, 36, false, n, 62, 7).unwrap();
    }
    t.counter_event(1, 15, 6, 90, 0).unwrap();
    t.observe(9);
    drop(t.separate_group(Counters::default()));
    t.reset_caught();
    assert!(!t.captures_origins());
    assert_eq!(t.peek(!0), Some(14));
    let mut peer = t.clone();
    peer.after_clone();
    assert_eq!(
        peer.capture_origins_for(1 << 35, true),
        Err(-abi::errno::EBUSY)
    );
    t.capture_origins_for(1 << 35, true).unwrap();
    t.observe(10);
    let join = wire::COUNTER_JOIN_EARLIER_V1;
    t.counter_event(2, 14, 8, 80, join).unwrap();
    for (n, member) in [(6, true), (5, false), (7, false), (8, false)] {
        let event = t.take(!0, wire::SIGCHLD).unwrap().1.unwrap();
        assert_eq!(event.info().pid, n);
        assert_eq!(event.info().code == wire::MEMBER_OFFER_V1, member);
        assert!(event.claim());
        assert_eq!(t.counter_joined(2, 80), !member);
    }
    assert_eq!(t.peek(!0), None);
}

#[test]
fn an_ordinary_take_discard_or_incompatible_registration_cannot_restore_a_sender() {
    use task_signals::{Counters, TaskSignals};
    for (old, new, mask) in [
        (true, false, 0),
        (true, true, 1),
        (false, true, 0),
        (true, true, 0),
    ] {
        let mut t = TaskSignals::<u32>::new();
        t.capture_origins_for(0, old).unwrap();
        for n in 10..=12 {
            offer_to(&mut t, n, n == 11, 77, 55, 8).unwrap();
        }
        drop(t.separate_group(Counters::default()));
        t.reset_caught();
        assert!(t.take(1 << 9, wire::SIGCHLD).unwrap().1.is_none());
        t.set_disposition(1 << 10, false, true, true);
        t.queue((1 << 9) | (1 << 10));
        t.capture_origins_for(mask, new).unwrap();
        for n in 10..=12 {
            let item = t.take(1 << (n - 1), wire::SIGCHLD).unwrap().1;
            assert_eq!(item.is_some(), old && new && mask == 0 && n == 12);
            if let Some(record) = item {
                assert_eq!(record.info().pid, 77);
                assert!(record.claim());
            }
        }
        assert_eq!(t.peek(!0), None);
    }
    for member in [false, true] {
        let mut t = TaskSignals::<u32>::new();
        t.capture_origins_for(0, true).unwrap();
        offer_to(&mut t, 14, member, 32, 40, 1).unwrap();
        let prior = t.take(!0, wire::SIGCHLD).unwrap().1.unwrap();
        drop(t.separate_group(Counters::default()));
        t.reset_caught();
        t.capture_origins_for(0, true).unwrap();
        assert!(t.take(!0, wire::SIGCHLD).unwrap().1.is_none());
        drop(prior);
    }
}

#[test]
fn origins_are_opt_in_and_bound_to_an_accepted_pending_event() {
    use task_signals::{Counters, TaskSignals};
    let mut task = TaskSignals::<u32>::new();
    let bit = 1 << 9;
    offer_to(&mut task, 10, false, 32, 1000, 1).unwrap();
    assert!(task.take(bit, wire::SIGCHLD).unwrap().1.is_none());
    task.capture_origins(0).unwrap();
    offer_to(&mut task, 10, true, 73, 1200, 1).unwrap();
    offer_to(&mut task, 10, true, 99, 1300, 2).unwrap();
    let first = task.begin_copy(bit, wire::SIGCHLD).unwrap();
    assert!(first.event.is_some());
    assert_eq!(first.info().pid, 73);
    drop(first);
    let again = task.begin_copy(bit, wire::SIGCHLD).unwrap();
    assert!(again.event.is_some());
    let origin = again.info();
    assert_eq!(
        (origin.pid, origin.uid, origin.code),
        (73, 1200, wire::MEMBER_OFFER_V1)
    );
    // A failed copy neither consumes the member offer nor replaces a
    // concurrently queued group offer with an older sender.
    offer_to(&mut task, 10, false, 75, 0, 3).unwrap();
    drop(again);
    let private = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    assert_eq!(private.info().pid, 73);
    assert!(private.claim());
    let retained = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    assert_eq!(
        (retained.info().pid, retained.info().code),
        (75, wire::SI_USER)
    );
    assert!(retained.claim());
    assert_eq!(task.peek(bit), None);
    offer_to(&mut task, 10, false, 45, 500, 4).unwrap();
    let mut child = task.clone();
    child.fork_group(Counters::default());
    child.after_clone();
    child.capture_origins(0).unwrap();
    assert_eq!(child.peek(!0), None);
    offer_to(&mut child, 10, true, 98, 100, 5).unwrap();
    let original = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    assert_eq!(original.info().pid, 45);
    assert!(original.claim());
    child.reset_caught();
    assert!(!child.captures_origins());
    child.capture_origins(0).unwrap();
    assert!(child.take(bit, wire::SIGCHLD).unwrap().1.is_none());
    offer_to(&mut task, 10, true, 7, 9, 6).unwrap();
    task.set_disposition(bit, false, true, true);
    task.queue(bit);
    assert!(task.take(bit, wire::SIGCHLD).unwrap().1.is_none());
}

#[test]
fn directed_offers_distinguish_scopes_and_the_group_claim_is_unique() {
    let mut a = task_signals::TaskSignals::<u32>::new();
    let bit = 1 << 9;
    a.capture_origins(0).unwrap();
    offer_to(&mut a, 10, false, 18, 2, 1).unwrap();
    offer_to(&mut a, 10, true, 19, 2, 2).unwrap();
    let mut b = a.clone();
    b.after_clone();
    b.capture_origins(0).unwrap();
    let group = b.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    assert_eq!(group.info().pid, 18);
    let member = a.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    assert_eq!(member.info().pid, 19);
    assert!(member.claim());
    let other = a.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    assert_eq!(other.info(), group.info());
    assert!(group.claim());
    assert!(!other.claim());
    assert_eq!(a.peek(bit), None);
    assert_eq!(b.peek(bit), None);
    offer_to(&mut a, 10, false, 20, 4, 4).unwrap();
    let failed = a.begin_copy(bit, wire::SIGCHLD).unwrap();
    assert!(failed.event.is_some());
    drop(failed);
    let stale = b.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    a.set_disposition(bit, false, true, true);
    offer_to(&mut b, 10, false, 21, 0, 5).unwrap();
    assert!(!stale.claim());
    assert_eq!(
        a.take(bit, wire::SIGCHLD).unwrap().1.unwrap().info().pid,
        21
    );
}

#[test]
fn queued_offers_keep_member_priority_and_order_with_eligible_edges() {
    let mut task = task_signals::TaskSignals::<u32>::new();
    let bit = 1 << 35;
    task.capture_origins(bit).unwrap();
    assert_eq!(task.origin_mask(), bit);
    assert_eq!(task.capture_origins(0), Err(-abi::errno::EBUSY));
    assert_eq!(task.origin_mask(), bit);
    task.observe(1);
    task.counter_event(0, 36, 4, 101, 0).unwrap();
    task.counter_event(1, 36, 8, 102, 0).unwrap();
    for (pid, tick) in [(1, 2), (2, 5), (3, 9)] {
        offer_to(&mut task, 36, false, pid, 1, tick).unwrap();
    }
    offer_to(&mut task, 36, true, 4, 1, 11).unwrap();
    offer_to(&mut task, 36, true, 5, 1, 12).unwrap();
    task.observe(15);
    for expected in [4, 5, 1, 101, 2, 102, 3] {
        let event = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
        assert_eq!(event.info().pid, expected);
        assert!(event.claim());
        assert!(!event.claim());
    }
    assert_eq!(task.peek(!0), None);
}

#[test]
fn queued_offer_capacity_reserves_one_bit_per_coalescing_channel() {
    let mut task = task_signals::TaskSignals::<u32>::new();
    let bit = 1 << 35;
    task.capture_origins(bit).unwrap();
    for n in 0..wire::CAPTURE_BURST_V1 {
        offer_to(&mut task, 36, false, n as u32, 0, 1).unwrap();
    }
    assert_eq!(
        offer_to(&mut task, 36, false, 99, 0, 2),
        Err(-abi::errno::EAGAIN)
    );
    assert!(!task.ordinary_pending(bit));
    for n in 0..120 {
        offer_to(&mut task, 10, false, n, 0, 3).unwrap();
    }
    let first = task.take(!0, wire::SIGCHLD).unwrap().1.unwrap();
    assert_eq!(first.info().signo, 10);
    assert_eq!(first.info().pid, 0);
    assert!(first.claim());
    for n in 0..wire::CAPTURE_BURST_V1 {
        let item = task.take(!0, wire::SIGCHLD).unwrap().1.unwrap();
        assert_eq!((item.info().signo, item.info().pid), (36, n as u32));
        assert!(item.claim());
    }
    assert_eq!(task.peek(!0), None);
    offer_to(&mut task, 36, false, 55, 0, 8).unwrap();
    let previous = task.take(bit, wire::SIGCHLD).unwrap().1.unwrap();
    let bank = task.separate_group(task_signals::Counters::default());
    task.reset_caught();
    drop(bank);
    task.capture_origins(0).unwrap();
    assert!(task.take(bit, wire::SIGCHLD).unwrap().1.is_none());
    assert_eq!(task.peek(!0), None);
    drop(previous);
}

#[test]
fn a_visible_origin_survives_all_three_encodings_and_never_becomes_a_child_status() {
    for signo in [1, 10, wire::SIGCHLD, 64] {
        for (code, expected) in [(wire::MEMBER_OFFER_V1, -6i32), (wire::SI_USER, 0)] {
            let info = wire::TakenV1 {
                signo,
                code,
                pid: 113,
                uid: 1338,
                ..Default::default()
            };
            let sig = signal_wait::siginfo(&info);
            let fd = signal_wait::signalfd_siginfo(&info);
            let r = RecordV1 {
                signo,
                code,
                pid: 113,
                uid: 1338,
                ..record()
            };
            let mut frame = [0u8; libos_frame::TOTAL];
            libos_frame::encode(&mut frame, &r, &[0; libos_frame::SIMD_BYTES], 0).unwrap();
            assert_eq!(frame[..128], sig);
            let get = |b: &[u8], p| u32::from_le_bytes(b[p..p + 4].try_into().unwrap());
            assert_eq!(
                [8, 16, 20, 24].map(|p| get(&sig, p)),
                [expected as u32, 113, 1338, 0]
            );
            assert_eq!(
                [8, 12, 16, 40].map(|p| get(&fd, p)),
                [expected as u32, 113, 1338, 0]
            );
        }
    }
}

#[test]
fn the_receiver_view_and_both_live_rows_determine_the_origin() {
    in_order(
        "proc/event_upcall.rs",
        "pub(crate) fn offer_event(",
        &[
            "signal_target_core::admits_signal(",
            "let mut states = self.lock();",
            "s.pid_ns.group_numbers(s.leader(caller))",
            "target.signals.offer(",
            "if outcome == Offer::Queued {",
            "destination.group_offer && !existed",
            "if let Some((groups, creds)) = sender {",
            "groups.visible(target.pid_ns.domain_id())",
            "target.user_ns.ids(creds).uid.real",
            "target.signals.record_origin(bit, existed, !destination.group_offer, visible, now)",
            "shared = destination.group_offer;",
            "publish_event(tid)",
        ],
    );
    in_order(
        "proc/task_resources.rs",
        "pub(crate) fn clone_child(",
        &[
            "let capture = child.signals.captures_origins();",
            "child.signals.after_clone();",
            "if capture {",
            "child.signals.capture_origins(multiple)?",
        ],
    );
}
