//! Bell pairs (stage 4c-1, `abi::poll_arm`): what the Kernel keeps of a pair
//! (which tables hold each end, the unacknowledged rings of each end, the
//! threads enrolled on it), that a ring wakes every thread enrolled on the
//! peer until it withdraws, that the last release of an end hangs its peer
//! up, that fork, SCM_RIGHTS and exec carry an end as a table entry, and that
//! only an end of the caller's own table is rung or acknowledged. The object
//! runs here; the Kernel adapter's wiring is checked in its sources. Host
//! only: no guest progress is established.
extern crate alloc;

#[path = "fixtures/source_order.rs"]
mod source_order;
use source_order::in_order;
mod sync {
    pub use spin::Mutex;
}

#[path = "../src/proc/descriptor_retirement.rs"]
#[allow(dead_code)]
mod descriptor_retirement;
#[path = "../src/ipc/mod.rs"]
#[allow(dead_code)]
mod ipc;
#[path = "../src/proc/descriptor_table.rs"]
#[allow(dead_code)]
mod native_descriptor_table;

use abi::poll_arm::{
    BELL_CLOEXEC_V1, OP_BELL_ACK_V1, OP_BELL_CREATE_V1, OP_BELL_RING_V1, check_bell_v1,
};
use descriptor_retirement::dispatch_waiters;
use ipc::{
    bell::{self, Bell, End, PeerGone},
    channel,
};
const THREAD_A: u32 = 0x0001_0021;
const THREAD_B: u32 = 0x0002_0022;
const THREAD_C: u32 = 0x0003_0023;

fn woken(waiters: Vec<u32>) -> Vec<u32> {
    let mut out = Vec::new();
    dispatch_waiters(waiters, |pid| out.push(pid));
    out
}

/// A pair as `OP_BELL_CREATE_V1` publishes it: one table entry per end.
fn created() -> Bell {
    let mut bell = Bell::new();
    bell.retain(End::First);
    bell.retain(End::Second);
    bell
}

#[test]
fn every_ring_wakes_each_enrolled_thread_until_it_withdraws() {
    let mut bell = created();
    // Two threads (of two processes holding the pair) enroll on the first
    // end, a third on the second.
    bell.register(End::First, THREAD_A);
    bell.register(End::First, THREAD_B);
    bell.register(End::First, THREAD_B);
    bell.register(End::Second, THREAD_C);
    // A ring copies the waiters: each ring wakes both, and an
    // acknowledgement in between takes nobody's wake-up.
    for _ in 0..3 {
        let rung = bell.ring(End::Second).expect("the first end is held");
        assert_eq!(woken(rung), vec![THREAD_A, THREAD_B]);
        assert_eq!(bell.ack(End::First), 1);
    }
    // DISARM of A withdraws only A; a withdrawn thread is not woken again.
    bell.unregister(End::First, THREAD_A);
    assert_eq!(woken(bell.ring(End::Second).unwrap()), vec![THREAD_B]);
    // The other direction wakes the other end's threads only.
    assert_eq!(woken(bell.ring(End::First).unwrap()), vec![THREAD_C]);
}

#[test]
fn the_last_release_of_an_end_hangs_its_peer_up_and_wakes_its_threads() {
    let mut bell = created();
    // fork (or dup, or an SCM_RIGHTS receipt) holds the second end twice.
    bell.retain(End::Second);
    bell.register(End::First, THREAD_A);
    assert!(
        bell.release(End::Second).is_empty(),
        "another table holds it"
    );
    assert!(!bell.readiness(End::First).hung_up);
    assert_eq!(woken(bell.release(End::Second)), vec![THREAD_A]);
    assert!(bell.readiness(End::First).hung_up);
    assert!(!bell.readiness(End::Second).hung_up);
    // A ring of a hung-up end's peer changes nothing.
    assert_eq!(bell.ring(End::First), Err(PeerGone));
    assert!(!bell.readiness(End::Second).rung);
    // The woken thread stays enrolled (a copy was returned): an end held
    // again (an SCM_RIGHTS message in flight is received) rings it.
    bell.retain(End::Second);
    assert!(!bell.readiness(End::First).hung_up);
    assert_eq!(woken(bell.ring(End::Second).unwrap()), vec![THREAD_A]);
    // A release below zero holders stays at zero.
    let mut lone = Bell::new();
    assert!(lone.release(End::First).is_empty());
    assert!(lone.readiness(End::Second).hung_up);
}

#[test]
fn only_an_end_of_the_callers_own_table_is_rung_or_acknowledged() {
    // A filtered caller keeps the own-process class 669 belongs to.
    assert!(abi::native_scope::native_scope_admits_confined_v1(
        abi::native_scope::NATIVE_SCOPE_CONFINED_LIBOS_V1,
        abi::syscall::SYS_EXO_POLL_ARM_V1
    ));
    // Shapes are refused before any lookup.
    assert!(check_bell_v1(OP_BELL_RING_V1, &[OP_BELL_RING_V1, 3, 0, 0, 0, 0]).is_ok());
    assert!(check_bell_v1(OP_BELL_ACK_V1, &[OP_BELL_ACK_V1, 3, 4, 0, 0, 0]).is_err());
    assert!(
        check_bell_v1(
            OP_BELL_CREATE_V1,
            &[OP_BELL_CREATE_V1, 0x1000, BELL_CLOEXEC_V1, 0, 0, 0]
        )
        .is_ok()
    );
}

type Plain = channel::Channel<u32, u32>;

#[test]
fn a_wait_queue_keeps_the_direction_without_retaining_the_channel_charge() {
    let group = 0x100b;
    let charge = channel::Charge::take(group, 16, 1, 16).unwrap();
    let pair = Plain::with_records([8, 8], [3, 3], 0, [None, None], None, Some(charge));
    let reads = pair.wait_queue(End::First);
    assert!(reads.same_queue(&pair.wait_queue(End::First)));
    assert!(!reads.same_queue(&pair.wait_queue(End::Second)));
    reads.arm(THREAD_A, true, false);
    assert!(!pair.held(End::First));
    drop(pair);
    assert_eq!(channel::Charge::held(group), (0, 0));
    reads.disarm(THREAD_A, true, false);
}

/// A receive of `len` that installs nothing.
fn take(c: &Plain, end: End, len: usize, peek: bool) -> Result<usize, channel::Refusal> {
    c.recv(end, len, peek, false, false, None, |_| Ok(()))
        .map(|taken| taken.count)
}

/// A pipe is told from another by its number; both ends give the same one.
#[test]
fn every_channel_has_a_number_of_its_own() {
    let made = [(); 3].map(|()| Plain::new([16, 16], [1, 2]).number);
    assert!(made[0] > 1 && made[0] < made[1] && made[1] < made[2]);
}

/// Stage U-0: a channel's queue into an end is that end's to take; only an
/// end with the right sends or receives; what does not fit answers "would
/// block"; the last release or a narrowing of the peer ends its sending or
/// receiving and wakes the threads armed on the other end.
#[test]
fn a_channel_moves_bytes_only_with_the_ends_right_and_never_waits() {
    use channel::{RECV, Refusal, SEND};
    // A pipe: the first end receives only, the second sends only.
    let pipe = Plain::new([4, 0], [RECV, SEND]);
    pipe.retain(End::First);
    pipe.retain(End::Second);
    assert_eq!(pipe.send(End::First, b"x", false), Err(Refusal::Right));
    assert_eq!(take(&pipe, End::Second, 1, false), Err(Refusal::Right));
    assert_eq!(take(&pipe, End::First, 4, false), Err(Refusal::WouldBlock));
    assert_eq!(pipe.send(End::Second, b"abc", false).map(|r| r.0), Ok(3));
    // All or nothing: two bytes do not fit in the one byte left.
    assert_eq!(
        pipe.send(End::Second, b"de", true),
        Err(Refusal::WouldBlock)
    );
    assert_eq!(pipe.send(End::Second, b"de", false).map(|r| r.0), Ok(1));
    assert_eq!(
        pipe.send(End::Second, b"f", false),
        Err(Refusal::WouldBlock)
    );
    let mut seen = Vec::new();
    assert_eq!(
        pipe.recv(End::First, 2, true, false, false, None, |bytes| {
            seen.extend_from_slice(bytes);
            Ok(())
        })
        .map(|r| r.count),
        Ok(2)
    );
    assert_eq!(seen, b"ab");
    // A refused copy takes nothing.
    assert_eq!(
        pipe.recv(End::First, 4, false, false, false, None, |_| Err(()))
            .map(|r| r.count),
        Err(Refusal::Fault)
    );
    seen.clear();
    assert_eq!(
        pipe.recv(End::First, 8, false, false, false, None, |bytes| {
            seen.extend_from_slice(bytes);
            Ok(())
        })
        .map(|r| r.count),
        Ok(4)
    );
    assert_eq!(seen, b"abcd");
    // The writer is armed; the reader's last release ends sending.
    pipe.wait_queue(End::First).arm(THREAD_A, false, true);
    assert_eq!(woken(pipe.release(End::First).0), [THREAD_A]);
    assert_eq!(pipe.send(End::Second, b"g", false), Err(Refusal::PeerGone));
    assert_eq!(pipe.readiness(End::Second), (false, true, true));
    // A pair: a narrowing of one end's sending is the other's end of input.
    let pair = Plain::new([8, 8], [SEND | RECV, SEND | RECV]);
    pair.retain(End::First);
    pair.retain(End::Second);
    assert_eq!(pair.readiness(End::First), (false, true, false));
    pair.wait_queue(End::First).arm(THREAD_B, true, false);
    assert_eq!(woken(pair.narrow(End::Second, RECV)), [THREAD_B]);
    assert_eq!(pair.send(End::Second, b"h", false), Err(Refusal::Right));
    assert_eq!(take(&pair, End::First, 1, false), Ok(0));
    assert_eq!(pair.readiness(End::First), (true, true, false));
    assert_eq!(pair.send(End::First, b"i", false).map(|r| r.0), Ok(1));
    let facts = pair.facts(End::Second);
    assert_eq!(
        (facts.queued, facts.peer_sends, facts.peer_receives),
        (1, true, true)
    );
}

/// Stage U-0: the adapter shapes a request first, then admits a filtered
/// caller only on a ticket of a Linux call the operation stands for, and
/// finds an end only in the caller's own table; it has no wait of its own.
#[test]
fn a_send_is_planned_within_the_peers_queue_before_any_copy() {
    use channel::{RECV, Refusal, SEND};
    // A pipe: a 4-byte queue into the first end, which only receives.
    let pipe = Plain::new([4, 0], [RECV, SEND]);
    pipe.retain(End::Second);
    // No holder keeps an end that may receive: refused whatever the length,
    // before any allocation or copy.
    for (length, all) in [(1, true), (u64::MAX, true), (u64::MAX, false)] {
        assert_eq!(
            pipe.send_plan(End::Second, length, all, false),
            Err(Refusal::PeerGone)
        );
    }
    pipe.retain(End::First);
    // All or nothing of more than the queue's capacity never fits.
    assert_eq!(
        pipe.send_plan(End::Second, 5, true, false),
        Err(Refusal::TooLong)
    );
    assert_eq!(
        pipe.send_plan(End::Second, u64::MAX, true, false),
        Err(Refusal::TooLong)
    );
    // A channel made without records carries none.
    assert_eq!(
        pipe.send_plan(End::Second, 1, false, true),
        Err(Refusal::TooLong)
    );
    assert_eq!(
        pipe.send_record(End::Second, b"a", false, Some((vec![7], None)))
            .map(|sent| sent.0),
        Err((Refusal::TooLong, Some(vec![7])))
    );
    // Otherwise at most the room: never the caller's length.
    assert_eq!(pipe.send_plan(End::Second, u64::MAX, false, false), Ok(4));
    assert_eq!(pipe.send_plan(End::Second, 4, true, false), Ok(4));
    assert_eq!(
        pipe.send(End::Second, b"abc", false).map(|sent| sent.0),
        Ok(3)
    );
    assert_eq!(pipe.send_plan(End::Second, u64::MAX, false, false), Ok(1));
    assert_eq!(
        pipe.send_plan(End::Second, 2, true, false),
        Err(Refusal::WouldBlock)
    );
    assert_eq!(pipe.send_plan(End::Second, 0, true, false), Ok(0));
    assert_eq!(
        pipe.send(End::Second, b"d", false).map(|sent| sent.0),
        Ok(1)
    );
    assert_eq!(
        pipe.send_plan(End::Second, u64::MAX, false, false),
        Err(Refusal::WouldBlock)
    );
    // The receiving end has no right to send.
    assert_eq!(
        pipe.send_plan(End::First, 1, false, false),
        Err(Refusal::Right)
    );
}

/// Stage U-2: a record marks the bytes sent with objects or a stamp (or
/// asked for); a receive never crosses its boundary, its first receive
/// takes its objects and stamp, a truncating receive drops its rest, and
/// the record queue is bounded. The last holder of an end drops what was
/// queued into it and returns the objects to release.
#[test]
fn records_bound_receives_and_carry_objects_once() {
    use channel::{RECV, Refusal, SEND};
    let pair = Plain::with_records(
        [16, 16],
        [SEND | RECV, SEND | RECV],
        2,
        [Some(100), Some(200)],
        None,
        None,
    );
    pair.retain(End::First);
    pair.retain(End::Second);
    assert_eq!(pair.creator(End::Second), Some(&200));
    // Plain bytes, then a record with two objects and a stamp, then plain.
    assert_eq!(pair.send(End::Second, b"ab", false).map(|r| r.0), Ok(2));
    assert_eq!(
        pair.send_record(End::Second, b"cde", true, Some((vec![7, 8], Some(5))))
            .map(|r| r.0),
        Ok(3)
    );
    assert_eq!(pair.send(End::Second, b"f", false).map(|r| r.0), Ok(1));
    let facts = pair.facts(End::First);
    assert_eq!((facts.queued, facts.next, facts.next_record), (6, 2, false));
    // The plain run stops at the record.
    assert_eq!(take(&pair, End::First, 16, false), Ok(2));
    // The record's objects are checked before they are installed: a caller
    // that installs names the record it checked.
    let (seq, objects) = pair.head_objects(End::First).unwrap();
    assert_eq!(objects, [7, 8]);
    assert_eq!(
        pair.recv(End::First, 16, false, false, true, None, |_| Ok(()))
            .map(|r| r.count),
        Err(Refusal::Changed)
    );
    // A peek copies the objects and leaves them.
    let peeked = pair
        .recv_checked(
            End::First,
            channel::ReceiveRequest {
                len: 1,
                peek: true,
                truncate: false,
                installs_objects: true,
            },
            |objects| {
                assert_eq!(objects, [7, 8]);
                Ok::<_, ()>(())
            },
            || Ok(|_: &[u8]| Ok(())),
        )
        .unwrap_or_else(|error| match error {
            channel::ReceiveFailure::Admission(cause) => panic!("admission: {cause:?}"),
            channel::ReceiveFailure::Queue(cause) => panic!("queue: {cause:?}"),
        });
    assert_eq!(
        (peeked.count, peeked.objects.as_slice(), peeked.stamp),
        (1, &[7, 8][..], Some(5))
    );
    let first = pair
        .recv(End::First, 1, false, false, true, Some(seq), |_| Ok(()))
        .unwrap();
    assert_eq!(
        (
            first.count,
            first.record,
            first.objects.as_slice(),
            first.stamp
        ),
        (1, Some(3), &[7, 8][..], Some(5))
    );
    // The rest of the record comes without them; it never runs into "f".
    let rest = pair
        .recv(End::First, 16, false, false, true, None, |_| Ok(()))
        .unwrap();
    assert_eq!((rest.count, rest.objects.len(), rest.stamp), (2, 0, None));
    assert_eq!(take(&pair, End::First, 16, false), Ok(1));
    // Records (even empty ones) are bounded: a truncating receive drops the
    // rest of one and reports its whole length.
    assert_eq!(
        pair.send_record(End::Second, b"ghij", true, Some((vec![], None)))
            .map(|r| r.0),
        Ok(4)
    );
    assert_eq!(
        pair.send_record(End::Second, b"", true, Some((vec![], Some(6))))
            .map(|r| r.0),
        Ok(0)
    );
    assert_eq!(
        pair.send_plan(End::Second, 1, true, true),
        Err(Refusal::WouldBlock)
    );
    assert_eq!(pair.readiness(End::Second).1, false);
    let cut = pair
        .recv(End::First, 1, false, true, false, None, |_| Ok(()))
        .unwrap();
    assert_eq!((cut.count, cut.record), (1, Some(4)));
    let empty = pair
        .recv(End::First, 16, false, false, false, None, |_| Ok(()))
        .unwrap();
    assert_eq!(
        (empty.count, empty.record, empty.stamp),
        (0, Some(0), Some(6))
    );
    assert_eq!(take(&pair, End::First, 16, false), Err(Refusal::WouldBlock));
    // Objects queued into an end are returned at its last release.
    assert_eq!(
        pair.send_record(End::Second, b"k", true, Some((vec![9], None)))
            .map(|r| r.0),
        Ok(1)
    );
    let mut seen = Vec::new();
    pair.each_object(|o| seen.push(*o));
    assert_eq!(seen, [9]);
    let (_, dropped) = pair.release(End::First);
    assert_eq!(dropped, [9]);
    assert_eq!(pair.facts(End::First).queued, 0);
}

/// Stage U-2: a group is charged each channel it creates and its
/// capacities until the channel is gone, within the Kernel's limits.
#[test]
fn a_group_holds_at_most_its_channels_and_bytes() {
    use channel::{Charge, Refusal};
    const GROUP: u32 = 0x7e57_0001;
    let one = Charge::take(GROUP, 100, 2, 250).unwrap();
    let two = Charge::take(GROUP, 100, 2, 250).unwrap();
    assert_eq!(Charge::held(GROUP), (2, 200));
    // A third channel, or more bytes than the limit, is refused.
    assert_eq!(
        Charge::take(GROUP, 1, 2, 250).map(|_| ()),
        Err(Refusal::Quota)
    );
    drop(one);
    assert_eq!(Charge::held(GROUP), (1, 100));
    assert_eq!(
        Charge::take(GROUP, 200, 2, 250).map(|_| ()),
        Err(Refusal::Quota)
    );
    let three = Charge::take(GROUP, 50, 2, 250).unwrap();
    // Another group is charged on its own.
    let other = Charge::take(GROUP + 1, 250, 2, 250).unwrap();
    drop((two, three, other));
    assert_eq!(Charge::held(GROUP), (0, 0));
    assert_eq!(Charge::held(GROUP + 1), (0, 0));
}

#[test]
fn the_channel_adapter_admits_then_looks_in_the_callers_own_table_and_never_sleeps() {
    in_order(
        "ipc/resident_channel.rs",
        "pub(crate) fn syscall(",
        &[
            "wire::check_v1(&a)",
            "wire::judgment_v1(&a)",
            "call_filter_active::admit_call(pid, calls, fd)",
            "let result = match a[0] {",
        ],
    );
    // Descriptors move only on a judgment of sendmsg, sendmmsg or recvmsg.
    for (op, calls) in [
        (abi::channel::OP_SEND_V1, &[211u32, 269][..]),
        (abi::channel::OP_RECV_V1, &[212u32, 202, 242][..]),
    ] {
        let frame = [op, 19, 0, 0, u64::MAX, 0];
        assert_eq!(abi::channel::judgment_v1(&frame), (calls, Some(19)));
    }
    in_order(
        "proc/call_filter_active.rs",
        "pub(crate) fn admit_call(",
        &[
            "let states = TASKS.lock();",
            "filter.require_live(pid)?",
            ".covered_ticket(root, Some(Use::Call { calls, fd }))",
        ],
    );
    // The return of the redirected call ends the ticket at the filter's entry.
    in_order(
        "proc/call_filter_active.rs",
        "pub(crate) fn before_syscall(",
        &[
            "nr == abi::syscall::SYS_EXO_SVC_REDIRECT_V1",
            "TASKS.filter_entry(pid, returning)",
            "if pid.is_none() || nr >= abi::syscall::SYS_GET_SCANCODE {",
        ],
    );
    in_order(
        "proc/call_filter_active.rs",
        "pub(crate) fn filter_entry(",
        &["if returning {", "filter.end_ticket();"],
    );
    for ticket in ["self.judged = None;", "self.exec_judged = None;"] {
        in_order("proc/call_filter_active.rs", "fn end_ticket(", &[ticket]);
    }
    // Objects are captured from the caller's own table and checked by the
    // AF_UNIX rule for restricted senders; a receive checks them before it
    // installs any.
    in_order(
        "ipc/resident_channel.rs",
        "fn capture(",
        &[
            "io_copy::read_current(",
            "Attachments::with(",
            "table.lock().get(fd).cloned().ok_or(-abi::errno::EBADF)?;",
            "matches!(entry.kind, FdKind::WorkspaceSync { .. })",
            "if !subject.can_send(carrier, namespace, &entry)",
        ],
    );
    in_order(
        "ipc/resident_channel.rs",
        "fn recv(",
        &[
            "channel_io::receive(",
            "subject.receivable(&channel, namespace, entry)",
            "publications.reserve(",
            "publications.deliver(",
            "publications.install(",
        ],
    );
    // A send allocates and copies only what its plan admits, and no cycle.
    in_order(
        "ipc/channel_io.rs",
        "pub(crate) fn send<",
        &[
            ".send_plan(end, length, all, record)",
            "try_reserve_exact(take)",
            "io_copy::read_current(",
            "channel.send_acyclic(",
        ],
    );
}

/// Stage U-3: an entry of the table of names lives while a holder keeps its
/// owner end; a listener's entry holds the sending end it names, so the
/// listener is not at end of input while it is published; a key names one
/// live entry; an entry gives no right the named end lacks.
#[test]
fn a_name_lives_while_its_owner_is_held_and_holds_the_peer_it_names() {
    use channel::{Named, Names, RECV, Refusal, SEND};
    use std::sync::Arc;
    let mut names: Names<u32, u32> = Names::new();
    // A listener: the first end receives records, the second only sends.
    let listener = Arc::new(Plain::with_records(
        [256, 0],
        [RECV, SEND],
        2,
        [None, None],
        None,
        None,
    ));
    // Before any holder keeps the owner, nothing is published.
    let early = Named::new(listener.clone(), End::First, true, true, (Some(7), 7), None);
    assert!(matches!(
        names.publish(b"\x01/run/s".to_vec(), early),
        Err((Refusal::Right, _))
    ));
    listener.retain(End::First);
    // Without the entry, no holder keeps a sender: end of input.
    assert_eq!(listener.readiness(End::First), (true, false, true));
    let entry = Named::new(listener.clone(), End::First, true, true, (Some(7), 7), None);
    assert_eq!((entry.end, entry.rights), (End::Second, SEND));
    assert!(names.publish(b"\x01/run/s".to_vec(), entry).is_ok());
    // A directory above a name: a key starts with its bytes.
    assert!(names.has_prefix(b"\x01/run/"));
    assert!(!names.has_prefix(b"\x01/run/s/"));
    assert!(!names.has_prefix(b"\x01/var/"));
    // The entry holds the sending end: the listener waits for a record.
    assert!(listener.held(End::Second));
    assert_eq!(listener.readiness(End::First), (false, false, false));
    let again = Named::new(listener.clone(), End::First, true, true, (Some(8), 8), None);
    assert!(matches!(
        names.publish(b"\x01/run/s".to_vec(), again),
        Err((Refusal::Exists, _))
    ));
    // A record from the named end: one object, its bytes the peer's name.
    let named = names.get(b"\x01/run/s").unwrap();
    assert_eq!(named.publisher, Some(7));
    assert!(named.opens().is_ok() && named.channel.takes_records());
    assert_eq!(
        (named.end, named.rights, named.group),
        (End::Second, SEND, 7)
    );
    assert_eq!(
        listener
            .send_record(End::Second, b"", true, Some((vec![42], None)))
            .map(|r| r.0),
        Ok(0)
    );
    assert_eq!(listener.readiness(End::First), (true, false, false));
    // The backlog is the record queue: a third waits.
    assert!(
        listener
            .send_record(End::Second, b"", true, Some((vec![43], None)))
            .is_ok()
    );
    assert_eq!(
        listener.send_plan(End::Second, 0, true, true),
        Err(Refusal::WouldBlock)
    );
    // The listener's last holder goes: its entry is removed, the sending
    // end it held is released, and the queued objects are returned.
    let names = sync::Mutex::new(names);
    let dropped = core::cell::RefCell::new(Vec::new());
    channel::Names::release_end(
        &names,
        &listener,
        End::First,
        |_| None,
        |object| {
            dropped.borrow_mut().push(*object);
            Vec::new()
        },
    );
    let mut dropped = dropped.into_inner();
    dropped.sort_unstable();
    assert_eq!(dropped, [42, 43]);
    assert!(!listener.held(End::First) && listener.is_named(End::First));
    assert!(!listener.held(End::Second));
    let mut names = names.into_inner();
    assert_eq!(names.len(), 0);
    assert!(names.get(b"\x01/run/s").is_none());
    // A FIFO's two entries name each end and hold neither; each lives while
    // its owner is held.
    let fifo = Arc::new(Plain::new([16, 0], [RECV, SEND]));
    fifo.retain(End::First);
    fifo.retain(End::Second);
    let read = Named::new(fifo.clone(), End::First, false, false, (None, 9), None);
    let write = Named::new(fifo.clone(), End::First, true, false, (None, 9), None);
    assert!(names.publish(b"\x03f".to_vec(), read).is_ok());
    assert!(names.publish(b"\x04f".to_vec(), write).is_ok());
    drop(fifo.release(End::Second));
    // No entry holds the writer: the reader sees end of input.
    assert_eq!(fifo.readiness(End::First), (true, false, true));
    assert_eq!(
        fifo.facts(End::First).poll_bits(),
        abi::poll_arm::READY_READ_V1
            | abi::poll_arm::READY_HUP_V1
            | abi::poll_arm::READY_READ_END_V1
    );
    assert_eq!(
        names.get(b"\x04f").map(|n| (n.end, n.rights)),
        Some((End::Second, SEND))
    );
    drop(fifo.release(End::First));
    assert_eq!(names.forget(&fifo, End::First).len(), 2);
    assert_eq!(names.len(), 0);
    // An entry names the rights its end has; a narrowed end gives fewer.
    let pair = Arc::new(Plain::new([8, 8], [SEND | RECV, SEND | RECV]));
    pair.retain(End::First);
    pair.narrow(End::First, RECV);
    let narrowed = Named::new(pair.clone(), End::First, false, false, (None, 1), None);
    assert_eq!(narrowed.rights, RECV);
    // An entry that gives fewer rights than its end has is not opened.
    let wide = Arc::new(Plain::new([8, 8], [SEND | RECV, SEND | RECV]));
    let mut entry = Named::new(wide.clone(), End::First, false, false, (None, 1), None);
    assert!(entry.opens().is_ok());
    entry.rights = RECV;
    assert_eq!(entry.opens(), Err(Refusal::Denied));
    // A plain channel keeps no records; a connection to a nominated
    // service is marked with its server.
    let plain = Plain::new([8, 8], [SEND | RECV, SEND | RECV]).reaching(Some(3));
    assert!(!plain.takes_records());
    assert_eq!(plain.service, Some(3));
}

#[test]
fn a_record_cannot_create_a_reference_cycle_between_channels() {
    use alloc::sync::Arc;
    use channel::{Channel, RECV, Refusal, SEND};

    #[derive(Clone)]
    struct Carried(Arc<Channel<Carried, ()>>);

    let pair = || {
        Arc::new(Channel::with_records(
            [8; 2],
            [SEND | RECV; 2],
            1,
            [None; 2],
            None,
            None,
        ))
    };
    let first = pair();
    let second = pair();
    first.retain(End::First);
    second.retain(End::First);
    let first_to_second = first.send_acyclic(
        End::Second,
        b"a",
        true,
        Some((vec![Carried(second.clone())], None)),
        |edge| Some(&edge.0),
    );
    assert!(first_to_second.is_ok());
    let back = second.send_acyclic(
        End::Second,
        b"b",
        true,
        Some((vec![Carried(first.clone())], None)),
        |edge| Some(&edge.0),
    );
    let (error, returned) = back.unwrap_err();
    assert_eq!(error, Refusal::Cycle);
    assert!(Arc::ptr_eq(&returned.unwrap()[0].0, &first));
    assert_eq!(second.facts(End::First).queued, 0);
}

/// Stage U-3: a group is charged each entry it publishes and its key's
/// bytes, on a table of its own, within the Kernel's limits.
#[test]
fn a_group_holds_at_most_its_names_and_key_bytes() {
    use channel::{Charge, Refusal};
    const GROUP: u32 = 0x7e57_0101;
    let one = Charge::take_name(GROUP, 100, 2, 150).unwrap();
    assert_eq!(Charge::names_held(GROUP), (1, 100));
    assert_eq!(Charge::held(GROUP), (0, 0));
    assert_eq!(
        Charge::take_name(GROUP, 51, 2, 150).map(|_| ()),
        Err(Refusal::Quota)
    );
    let two = Charge::take_name(GROUP, 50, 2, 150).unwrap();
    assert_eq!(
        Charge::take_name(GROUP, 0, 2, 150).map(|_| ()),
        Err(Refusal::Quota)
    );
    drop((one, two));
    assert_eq!(Charge::names_held(GROUP), (0, 0));
}

/// A caller with restricted credentials names only within its workspace or
/// offers to its nominated service, published by that server; an offer holds
/// the caller's end before it queues the other, and a refused offer puts back
/// what it replaced; the last release of an owner releases its entries.
#[test]
fn the_name_adapter_scopes_restricted_callers_and_releases_entries_with_their_owner() {
    in_order(
        "ipc/resident_channel.rs",
        "fn key_of(",
        &[
            "let workspace = workspace_runtime::process_workspace_scope(pid);",
            "if !scoped && workspace.is_none() && !crate::cap::credential_custody::changed(pid) {",
            "if offer && !scoped && let Some(server) = nominated(pid, raw)",
            "let scope = workspace.ok_or(-abi::errno::EACCES)?;",
            "scope_is_stale(pid)",
            "channel_io::name_key(Some(scope), raw)?",
        ],
    );
    in_order(
        "ipc/resident_channel.rs",
        "fn nominated(",
        &[
            "service_of(states.get(&pid)?, leader)?",
            "(own[..length] == *key).then_some(server)",
        ],
    );
    in_order(
        "ipc/resident_channel.rs",
        "fn service_of(",
        &[
            "state.grants.initial_unix_service.as_ref()?",
            "state.authorized(leader, grant)",
        ],
    );
    in_order(
        "ipc/resident_channel.rs",
        "fn offer(",
        &[
            "key_of(pid, key[0], key[1], true, false)?",
            "service.is_some_and(|server| thread_membership::leader_or_enroll(server) != group)",
            "channel_io::copy_offer_payload(",
            ".place(ours, replace, replace_channel)?",
            "channel_io::publish_offer(",
        ],
    );
    in_order(
        "ipc/channel_io.rs",
        "fn publish_offer<",
        &[
            "hold(&theirs)",
            "target.send_acyclic(",
            ".rollback(published, restore)",
        ],
    );
    in_order(
        "proc/descriptor_table.rs",
        "pub(crate) fn place(",
        &[
            "is_some_and(permits_replace)",
            "Err(-abi::errno::EBADF)",
            "self.put(number, entry)",
        ],
    );
    in_order(
        "proc/resident_descriptors.rs",
        "pub(crate) fn release_end(",
        &["object::Names::release_end(&NAMES,"],
    );
}

#[test]
fn a_tick_ring_counts_like_a_ring_and_copies_the_waiters_it_has_room_for() {
    // Stage B7-4: the Kernel rings a subscribed uevent monitor's bell from
    // the device's timer tick, where it may not allocate.
    let mut bell = created();
    bell.register(End::First, THREAD_A);
    bell.register(End::First, THREAD_B);
    let mut room = [0u32; 1];
    assert_eq!(bell.ring_into(End::Second, &mut room), Ok(1));
    assert_eq!(room, [THREAD_A]);
    let mut room = [0u32; 4];
    assert_eq!(bell.ring_into(End::Second, &mut room), Ok(2));
    assert_eq!(room[..2], [THREAD_A, THREAD_B]);
    // Two edges, as two rings give (no levels are set).
    let ready = bell.readiness(End::First);
    assert_eq!((ready.rung, ready.levels, ready.rings), (true, None, 2));
    assert_eq!(bell.ack(End::First), 2);
    drop(bell.release(End::First));
    assert_eq!(bell.ring_into(End::Second, &mut room), Err(PeerGone));
}

/// The descriptor table (stage FD, `descriptor_table.rs`) over entries that count
/// their object's holders, as an `FdEntry` counts an end's.
#[allow(dead_code)]
mod descriptor_table {
    use alloc::sync::Arc;
    use alloc::vec::Vec;
    use core::sync::atomic::{AtomicUsize, Ordering};
    use spin::Mutex;

    use super::native_descriptor_table::{TableEntry, table_for_child};

    type DescriptorTable<E> = super::native_descriptor_table::DescriptorTable<E, 3>;

    static WOKEN: Mutex<Vec<u32>> = Mutex::new(Vec::new());

    #[derive(Clone)]
    struct Held {
        object: u32,
        mark: bool,
        holders: Arc<AtomicUsize>,
    }

    impl TableEntry for Held {
        fn marked(&self) -> bool {
            self.mark
        }
        fn set_marked(&mut self, mark: bool) {
            self.mark = mark;
        }
        fn held(&mut self) {
            self.holders.fetch_add(1, Ordering::SeqCst);
        }
        fn released(&self) -> Vec<u32> {
            if self.holders.fetch_sub(1, Ordering::SeqCst) == 1 {
                alloc::vec![self.object]
            } else {
                Vec::new()
            }
        }
        fn wake(threads: Vec<u32>) {
            WOKEN.lock().extend(threads);
        }
    }

    type Shared = Arc<Mutex<DescriptorTable<Held>>>;

    fn object(id: u32) -> (Held, Arc<AtomicUsize>) {
        let holders = Arc::new(AtomicUsize::new(0));
        let entry = Held {
            object: id,
            mark: false,
            holders: holders.clone(),
        };
        (entry, holders)
    }

    fn holders(count: &Arc<AtomicUsize>) -> usize {
        count.load(Ordering::SeqCst)
    }

    fn table_with(entries: &[(i32, Held)]) -> Shared {
        let mut table = DescriptorTable::new();
        for (fd, entry) in entries {
            assert!(table.put(*fd, entry.clone()).is_none());
        }
        Arc::new(Mutex::new(table))
    }

    #[test]
    fn conditional_detach_never_closes_a_reused_number_or_bumps_revision_on_refusal() {
        let (old, old_count) = object(4271);
        let (new, new_count) = object(4272);
        let mut table = DescriptorTable::new();
        table.put(3, old);
        let captured = table.take_if(3, |e| e.object == 4271).unwrap();
        assert_eq!(holders(&old_count), 1);
        assert_eq!(table.next_number(), 3);
        table.put(3, new);
        let revision = table.revision();
        assert!(table.take_if(3, |e| e.object == 4271).is_none());
        assert!(table.take_if(4, |_| panic!("vacant")).is_none());
        assert_eq!(table.revision(), revision);
        assert_eq!(table.get(3).unwrap().object, 4272);
        captured.finish();
        assert_eq!(holders(&old_count), 0);
        assert_eq!(holders(&new_count), 1);
    }

    #[test]
    fn an_unreported_publication_cannot_rollback_a_peer_reinserting_the_same_resource() {
        let (entry, count) = object(4170);
        let (other, _) = object(4171);
        let mut table = DescriptorTable::new();
        table.put(3, entry.clone());
        let observed = table.publication(3).unwrap();
        table.put(4, other);
        assert_eq!(table.publication(3), Some(observed));
        let removed = table.remove(3).unwrap();
        assert_eq!(removed.released(), alloc::vec![4170]);
        table.put(3, entry);
        assert!(table.rollback(observed, None).is_none());
        assert_eq!(holders(&count), 1);
        let current = table.publication(3).unwrap();
        let removed = table.rollback(current, None).unwrap();
        assert_eq!(removed.released(), alloc::vec![4170]);
        assert!(table.get(3).is_none());
    }

    #[test]
    fn closing_marked_standard_slots_keeps_implicit_numbers_above_them() {
        let make = |object| Held {
            object,
            mark: true,
            holders: Arc::new(AtomicUsize::new(0)),
        };
        let mut table = DescriptorTable::new();
        table.put(1, make(4104));
        table.put(3, make(4105));
        let revision = table.revision();
        let mut retired = Vec::with_capacity(2);
        table.detach_prepared(
            &[(1, 4104), (3, 4100)],
            revision + 2,
            &mut retired,
            |entry| u64::from(entry.object),
        );
        assert!(table.get(1).is_none());
        assert_eq!(table.get(3).unwrap().object, 4105);
        assert_eq!(table.next_number(), 4);
        assert_eq!(retired.len(), 1);
        assert_eq!(retired[0].released(), alloc::vec![4104]);
        table.put(0, make(4110));
        table.put(2, make(4112));
        assert!(table.remove(0).is_some());
        assert_eq!(table.next_number(), 4);
        let mut batch = Vec::new();
        table.remove_range(0, 2, &mut batch, |entry| entry).unwrap();
        assert_eq!(batch.len(), 1);
        assert_eq!(table.next_number(), 4);
    }

    #[test]
    fn the_exec_mark_belongs_to_each_number_and_only_marked_ones_leave() {
        let (end, _) = object(73);
        let table = table_with(&[(5, end)]);
        let mut t = table.lock();
        assert_eq!(t.copy_lowest(5, Some(0), true), Some(0));
        assert!(t.get(0).unwrap().marked() && !t.get(5).unwrap().marked());
        assert!(t.copy_onto(5, 7, true).unwrap().is_none());
        assert!(t.copy_onto(6, 7, false).is_err());
        let replaced = t.copy_onto(5, 7, false).unwrap().unwrap();
        assert!(replaced.marked() && !t.get(7).unwrap().marked());
        assert!(replaced.released().is_empty());
        assert_eq!(t.mark_range(6, 100), 1);
        // What an exec plan selects (`abi::linux_descriptor::MARK`, the
        // plan's close-on-exec bit): exactly the marked numbers.
        let leaving: Vec<i32> = t
            .entries()
            .filter(|(_, e)| e.marked())
            .map(|(n, _)| *n)
            .collect();
        assert_eq!(leaving, [0, 7]);
    }

    #[test]
    fn close_range_takes_every_entry_in_range_and_lowers_the_next_number() {
        let entries: Vec<(i32, Held)> = (3..9).map(|fd| (fd, object(80 + fd as u32).0)).collect();
        let table = table_with(&entries);
        let mut t = table.lock();
        assert_eq!(t.next_number(), 9);
        let rev = t.revision();
        let mut out = Vec::new();
        t.remove_range(4, 6, &mut out, |e| e.object).unwrap();
        assert_eq!(out, [84, 85, 86]);
        assert_eq!((t.next_number(), t.entries().len()), (4, 3));
        assert_ne!(t.revision(), rev);
        // A range past every entry and a reversed one remove nothing.
        out.clear();
        t.remove_range(100, i32::MAX, &mut out, |e| e.object)
            .unwrap();
        t.remove_range(8, 7, &mut out, |e| e.object).unwrap();
        assert!(out.is_empty());
        assert_eq!(t.mark_range(8, 7), 0);
        t.remove_range(7, 8, &mut out, |e| e.object).unwrap();
        assert_eq!(out, [87, 88]);
    }

    /// A channel end as an `FdEntry` holds one (`FdKind::Channel`).
    #[derive(Clone)]
    struct ChannelEnd {
        channel: Arc<super::Plain>,
        end: super::bell::End,
        mark: bool,
    }

    impl TableEntry for ChannelEnd {
        fn marked(&self) -> bool {
            self.mark
        }
        fn set_marked(&mut self, mark: bool) {
            self.mark = mark;
        }
        fn held(&mut self) {
            self.channel.retain(self.end);
        }
        fn released(&self) -> Vec<u32> {
            self.channel.release(self.end).0
        }
        fn wake(threads: Vec<u32>) {
            WOKEN.lock().extend(threads);
        }
    }

    /// The 12-10 build-phase stop (cargo at 0ac972756): a job thread of a
    /// CLONE_FILES set makes a pipe; the main thread touches the table and
    /// then only waits; the job thread forks a child, closes its own write
    /// end and waits for the end of file the child's exit brings. Each thread
    /// then kept a copy of the table holding every end it had seen, and the
    /// main thread's stale copy kept the write end, so the end of file never
    /// came. With one table for the set, the child's table end is the write
    /// end's last release: it wakes the reader, and the read end reports the
    /// end of input.
    #[test]
    fn a_pipe_ends_for_its_reader_when_the_child_ends_whatever_a_sibling_thread_did() {
        use super::bell::End;
        use super::channel::{RECV, SEND};
        const READER: u32 = 0x0009_b00b;
        let pipe = Arc::new(super::Plain::new([64 * 1024, 0], [RECV, SEND]));
        let end = |end| ChannelEnd {
            channel: pipe.clone(),
            end,
            mark: true,
        };
        let job = Arc::new(Mutex::new(DescriptorTable::<ChannelEnd>::new()));
        let main = table_for_child(&job, true);
        // pipe2 with O_CLOEXEC in the job thread.
        assert!(job.lock().put(14, end(End::First)).is_none());
        assert!(job.lock().put(15, end(End::Second)).is_none());
        // The main thread's descriptor call between pipe2 and the fork.
        let copy = main.lock().copy_lowest(14, None, true).unwrap();
        assert!(main.lock().remove(copy).unwrap().released().is_empty());
        // fork, then the child's dup2 onto its output and its exec.
        let child = table_for_child(&job, false);
        assert!(child.lock().copy_onto(15, 1, false).unwrap().is_none());
        let mut gone = Vec::new();
        child.lock().remove_range(14, 15, &mut gone, |e| e).unwrap();
        assert!(gone.iter().all(|e| e.released().is_empty()));
        // The job thread closes its write end and waits for the end of file.
        assert!(job.lock().remove(15).unwrap().released().is_empty());
        pipe.wait_queue(End::First).arm(READER, true, false);
        assert_eq!(pipe.readiness(End::First), (false, false, false));
        // The main thread's view is the same table: it holds no write end.
        assert!(main.lock().get(15).is_none());
        // The child ends: its table was the write end's last holder.
        drop(child);
        assert!(WOKEN.lock().contains(&READER));
        assert!(!pipe.held(End::Second));
        assert_eq!(pipe.readiness(End::First), (true, false, true));
        assert_eq!(super::take(&pipe, End::First, 8, false), Ok(0));
    }
}

#[test]
fn reserved_services_map_only_held_memory_and_only_display_releases_passed_channels() {
    in_order(
        "proc/resident_call.rs",
        "pub(crate) fn dispatch_trap(",
        &[
            "if crate::proc::is_reserved_pid(call.pid()) { return false; }",
            "swap_own_image(call.pid(), tf)",
            "dispatch_scoped(tf, call)",
        ],
    );
    in_order(
        "ipc/resident_channel.rs",
        "pub(crate) fn syscall",
        &[
            "call_filter_active::admit_call(pid, calls, fd)",
            "op if wire::service_operation_v1(op) => TASKS.received(pid, a)",
        ],
    );
    let release = [abi::channel::OP_RELEASE_RECEIVED_V1, 7, 0, 0, 0, 0];
    assert!(abi::channel::service_operation_v1(release[0]));
    assert_eq!(
        abi::channel::judgment_v1(&release),
        (&[] as &[u32], Some(7u64))
    );
    in_order(
        "proc/task_resources.rs",
        "fn inspect_service<",
        &["if pid == 0 || !super::is_reserved_pid(pid) { return None; }"],
    );
    in_order(
        "proc/task_resources.rs",
        "pub(crate) fn received(",
        &[
            "if pid != crate::storage::DISPLAYOS_PID { return Err(-EOPNOTSUPP); }",
            "match op {",
        ],
    );
    in_order(
        "memory/descriptor_mapping.rs",
        "pub(crate) fn map_received(",
        &[
            "memory_change_gate::begin(pid)",
            "capture()",
            "let FdKind::Shm { obj } = entry.kind else",
            "if !readable(entry.flags)",
            "prot: wire::PROT_READ,",
            "can_write: false,",
            "shared_mapping_transaction::map_fixed(",
        ],
    );
    in_order(
        "memory/descriptor_mapping.rs",
        "pub(crate) fn unmap_received(",
        &[
            "memory_change_gate::begin(pid)",
            "wire::unmap_len_v1(addr, len)",
            "shared_mapping_owner::covers(&maps.lock(), addr, bytes as u64)",
            "shared_mapping_transaction::unmap(pid, addr, bytes, &maps)",
        ],
    );
}
