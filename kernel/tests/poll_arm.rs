//! Poll arming (stages 4b-1, 4b-2, `abi::poll_arm`): what an arming judges and
//! enrolls, that every write wakes each enrolled reader, that DISARM and
//! retirement withdraw the enrollment, and that only the calling thread is
//! enrolled on its own descriptors, named as objects with what is wanted. The core and the pipe waiter tables run
//! here; the Kernel adapter's wiring is checked in its sources. Host only:
//! no guest progress is established.
extern crate alloc;

mod sync {
    pub use spin::Mutex;
}

#[path = "../src/ipc/mod.rs"]
#[allow(dead_code)]
mod ipc;

#[path = "../src/proc/descriptor_retirement.rs"]
#[allow(dead_code)]
mod descriptor_retirement;
#[path = "../src/sched/descriptor_wait.rs"]
mod poll_arm_core;

use descriptor_retirement::dispatch_waiters;
use ipc::channel_queue::Pipe;
use poll_arm_core::{Enrolled, Outcome};

const ADAPTER: &str = include_str!("../src/sched/wait_request.rs");
const THREAD_A: u32 = 0x0001_0021;
const THREAD_B: u32 = 0x0002_0022;

fn between<'a>(source: &'a str, start: &str, end: &str) -> &'a str {
    let (_, rest) = source
        .split_once(start)
        .unwrap_or_else(|| panic!("missing start marker: {start}"));
    rest.split_once(end)
        .unwrap_or_else(|| panic!("missing end marker: {end}"))
        .0
}

fn position(source: &str, needle: &str) -> usize {
    source
        .find(needle)
        .unwrap_or_else(|| panic!("missing: {needle}"))
}

#[test]
fn every_named_object_is_enrolled_for_what_is_wanted_and_an_edge_one_for_reading() {
    use abi::poll_arm::{ObjectV1, READY_READ_V1, READY_WRITE_V1, WANT_EDGE_V1};
    let object = |fd, want| ObjectV1 { fd, want, ready: 0 };
    // A judged object is enrolled for its wants; an edge object for its
    // wants too, or for reading when it wants nothing (a doorbell); a
    // negative number names nothing.
    let objects = [
        object(3, READY_WRITE_V1),
        object(9, WANT_EDGE_V1),
        object(4, WANT_EDGE_V1 | READY_WRITE_V1),
        object(-1, READY_READ_V1),
    ];
    assert_eq!(
        poll_arm_core::enrollment(&objects),
        vec![
            (3, u32::from(READY_WRITE_V1)),
            (9, u32::from(READY_READ_V1)),
            (4, u32::from(READY_WRITE_V1)),
        ]
    );
}

#[test]
fn readiness_wins_a_scan_never_enrolls_and_a_signal_ends_only_a_sleep() {
    let never = || -> bool { panic!("a signal is asked only before sleeping") };
    assert_eq!(
        poll_arm_core::outcome(2, false, true, never),
        Outcome::Ready(2)
    );
    assert_eq!(
        poll_arm_core::outcome(1, true, false, never),
        Outcome::Ready(1)
    );
    assert_eq!(
        poll_arm_core::outcome(0, true, true, never),
        Outcome::Nothing
    );
    assert_eq!(
        poll_arm_core::outcome(0, false, true, || true),
        Outcome::Interrupted
    );
    assert_eq!(
        poll_arm_core::outcome(0, false, true, || false),
        Outcome::Enrolled
    );
    // Without the signal flag the signal is not asked.
    assert_eq!(
        poll_arm_core::outcome(0, false, false, never),
        Outcome::Enrolled
    );
}

#[test]
fn every_write_wakes_each_enrolled_reader_until_it_disarms() {
    let mut pipe = Pipe::new();
    let mut table = Enrolled::<Vec<u32>>::new();
    // Two threads (of two processes) enroll on the same doorbell.
    for thread in [THREAD_A, THREAD_B] {
        pipe.register_read_waiter(thread);
        assert!(table.put(thread, vec![thread]).is_none());
    }
    // A write takes a copy of the waiters: each write wakes both, and a
    // reader draining the pipe in between takes nobody's wake-up.
    for _ in 0..3 {
        let mut woken = Vec::new();
        dispatch_waiters(pipe.read_waiters_snapshot(), |pid| woken.push(pid));
        assert_eq!(woken, vec![THREAD_A, THREAD_B]);
        pipe.buf.clear();
    }
    // DISARM of A withdraws only A.
    let a = table.take(THREAD_A).expect("A enrolled");
    for thread in a {
        pipe.unregister_read_waiter(thread);
    }
    let mut woken = Vec::new();
    dispatch_waiters(pipe.read_waiters_snapshot(), |pid| woken.push(pid));
    assert_eq!(woken, vec![THREAD_B]);
    assert!(table.take(THREAD_A).is_none(), "DISARM is idempotent");
    // A new arming of B first takes its previous enrollment out.
    let previous = table.take(THREAD_B);
    assert_eq!(previous, Some(vec![THREAD_B]));
    assert!(table.put(THREAD_B, vec![THREAD_B]).is_none());
}

#[test]
fn a_new_arming_keeps_what_both_enroll_and_withdraws_the_rest() {
    // The same on real waiter tables: B stays enrolled across two armings
    // and is woken by a write between them; A's pipe is dropped.
    let mut kept = Pipe::new();
    let mut dropped = Pipe::new();
    kept.register_read_waiter(THREAD_B);
    dropped.register_read_waiter(THREAD_B);
    // The second arming enrolls `kept` only: `dropped` is withdrawn.
    dropped.unregister_read_waiter(THREAD_B);
    let mut woken = Vec::new();
    dispatch_waiters(kept.read_waiters_snapshot(), |pid| woken.push(pid));
    dispatch_waiters(dropped.read_waiters_snapshot(), |pid| woken.push(pid));
    assert_eq!(woken, vec![THREAD_B]);
}

#[test]
fn the_thread_is_enrolled_before_its_descriptors_are_judged() {
    let body = between(ADAPTER, "\nfn poll_arm(", "\n}\n");
    let enroll = position(body, "Some(poll_arm_enroll(");
    for judgment in [
        "descriptor_facts::scan(",
        "crate::proc::event_upcall::interrupt(",
    ] {
        assert!(enroll < position(body, judgment), "{judgment}");
    }
    // A thread with a libOS entry gets the signal at its application return
    // (stage B2-3); one without has no handler (stage B2-2): the Kernel
    // writes no SIGCHLD frame.
    assert!(body.contains("crate::proc::event_upcall::interrupt(pid, sigmask.previous)"));
    assert!(!body.contains("poll_child_signal::"));
    // A scan enrolls nothing (the previous enrollment stays) and sets no mask.
    assert!(body.contains(
        "let mut enrollment = if scan_only {\n        // A scan enrolls nothing: the previous enrollment stays as it is.\n        previous"
    ));
    // Whatever the outcome, the enrollment stays until the next arming;
    // only a waiting thread keeps the arming's mask.
    assert!(body.contains("poll_arm_keep(pid, enrollment);"));
    assert!(body.contains("enrollment.sigmask_restore = sigmask.previous.take();"));
    assert!(body.contains("TemporaryMask::inactive(pid)"));
}
