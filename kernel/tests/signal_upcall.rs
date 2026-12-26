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
            "crate::sched::waitset::signal(tid, abi::waitset::WAITSET_SIGNAL);",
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

/// The record is copied before a child record is claimed; a refused copy makes
/// the signal (and its record) pending again.
#[test]
fn a_take_reports_a_pending_signal_of_the_set_and_loses_none() {
    in_order(
        "proc/event_upcall.rs",
        "fn take_in_set(",
        &[
            "if !wire::take_valid_v1(out, flags) {",
            "io_copy::write_current(",
            "signals.restore(sig, notice)",
            "!notice.claim()",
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
        task.set_disposition(bit, handled, ignored, false, false);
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
    task.set_disposition(bit, true, false, false, false);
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

#[test]
fn failed_delivery_restores_a_notice_and_only_one_peer_claims_it() {
    use alloc::sync::Arc;
    use task_signals::{Notice, PendingSignal, TaskSignals};

    let mut a = TaskSignals::<u64>::new();
    let mut b = TaskSignals::<u64>::new();
    let bit = 1 << (wire::SIGCHLD - 1);
    let record = exit_completion_value::ExitReason::Exited(23).child_record(91);
    let notice = Arc::new(Notice::new(record, 7));
    a.set_disposition(bit, true, false, false, true);
    b.set_disposition(bit, true, false, false, true);
    a.queue_notice(bit, Some(&notice));
    b.queue_notice(bit, Some(&notice));
    let taken = a.take(bit, wire::SIGCHLD).unwrap();
    a.restore(taken.0, taken.1);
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
    b.queue(bit);
    b.discard_unrecorded(bit);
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
