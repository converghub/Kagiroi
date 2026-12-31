use super::*;
use crate::server::private_workspace::mount::WorkspaceMount;
use abi::compat_connection::{
    ConnectInfoV1, EVENT_REVOKED_V1, EVENT_RUNG_V1, EventV1, OP_ADOPT_V1, OP_DATASYNC_V1,
    OP_LIST_V1, OP_PREAD_V1, OP_PWRITE_V1, OP_READ_V1, OP_SEEK_V1, OP_STAT_V1, OP_SYNC_V1,
    OP_TRUNCATE_V1, OP_WRITE_V1, RESULT_REFUSED_V1, RING_BYTES_V1, RING_MAGIC_V1, RING_SLOTS_V1,
    SLOT_DATA_BYTES_V1, SLOT_REQUEST_ARG_V1, SLOT_REQUEST_LENGTH_V1, SLOT_REQUEST_OFFSET_V1,
    SLOT_REQUEST_OP_V1, SLOT_REQUEST_REFERENCE_V1, SLOT_REQUEST_SEQ_V1, SLOT_RESPONSE_RESULT_V1,
    SLOT_RESPONSE_SEQ_V1, WORD_MAGIC_V1, WORD_REFUSED_V1, WORD_SERVED_OPS_V1, WORD_SERVED_V1,
    slot_data_offset_v1, slot_word_v1,
};
use abi::linux_workspace::WorkspaceIdentity;
use alloc::vec;

const WS: WorkspaceIdentity = WorkspaceIdentity {
    root_pid: 4103,
    fs_namespace: 3,
    generation: 9,
};
const OWNER: (u32, u32) = (1000, 1001);

/// The pages of one connection, as the Kernel would map them.
struct Ring(Vec<u64>);

impl Ring {
    fn new() -> Self {
        Self(vec![0; RING_BYTES_V1 / 8])
    }
    fn base(&mut self) -> u64 {
        self.0.as_mut_ptr() as u64
    }
    fn info(&mut self, connection: u64) -> ConnectInfoV1 {
        ConnectInfoV1 {
            connection,
            server_window: self.base(),
            pages: 65,
            created: 1,
            owner_uid: OWNER.0,
            owner_gid: OWNER.1,
            workspace: WS.generation,
            root_pid: WS.root_pid,
            fs_namespace: WS.fs_namespace,
            withheld: 0,
            reserved: 0,
        }
    }
    #[allow(clippy::too_many_arguments)]
    fn request(
        &mut self,
        slot: usize,
        seq: u64,
        op: u64,
        reference: u64,
        offset: u64,
        length: u64,
        arg: u64,
    ) {
        let w = |word| slot_word_v1(slot, word);
        self.0[w(SLOT_REQUEST_OP_V1)] = op;
        self.0[w(SLOT_REQUEST_REFERENCE_V1)] = reference;
        self.0[w(SLOT_REQUEST_OFFSET_V1)] = offset;
        self.0[w(SLOT_REQUEST_LENGTH_V1)] = length;
        self.0[w(SLOT_REQUEST_ARG_V1)] = arg;
        self.0[w(SLOT_REQUEST_SEQ_V1)] = seq;
    }
    fn result(&self, slot: usize) -> (u64, i64) {
        (
            self.0[slot_word_v1(slot, SLOT_RESPONSE_SEQ_V1)],
            self.0[slot_word_v1(slot, SLOT_RESPONSE_RESULT_V1)] as i64,
        )
    }
    fn bytes(&mut self) -> &mut [u8] {
        // SAFETY: the words' own bytes.
        unsafe { core::slice::from_raw_parts_mut(self.0.as_mut_ptr().cast::<u8>(), RING_BYTES_V1) }
    }
    fn data(&mut self, slot: usize, n: usize) -> Vec<u8> {
        let at = slot_data_offset_v1(slot);
        self.bytes()[at..at + n].to_vec()
    }
    fn put(&mut self, slot: usize, bytes: &[u8]) {
        let at = slot_data_offset_v1(slot);
        self.bytes()[at..at + bytes.len()].copy_from_slice(bytes);
    }
}

const O_RDONLY: u32 = 0;
const O_WRONLY: u32 = 1;
const O_RDWR: u32 = 2;

type Answer = Option<Result<i64, isize>>;

fn untouched(_: WorkspaceRequestHeader, _: &[u8], _: &mut [u8]) -> Answer {
    panic!("a refused request never reaches the mount")
}

fn no_adoption(_: u64) -> Option<(WorkspaceIdentity, u32)> {
    panic!("no adoption was rung")
}

fn no_adopt_call(_: u64, _: u64, _: u64) -> (isize, ConnectInfoV1) {
    panic!("no adoption is answered")
}

#[test]
fn a_bound_reference_is_served_on_its_own_connection_for_the_admitted_operation_only() {
    let mut direct = Direct::new();
    let mut a = Ring::new();
    let mut b = Ring::new();
    let (_, a_ref) = direct.bind(WS, 0x10, O_RDWR, |_| Ok(a.info(7))).unwrap();
    assert_eq!(a.0[WORD_MAGIC_V1], RING_MAGIC_V1);
    let (_, b_ref) = direct.bind(WS, 0x11, O_RDWR, |_| Ok(b.info(8))).unwrap();
    assert_ne!(a_ref, b_ref);
    assert_eq!(direct.connections(), 2);

    // A's reference on A's connection: the mount runs the projected pread
    // header with A's token.
    a.request(2, 1, OP_PREAD_V1, a_ref, 5, 4, 0);
    let mut seen = None;
    assert!(direct.serve(7, 2, (a_ref, OP_PREAD_V1), |h, input, out| {
        seen = Some((
            h.operation,
            h.handle,
            h.offset,
            h.flags,
            h.output_limit,
            input.len(),
        ));
        out.copy_from_slice(b"data");
        Some(Ok(4))
    }));
    assert_eq!(seen, Some((Op::Read as u16, 0x10, 5, 1, 4, 0)));
    assert_eq!(a.result(2), (1, 4));
    assert_eq!(a.data(2, 4), b"data");
    assert_eq!(a.0[WORD_SERVED_V1], 1);
    assert_eq!(a.0[WORD_SERVED_OPS_V1 + OP_PREAD_V1 as usize], 1);
    // The same request is not served twice; a slot out of range never.
    assert!(!direct.serve(7, 2, (a_ref, OP_PREAD_V1), untouched));
    assert!(!direct.serve(7, RING_SLOTS_V1, (a_ref, OP_PREAD_V1), untouched));

    // Every operation: B presents A's reference on B's connection; refused,
    // whatever the Kernel admitted (B's own reference, or A's).
    let mut seq = 0;
    for op in [
        OP_READ_V1,
        OP_PREAD_V1,
        OP_WRITE_V1,
        OP_PWRITE_V1,
        OP_SEEK_V1,
        OP_STAT_V1,
        OP_LIST_V1,
        OP_TRUNCATE_V1,
        OP_SYNC_V1,
        OP_DATASYNC_V1,
    ] {
        for admitted in [b_ref, a_ref] {
            seq += 1;
            b.request(0, seq, op, a_ref, 0, 4, 0);
            assert!(direct.serve(8, 0, (admitted, op), untouched));
            assert_eq!(b.result(0), (seq, RESULT_REFUSED_V1), "op {op}");
        }
        // A request naming another operation than the admitted one.
        seq += 1;
        a.request(1, seq, op, a_ref, 0, 4, 0);
        let other = if op == OP_SYNC_V1 {
            OP_DATASYNC_V1
        } else {
            OP_SYNC_V1
        };
        assert!(direct.serve(7, 1, (a_ref, other), untouched));
        assert_eq!(a.result(1), (seq, RESULT_REFUSED_V1), "op {op}");
    }
    // A request naming another reference than the one the Kernel admitted.
    a.request(3, 1, OP_READ_V1, a_ref, 0, 4, 0);
    assert!(direct.serve(7, 3, (a_ref + 100, OP_READ_V1), untouched));
    assert_eq!(a.result(3), (1, RESULT_REFUSED_V1));
    assert_eq!(direct.counters.served, 1);
    assert_eq!(b.0[WORD_REFUSED_V1], 20);
}

#[test]
fn name_only_references_never_gain_io_rights_on_adoption() {
    let mut direct = Direct::new();
    let mut ring = Ring::new();
    let flags = abi::boot_view::O_PATH | abi::boot_view::O_CLOEXEC;
    let (_, path) = direct.bind(WS, 0x20, flags, |_| Ok(ring.info(3))).unwrap();
    assert_eq!(rights_of(0x20, flags), Rights::NONE);
    assert_eq!(rights_of(0x20, abi::boot_view::O_PATH), Rights::NONE);
    for (i, op) in [
        OP_READ_V1,
        OP_PREAD_V1,
        OP_WRITE_V1,
        OP_PWRITE_V1,
        OP_LIST_V1,
        OP_TRUNCATE_V1,
    ]
    .into_iter()
    .enumerate()
    {
        let seq = i as u64 + 1;
        ring.request(0, seq, op, path, 0, 8, 0);
        assert!(direct.serve(3, 0, (path, op), |_, _, _| panic!(
            "data request reached mount"
        )));
        assert_eq!(ring.result(0), (seq, -(abi::errno::EBADF as i64)));
    }
}

#[test]
fn rights_length_retirement_and_revocation_refuse_before_any_use() {
    let mut direct = Direct::new();
    let mut ring = Ring::new();
    let (_, writer) = direct
        .bind(WS, 0x20, O_WRONLY, |_| Ok(ring.info(3)))
        .unwrap();
    let (_, reader) = direct
        .bind(WS, 0x21, O_RDONLY, |_| Ok(ring.info(3)))
        .unwrap();
    // A write-only description has no read right, a read-only one no write
    // right: the operation's own errno, as the mount answers the Kernel's
    // projection of it, without running it. The operations that need
    // neither are served on both.
    let ebadf = -(abi::errno::EBADF as i64);
    let mut seq = 0;
    for (reference, op, refusal) in [
        (writer, OP_READ_V1, Some(ebadf)),
        (writer, OP_PREAD_V1, Some(ebadf)),
        (writer, OP_LIST_V1, Some(-(abi::errno::ENOTDIR as i64))),
        (reader, OP_WRITE_V1, Some(ebadf)),
        (reader, OP_PWRITE_V1, Some(ebadf)),
        (reader, OP_TRUNCATE_V1, Some(ebadf)),
        (writer, OP_SEEK_V1, None),
        (reader, OP_STAT_V1, None),
        (writer, OP_SYNC_V1, None),
        (reader, OP_DATASYNC_V1, None),
    ] {
        seq += 1;
        ring.request(0, seq, op, reference, 0, 8, 0);
        let mut ran = false;
        assert!(direct.serve(3, 0, (reference, op), |_, _, out| {
            ran = true;
            Some(Ok(if op == OP_STAT_V1 {
                out.len() as i64
            } else {
                0
            }))
        }));
        assert_eq!(ran, refusal.is_none(), "op {op}");
        if let Some(errno) = refusal {
            assert_eq!(ring.result(0), (seq, errno), "op {op}");
            assert_eq!(missing_right(op), errno);
        } else {
            assert!(ring.result(0).1 >= 0, "op {op}");
        }
    }
    // A buffer length beyond the slot window is refused; an empty transfer
    // runs (the description answers it).
    seq += 1;
    ring.request(
        0,
        seq,
        OP_READ_V1,
        reader,
        0,
        SLOT_DATA_BYTES_V1 as u64 + 1,
        0,
    );
    assert!(direct.serve(3, 0, (reader, OP_READ_V1), untouched));
    assert_eq!(ring.result(0), (seq, RESULT_REFUSED_V1));
    for op in [OP_READ_V1, OP_LIST_V1] {
        seq += 1;
        ring.request(0, seq, op, reader, 0, 0, 0);
        assert!(direct.serve(3, 0, (reader, op), |h, input, out| {
            assert!(input.is_empty() && out.is_empty() && h.output_limit == 0);
            Some(Ok(0))
        }));
        assert_eq!(ring.result(0), (seq, 0), "op {op}");
    }
    seq += 1;
    ring.request(0, seq, OP_WRITE_V1, writer, 0, 0, 0);
    assert!(direct.serve(3, 0, (writer, OP_WRITE_V1), |h, input, _| {
        assert!(input.is_empty() && h.input_len == 0);
        Some(Ok(0))
    }));
    assert_eq!(ring.result(0), (seq, 0));
    // An unknown operation, even if the Kernel had admitted it.
    seq += 1;
    ring.request(0, seq, 99, reader, 0, 8, 0);
    assert!(direct.serve(3, 0, (reader, 99), untouched));
    assert_eq!(ring.result(0), (seq, RESULT_REFUSED_V1));
    // An errno of the mount is the answer; no mount of the workspace makes
    // the description stale.
    seq += 1;
    ring.request(0, seq, OP_READ_V1, reader, 0, 8, 0);
    assert!(direct.serve(3, 0, (reader, OP_READ_V1), |_, _, _| Some(Err(
        -abi::errno::EISDIR
    ))));
    assert_eq!(ring.result(0), (seq, -(abi::errno::EISDIR as i64)));
    seq += 1;
    ring.request(0, seq, OP_READ_V1, reader, 0, 8, 0);
    assert!(direct.serve(3, 0, (reader, OP_READ_V1), |_, _, _| None));
    assert_eq!(ring.result(0), (seq, -(abi::errno::ESTALE as i64)));
    // More bytes than asked, or a stat of another size, is the Kernel
    // completion's EIO.
    seq += 1;
    ring.request(0, seq, OP_READ_V1, reader, 0, 8, 0);
    assert!(direct.serve(3, 0, (reader, OP_READ_V1), |_, _, _| Some(Ok(9))));
    assert_eq!(ring.result(0), (seq, -(abi::errno::EIO as i64)));
    seq += 1;
    ring.request(0, seq, OP_STAT_V1, reader, 0, 128, 0);
    assert!(direct.serve(3, 0, (reader, OP_STAT_V1), |_, _, _| Some(Ok(64))));
    assert_eq!(ring.result(0), (seq, -(abi::errno::EIO as i64)));
    // The Kernel retired the description: its reference is gone.
    direct.retired(0x21);
    seq += 1;
    ring.request(0, seq, OP_STAT_V1, reader, 0, 128, 0);
    assert!(direct.serve(3, 0, (reader, OP_STAT_V1), untouched));
    assert_eq!(ring.result(0), (seq, RESULT_REFUSED_V1));
    // A revoked connection has no window and no reference left.
    let (_, again) = direct
        .bind(WS, 0x22, O_RDONLY, |_| Ok(ring.info(3)))
        .unwrap();
    direct.events(
        &[EventV1 {
            kind: EVENT_REVOKED_V1,
            connection: 3,
            ..EventV1::default()
        }],
        untouched,
        no_adoption,
        no_adopt_call,
        |_, _| panic!("no wake"),
    );
    assert_eq!(direct.connections(), 0);
    ring.request(0, seq + 1, OP_STAT_V1, again, 0, 128, 0);
    assert!(!direct.serve(3, 0, (again, OP_STAT_V1), untouched));
    assert!(direct.report_due(true));
}

#[test]
fn slots_are_served_apart_and_wake_their_own_slot() {
    let mut direct = Direct::new();
    let mut ring = Ring::new();
    let (_, reference) = direct.bind(WS, 0x40, O_RDWR, |_| Ok(ring.info(5))).unwrap();
    let mut events = Vec::new();
    for slot in 0..RING_SLOTS_V1 {
        ring.request(slot, 1, OP_PREAD_V1, reference, slot as u64 * 10, 2, 0);
        events.push(EventV1 {
            kind: EVENT_RUNG_V1,
            connection: 5,
            reference,
            operation: OP_PREAD_V1,
            slot: slot as u64,
        });
    }
    let mut woken = Vec::new();
    direct.events(
        &events,
        |h, _, out| {
            out.copy_from_slice(&[h.offset as u8, h.offset as u8 + 1]);
            Some(Ok(2))
        },
        no_adoption,
        no_adopt_call,
        |connection, slot| woken.push((connection, slot)),
    );
    assert_eq!(woken, [(5, 0), (5, 1), (5, 2), (5, 3)]);
    for slot in 0..RING_SLOTS_V1 {
        assert_eq!(ring.result(slot), (1, 2));
        let first = slot as u8 * 10;
        assert_eq!(ring.data(slot, 2), [first, first + 1]);
    }
    // The ringing thread waits until the server is done with its ring: a
    // replayed sequence or a connection without a window is not served,
    // and its slot is still answered, with the old response left in place.
    woken.clear();
    let unknown = EventV1 {
        connection: 6,
        ..events[0]
    };
    direct.events(
        &[events[1], unknown],
        |_, _, _| panic!("nothing is served"),
        no_adoption,
        no_adopt_call,
        |connection, slot| woken.push((connection, slot)),
    );
    assert_eq!(woken, [(5, 1), (6, 0)]);
    assert_eq!(ring.result(1), (1, 2));
}

/// Stage 5b-2: a description the caller holds (the Kernel named its token
/// in the event) gets a reference of its own on the caller's connection,
/// which may be new to the server, with the rights of the description's own
/// access mode: an operation that mode does not allow is refused, and the
/// reference serves on that connection only.
#[test]
fn an_adopted_description_serves_only_its_own_access_mode_on_the_callers_connection() {
    let mut direct = Direct::new();
    let mut parent = Ring::new();
    let mut child = Ring::new();
    // The parent opened 0x10 read-only on connection 7.
    let (_, parent_ref) = direct
        .bind(WS, 0x10, O_RDONLY, |_| Ok(parent.info(7)))
        .unwrap();
    // The child's connection 8 is new to the server: its first ring adopts.
    child.request(1, 1, OP_ADOPT_V1, 0, 0, 0, 0);
    let adopt = EventV1 {
        kind: EVENT_RUNG_V1,
        connection: 8,
        reference: 0x10,
        operation: OP_ADOPT_V1,
        slot: 1,
    };
    let mut asked = Vec::new();
    let mut offered = Vec::new();
    let mut woken = Vec::new();
    let info = child.info(8);
    direct.events(
        &[adopt],
        untouched,
        |token| {
            asked.push(token);
            Some((WS, O_RDONLY))
        },
        |connection, slot, reference| {
            offered.push((connection, slot, reference));
            (0, info)
        },
        |connection, slot| woken.push((connection, slot)),
    );
    assert_eq!(asked, [0x10]);
    assert_eq!(woken, [(8, 1)]);
    let child_ref = offered[0].2;
    assert_eq!(offered, [(8, 1, child_ref)]);
    assert!(child_ref != 0 && child_ref != parent_ref);
    assert_eq!(child.result(1), (1, 0));
    assert_eq!(child.0[WORD_MAGIC_V1], RING_MAGIC_V1);
    assert_eq!(direct.connections(), 2);
    assert_eq!(
        (direct.counters.adopted, direct.counters.adopt_declined),
        (1, 0)
    );
    // Reading is the description's right; writing is not (its errno).
    child.request(2, 1, OP_PREAD_V1, child_ref, 0, 4, 0);
    assert!(direct.serve(8, 2, (child_ref, OP_PREAD_V1), |h, _, out| {
        assert_eq!(h.handle, 0x10);
        out.copy_from_slice(b"data");
        Some(Ok(4))
    }));
    assert_eq!(child.result(2), (1, 4));
    for op in [OP_PWRITE_V1, OP_WRITE_V1, OP_TRUNCATE_V1] {
        let seq = op + 10;
        child.request(2, seq, op, child_ref, 0, 4, 0);
        assert!(direct.serve(8, 2, (child_ref, op), untouched));
        assert_eq!(
            child.result(2),
            (seq, -(abi::errno::EBADF as i64)),
            "op {op}"
        );
    }
    // Each reference serves on its own connection only.
    parent.request(0, 1, OP_PREAD_V1, child_ref, 0, 4, 0);
    assert!(direct.serve(7, 0, (child_ref, OP_PREAD_V1), untouched));
    assert_eq!(parent.result(0), (1, RESULT_REFUSED_V1));
    child.request(0, 1, OP_PREAD_V1, parent_ref, 0, 4, 0);
    assert!(direct.serve(8, 0, (parent_ref, OP_PREAD_V1), untouched));
    assert_eq!(child.result(0), (1, RESULT_REFUSED_V1));
}

/// A token the server does not bind is declined (the Kernel binds nothing);
/// an adoption no longer pending is not answered; a description bound
/// meanwhile by another adoption answers zero without a second reference;
/// a connection of another workspace generation registers nothing.
#[test]
fn an_adoption_is_declined_or_left_alone_unless_the_server_binds_the_description() {
    let mut direct = Direct::new();
    let mut ring = Ring::new();
    let adopt = |slot: u64, token: u64| EventV1 {
        kind: EVENT_RUNG_V1,
        connection: 9,
        reference: token,
        operation: OP_ADOPT_V1,
        slot,
    };
    let info = ring.info(9);
    let mut offered = Vec::new();
    ring.request(0, 1, OP_ADOPT_V1, 0, 0, 0, 0);
    direct.events(
        &[adopt(0, 0x5_0000_0000_0001)],
        untouched,
        |_| None,
        |_, _, reference| {
            offered.push(reference);
            (0, info)
        },
        |_, _| {},
    );
    assert_eq!(offered, [0]);
    assert_eq!(ring.result(0), (1, RESULT_REFUSED_V1));
    assert_eq!(direct.counters.adopt_declined, 1);
    // Withdrawn before the server answered: the Kernel describes nothing
    // and the slot keeps its old response.
    ring.request(0, 2, OP_ADOPT_V1, 0, 0, 0, 0);
    assert!(!direct.adopt(9, 0, 0x20, Some((WS, O_RDWR)), |_| (
        -(abi::errno::ENOENT as isize),
        ConnectInfoV1::default()
    )));
    assert_eq!(ring.result(0), (1, RESULT_REFUSED_V1));
    // Bound meanwhile: answered zero, nothing registered here.
    let before = direct.custody.reference_count();
    assert!(direct.adopt(9, 0, 0x20, Some((WS, O_RDWR)), |_| (
        -(abi::errno::EEXIST as isize),
        info
    )));
    assert_eq!(ring.result(0), (2, 0));
    assert_eq!(direct.custody.reference_count(), before);
    // A connection stamped with another workspace generation.
    let mut other = info;
    other.workspace += 1;
    ring.request(1, 1, OP_ADOPT_V1, 0, 0, 0, 0);
    assert!(direct.adopt(9, 1, 0x21, Some((WS, O_RDWR)), |_| (0, other)));
    assert_eq!(ring.result(1), (1, RESULT_REFUSED_V1));
    assert_eq!(direct.custody.reference_count(), before);
    // A slot the connection does not have.
    assert!(!direct.adopt(9, RING_SLOTS_V1, 0x21, Some((WS, O_RDWR)), |_| panic!()));
}

#[test]
fn the_mount_reports_the_access_mode_a_description_was_opened_with() {
    let mut mount = WorkspaceMount::new(WS, 64, 1 << 20, 16).unwrap();
    for (flags, mode) in [(0o100, O_RDONLY), (0o101, O_WRONLY), (0o2102, O_RDWR)] {
        let token = open(&mut mount, b"f", flags);
        assert_eq!(mount.access_mode(token), Ok(mode));
    }
    assert_eq!(
        mount.access_mode(0x7777),
        Err(-(abi::errno::EBADF as isize))
    );
}

#[test]
fn a_refused_connect_or_failed_reply_leaves_no_usable_reference() {
    let mut direct = Direct::new();
    assert_eq!(
        direct.bind(WS, 0x30, O_RDONLY, |_| Err(-abi::errno::ENOSPC)),
        None
    );
    assert_eq!(direct.counters.connect_failed, 1);
    assert_eq!(direct.connections(), 0);
    let mut ring = Ring::new();
    let (local, reference) = direct
        .bind(WS, 0x31, O_RDONLY, |_| Ok(ring.info(4)))
        .unwrap();
    direct.unbind(local, reference);
    ring.request(0, 1, OP_PREAD_V1, reference, 0, 1, 0);
    assert!(direct.serve(4, 0, (reference, OP_PREAD_V1), untouched));
    assert_eq!(ring.result(0), (1, RESULT_REFUSED_V1));
}

fn kernel_header(
    op: Op,
    handle: u64,
    flags: u32,
    offset: u64,
    name: &[u8],
    out: u32,
) -> WorkspaceRequestHeader {
    WorkspaceRequestHeader {
        version: wire::VERSION,
        operation: op as u16,
        subject_pid: WS.root_pid,
        workspace: WS,
        request_id: 1,
        handle,
        offset,
        flags,
        first_len: name.len() as u16,
        second_len: 0,
        input_len: 0,
        output_limit: out,
        directory: 0,
        other_directory: 0,
    }
}

fn open(mount: &mut WorkspaceMount, name: &[u8], flags: u32) -> u64 {
    let h = kernel_header(Op::Open, 0, flags, 0o600, name, 8);
    mount.dispatch(h.parse(name).unwrap(), &mut [0; 8]).unwrap() as u64
}

/// One Linux call on a description, as the Kernel projects it
/// (`kernel/src/compat/linux/workspace_io.rs`): the header and the input.
fn projected(token: u64, call: &Request, body: &[u8]) -> (WorkspaceRequestHeader, Vec<u8>) {
    let len = call.length as u32;
    let (mut h, input) = match call.op {
        OP_READ_V1 => (kernel_header(Op::Read, token, 0, 0, b"", len), vec![]),
        OP_PREAD_V1 => (
            kernel_header(Op::Read, token, 1, call.offset, b"", len),
            vec![],
        ),
        OP_WRITE_V1 => (kernel_header(Op::Write, token, 0, 0, b"", 0), body.to_vec()),
        OP_PWRITE_V1 => (
            kernel_header(Op::Write, token, 1, call.offset, b"", 0),
            body.to_vec(),
        ),
        OP_SEEK_V1 => (
            kernel_header(Op::Seek, token, call.arg as u32, call.offset, b"", 0),
            vec![],
        ),
        OP_STAT_V1 => (
            kernel_header(Op::Stat, token, call.arg as u32, 0, b"", 128),
            vec![],
        ),
        OP_LIST_V1 => (kernel_header(Op::List, token, 0, 0, b"", len), vec![]),
        OP_TRUNCATE_V1 => (
            kernel_header(Op::Truncate, token, call.offset as u32, call.offset, b"", 0),
            vec![],
        ),
        _ => (kernel_header(Op::Sync, token, 0, 0, b"", 0), vec![]),
    };
    h.input_len = input.len() as u32;
    (h, input)
}

/// The Kernel-projected call and the direct request run the same mount
/// operation on twin files: results, data, errors, the description's
/// position and the file's bytes agree after every step of a sequence
/// (O_APPEND, SEEK_DATA, truncation, listing, stat with the stamped owner).
#[test]
fn every_direct_operation_runs_the_projected_operation_of_the_mount() {
    let mut mount = WorkspaceMount::new(WS, 64, 1 << 20, 16).unwrap();
    let made = kernel_header(Op::Mkdir, 0, 0, 0o700, b"d", 0);
    assert_eq!(mount.dispatch(made.parse(b"d").unwrap(), &mut []), Ok(0));
    for name in [&b"d/x"[..], b"d/y"] {
        open(&mut mount, name, 0o102);
    }
    let mut direct = Direct::new();
    let mut ring = Ring::new();
    // Twin descriptions: k is the Kernel path's, d the direct path's.
    for (append, flags) in [(false, 0o102u32), (true, 0o2102)] {
        let k = open(&mut mount, if append { b"ka" } else { b"k" }, flags);
        let d = open(&mut mount, if append { b"da" } else { b"dd" }, flags);
        let dk = open(&mut mount, b"d", 0o40000);
        let dd = open(&mut mount, b"d", 0o40000);
        let (_, reference) = direct.bind(WS, d, flags, |_| Ok(ring.info(6))).unwrap();
        let (_, list_ref) = direct.bind(WS, dd, 0o40000, |_| Ok(ring.info(6))).unwrap();
        let body: Vec<u8> = (0..9000u32).map(|n| (n * 7) as u8).collect();
        let steps: &[(u64, u64, u64, u64, usize)] = &[
            // (op, offset, length, arg, bytes of the body written)
            (OP_WRITE_V1, 0, 9000, 0, 9000),
            (OP_SEEK_V1, 0, 0, 1, 0),
            (OP_PWRITE_V1, 100, 50, 0, 50),
            (OP_SEEK_V1, 0, 0, 1, 0),
            (OP_SEEK_V1, 10, 0, 0, 0),
            (OP_READ_V1, 0, 4096, 0, 0),
            (OP_SEEK_V1, 0, 0, 1, 0),
            (OP_PREAD_V1, 8990, 100, 0, 0),
            (OP_PREAD_V1, 9000, 16, 0, 0),
            (OP_PREAD_V1, u64::MAX, 8, 0, 0),
            (OP_SEEK_V1, 0, 0, 3, 0),
            (OP_SEEK_V1, 0, 0, 4, 0),
            (OP_SEEK_V1, 1 << 40, 0, 3, 0),
            (OP_SEEK_V1, 0, 0, 9, 0),
            (OP_SEEK_V1, (-5i64) as u64, 0, 0, 0),
            (OP_STAT_V1, 0, 128, 0, 0),
            (OP_STAT_V1, 0, 128, 0x1000, 0),
            (OP_STAT_V1, 0, 128, 0x4000, 0),
            (OP_TRUNCATE_V1, 4000, 0, 0, 0),
            (OP_TRUNCATE_V1, (-1i64) as u64, 0, 0, 0),
            (OP_READ_V1, 0, 9000, 0, 0),
            (OP_SYNC_V1, 0, 0, 0, 0),
            (OP_DATASYNC_V1, 0, 0, 0, 0),
            (OP_WRITE_V1, 0, 3, 0, 3),
            (OP_STAT_V1, 0, 128, 0, 0),
        ];
        let mut seq = 0;
        for &(op, offset, length, arg, written) in steps {
            let call = Request {
                seq: 0,
                op,
                reference,
                offset,
                length,
                arg,
            };
            let (h, input) = projected(k, &call, &body[..written]);
            let mut kernel_out = vec![0u8; h.output_limit as usize];
            let kernel = mount.dispatch(h.parse(&input).unwrap(), &mut kernel_out);
            if let (Op::Stat, Ok(128)) = (Op::try_from(h.operation).unwrap(), kernel) {
                // The Kernel's completion writes the owner.
                kernel_out[24..28].copy_from_slice(&OWNER.0.to_le_bytes());
                kernel_out[28..32].copy_from_slice(&OWNER.1.to_le_bytes());
            }
            seq += 1;
            ring.request(1, seq, op, reference, offset, length, arg);
            ring.put(1, &body[..written]);
            assert!(direct.serve(6, 1, (reference, op), |h, input, out| {
                Some(mount.dispatch(h.parse(input)?, out))
            }));
            let (_, result) = ring.result(1);
            let expect = kernel.unwrap_or_else(|e| e as i64);
            assert_eq!(result, expect, "append {append} op {op} offset {offset}");
            if result > 0 && matches!(op, OP_READ_V1 | OP_PREAD_V1 | OP_STAT_V1) {
                let n = result as usize;
                let mut data = ring.data(1, n);
                if op == OP_STAT_V1 {
                    // Twin files: everything but the inode number agrees,
                    // the stamped owner included.
                    data[8..16].copy_from_slice(&kernel_out[8..16]);
                }
                assert_eq!(data, kernel_out[..n], "op {op}");
            }
        }
        // The twins end with the same bytes and the same position.
        let mut positions = [0i64; 2];
        for (token, position) in [k, d].into_iter().zip(positions.iter_mut()) {
            let h = kernel_header(Op::Seek, token, 1, 0, b"", 0);
            *position = mount.dispatch(h.parse(&[]).unwrap(), &mut []).unwrap();
        }
        assert_eq!(positions[0], positions[1]);
        assert_eq!(positions[0], if append { 4003 } else { 9003 });
        let mut contents = [vec![0u8; 9100], vec![0u8; 9100]];
        for (token, out) in [k, d].into_iter().zip(contents.iter_mut()) {
            let h = kernel_header(Op::Read, token, 1, 0, b"", 9100);
            let n = mount.dispatch(h.parse(&[]).unwrap(), out).unwrap();
            out.truncate(n as usize);
        }
        assert_eq!(contents[0], contents[1], "append {append}");
        // getdents64 lists the same directory on both paths, window by window.
        for _ in 0..3 {
            let (h, _) = projected(
                dk,
                &Request {
                    op: OP_LIST_V1,
                    length: 48,
                    ..Request::default()
                },
                &[],
            );
            let mut kernel_out = vec![0u8; 48];
            let kernel = mount.dispatch(h.parse(&[]).unwrap(), &mut kernel_out);
            seq += 1;
            ring.request(2, seq, OP_LIST_V1, list_ref, 0, 48, 0);
            assert!(direct.serve(6, 2, (list_ref, OP_LIST_V1), |h, input, out| {
                Some(mount.dispatch(h.parse(input)?, out))
            }));
            let expect = kernel.unwrap_or_else(|e| e as i64);
            assert_eq!(ring.result(2).1, expect);
            if expect > 0 {
                assert_eq!(ring.data(2, expect as usize), kernel_out[..expect as usize]);
            }
        }
    }
}

/// Stage 5b-5: a description of the read-only FIDO `/sys` view answers every
/// direct operation as its projection does (the same result, bytes and
/// errno), for a subject with the grant (an authenticator attached or none)
/// and for one whose grant ended after the open. Its references carry both
/// rights, so the view's own refusals (a write `EBADF`, a truncation or an
/// fsync `EACCES`) are what the caller sees, and its stat keeps the view's
/// own owner.
#[test]
fn the_fido_view_answers_every_direct_operation_as_its_projection() {
    use crate::server::fido_sysfs::{MOUNT, SysfsMount};
    use abi::fido_hid::{FidoDeviceInfo, MAX_DESCRIPTOR};
    use abi::linux_fido_sysfs::SubjectFacts;
    let root = abi::vfs_mount::mount_root_token(MOUNT);
    let mut descriptor = [0; MAX_DESCRIPTOR];
    descriptor[..3].copy_from_slice(&[0x06, 0xd0, 0xf1]);
    let device = SubjectFacts::from_device(Some(&FidoDeviceInfo {
        generation: 31,
        port: 7,
        interface: 2,
        vendor: 0x1234,
        product: 0xcafe,
        descriptor_len: 3,
        descriptor,
    }));
    const O_DIRECTORY: u32 = 0o40000;
    let body = [7u8; 3];
    let steps: &[(u64, u64, u64, u64, usize)] = &[
        // (op, offset, length, arg, bytes of the body written)
        (OP_READ_V1, 0, 64, 0, 0),
        (OP_SEEK_V1, 0, 0, 0, 0),
        (OP_PREAD_V1, 4, 16, 0, 0),
        (OP_READ_V1, 0, 4096, 0, 0),
        (OP_SEEK_V1, 0, 0, 1, 0),
        (OP_SEEK_V1, 0, 0, 2, 0),
        (OP_SEEK_V1, 0, 0, 3, 0),
        (OP_STAT_V1, 0, 128, 0, 0),
        (OP_LIST_V1, 0, 4096, 0, 0),
        (OP_LIST_V1, 0, 4096, 0, 0),
        (OP_WRITE_V1, 0, 3, 0, 3),
        (OP_PWRITE_V1, 0, 3, 0, 3),
        (OP_TRUNCATE_V1, 0, 0, 0, 0),
        (OP_SYNC_V1, 0, 0, 0, 0),
        (OP_DATASYNC_V1, 0, 0, 0, 0),
    ];
    let mut compared = 0;
    for (granted, attribute) in [
        (device, Some("class/hidraw/hidraw0/uevent")),
        (SubjectFacts::NO_DEVICE, None),
    ] {
        for lost in [false, true] {
            let mut view = SysfsMount::new();
            let open = |view: &mut SysfsMount, name: &str, flags: u32| -> u64 {
                let h = WorkspaceRequestHeader {
                    directory: root,
                    ..kernel_header(Op::Open, 0, flags, 0, name.as_bytes(), 8)
                };
                let request = h.parse(name.as_bytes()).unwrap();
                let opened = view.dispatch(request, || Ok(granted), &mut [0; 8]);
                opened.unwrap() as u64
            };
            let mut names = vec![(".", O_DIRECTORY), ("class/hidraw", O_DIRECTORY)];
            names.extend(attribute.map(|name| (name, 0)));
            let mut direct = Direct::new();
            let mut ring = Ring::new();
            let mut seq = 0;
            for (name, flags) in names {
                // Twin descriptions: k is the Kernel path's, d the direct one's.
                let k = open(&mut view, name, flags);
                let d = open(&mut view, name, flags);
                let (_, reference) = direct.bind(WS, d, flags, |_| Ok(ring.info(9))).unwrap();
                let facts = if lost {
                    Err(-(abi::errno::EACCES as isize))
                } else {
                    Ok(granted)
                };
                for &(op, offset, length, arg, written) in steps {
                    let call = Request {
                        seq: 0,
                        op,
                        reference,
                        offset,
                        length,
                        arg,
                    };
                    let (h, input) = projected(k, &call, &body[..written]);
                    let mut kernel_out = vec![0u8; h.output_limit as usize];
                    let kernel = view
                        .dispatch(h.parse(&input).unwrap(), || facts, &mut kernel_out)
                        .unwrap_or_else(|e| e as i64);
                    seq += 1;
                    ring.request(1, seq, op, reference, offset, length, arg);
                    ring.put(1, &body[..written]);
                    assert!(direct.serve(9, 1, (reference, op), |h, input, out| {
                        Some(view.dispatch(h.parse(input)?, || facts, out))
                    }));
                    let (_, result) = ring.result(1);
                    assert_eq!(result, kernel, "{name} lost {lost} op {op} arg {arg}");
                    if result > 0
                        && matches!(op, OP_READ_V1 | OP_PREAD_V1 | OP_LIST_V1 | OP_STAT_V1)
                    {
                        let n = result as usize;
                        assert_eq!(ring.data(1, n), kernel_out[..n], "{name} op {op}");
                    }
                    compared += 1;
                }
            }
        }
    }
    // Three descriptions with an authenticator, two without; granted and lost.
    assert_eq!(compared, steps.len() * (3 * 2 + 2 * 2));
}

/// The two existing server implementations, accessed only through their
/// ordinary dispatcher. A persistent-home fixture uses the actual volume
/// backend in memory; no different file operation is substituted.
enum OrdinaryMount {
    Temporary(WorkspaceMount),
    Home(crate::server::vfs_mount::BackendMount),
}

impl OrdinaryMount {
    fn new(home: bool) -> Self {
        if home {
            use kagiroi_vfs::Timestamp;
            use kagiroi_vfs::volume::{RamDevice, Volume};

            fn clock() -> Timestamp {
                Timestamp(1_700_000_000_123_456_789)
            }

            let volume = Volume::format(RamDevice::new(256), [3; 16], clock()).unwrap();
            Self::Home(
                crate::server::vfs_mount::BackendMount::new(
                    WS,
                    1,
                    "/home",
                    alloc::boxed::Box::new(volume),
                    clock,
                    16,
                )
                .unwrap(),
            )
        } else {
            Self::Temporary(WorkspaceMount::new(WS, 64, 1 << 20, 16).unwrap())
        }
    }

    fn root(&self) -> u64 {
        match self {
            Self::Temporary(_) => 0,
            Self::Home(_) => abi::vfs_mount::mount_root_token(1),
        }
    }

    fn dispatch(
        &mut self,
        request: wire::WorkspaceRequest<'_>,
        out: &mut [u8],
    ) -> Result<i64, isize> {
        match self {
            Self::Temporary(mount) => mount.dispatch(request, out),
            Self::Home(mount) => mount.dispatch(request, out),
        }
    }

    fn mkdir(&mut self, path: &[u8]) {
        let mut h = kernel_header(Op::Mkdir, 0, 0, 0o700, path, 0);
        h.directory = self.root();
        assert_eq!(self.dispatch(h.parse(path).unwrap(), &mut []), Ok(0));
    }

    fn open(&mut self, path: &[u8], flags: u32) -> u64 {
        let mut h = kernel_header(Op::Open, 0, flags, 0o600, path, 8);
        h.directory = self.root();
        self.dispatch(h.parse(path).unwrap(), &mut [0; 8]).unwrap() as u64
    }
}

/// A known ordinary application history, not just a comparison of the two
/// copies of the implementation. Each successful operation must agree with
/// its independent expected result, and the actual mounted bytes and cursor
/// must agree between the projected header and existing direct ring.
///
/// Run the same history on both mounted filesystems and with and without
/// O_APPEND. In particular pwrite modifies bytes but not the cursor; a
/// truncate (including extension) does not reposition it; EOF returns a
/// short result; a later write at the observed position preserves the hole.
#[test]
fn regular_file_position_history_matches_both_routes_on_both_mounts() {
    for home in [false, true] {
        for append in [false, true] {
            let mut mount = OrdinaryMount::new(home);
            mount.mkdir(b"d");
            let flags = if append { 0o2102 } else { 0o102 };
            let k = mount.open(b"d/a", flags);
            let d = mount.open(b"d/b", flags);
            let dk = mount.open(b"d", 0o40000);
            let dd = mount.open(b"d", 0o40000);

            let mut direct = Direct::new();
            let mut ring = Ring::new();
            let (_, reference) = direct.bind(WS, d, flags, |_| Ok(ring.info(6))).unwrap();
            let (_, list_ref) = direct.bind(WS, dd, 0o40000, |_| Ok(ring.info(6))).unwrap();
            let mut seq = 0;

            let mut step = |token: u64,
                            reference: u64,
                            op: u64,
                            offset: u64,
                            length: u64,
                            arg: u64,
                            body: &[u8],
                            expected: i64| {
                let call = Request {
                    op,
                    reference,
                    offset,
                    length,
                    arg,
                    ..Request::default()
                };
                let (h, input) = projected(token, &call, body);
                let mut projected_out = vec![0u8; h.output_limit as usize];
                assert_eq!(
                    mount.dispatch(h.parse(&input).unwrap(), &mut projected_out),
                    Ok(expected),
                    "projected home={home} append={append} op={op}"
                );
                if op == OP_STAT_V1 {
                    // The unchanged projection completion stamps these fields.
                    projected_out[24..28].copy_from_slice(&OWNER.0.to_le_bytes());
                    projected_out[28..32].copy_from_slice(&OWNER.1.to_le_bytes());
                }

                seq += 1;
                ring.request(0, seq, op, reference, offset, length, arg);
                ring.put(0, body);
                assert!(direct.serve(6, 0, (reference, op), |h, input, out| {
                    Some(mount.dispatch(h.parse(input)?, out))
                }));
                assert_eq!(
                    ring.result(0),
                    (seq, expected),
                    "direct home={home} append={append} op={op}"
                );

                let n = if matches!(op, OP_READ_V1 | OP_PREAD_V1 | OP_STAT_V1 | OP_LIST_V1) {
                    expected as usize
                } else {
                    0
                };
                let mut data = ring.data(0, n);
                if op == OP_STAT_V1 {
                    // The twins are two ordinary files of one directory;
                    // they should have distinct inode numbers.
                    assert_ne!(data[8..16], projected_out[8..16]);
                    data[8..16].copy_from_slice(&projected_out[8..16]);
                }
                assert_eq!(data, projected_out[..n]);
                data
            };

            // Make each expected cursor and byte prefix explicit.
            macro_rules! file {
                ($op:expr, $off:expr, $len:expr, $arg:expr, $data:expr, $value:expr) => {
                    step(k, reference, $op, $off, $len, $arg, $data, $value)
                };
            }
            macro_rules! cursor {
                ($pos:expr) => {
                    file!(OP_SEEK_V1, 0, 0, 1, b"", $pos)
                };
            }

            file!(OP_WRITE_V1, 0, 6, 0, b"abcdef", 6);
            cursor!(6);

            // Empty writes succeed without moving the existing cursor or
            // changing the data. In append mode the backend still observes
            // EOF, even if the current cursor lies on either side of it.
            file!(OP_SEEK_V1, 2, 0, 0, b"", 2);
            file!(OP_WRITE_V1, 0, 0, 0, b"", 0);
            cursor!(2);
            file!(OP_PWRITE_V1, 1, 0, 0, b"", 0);
            cursor!(2);
            assert_eq!(file!(OP_PREAD_V1, 0, 16, 0, b"", 6), b"abcdef");
            if append {
                file!(OP_SEEK_V1, 10, 0, 0, b"", 10);
                file!(OP_WRITE_V1, 0, 0, 0, b"", 0);
                cursor!(10);
                assert_eq!(file!(OP_PREAD_V1, 0, 16, 0, b"", 6), b"abcdef");
            }
            file!(OP_SEEK_V1, 6, 0, 0, b"", 6);
            file!(OP_PWRITE_V1, 2, 2, 0, b"XY", 2);
            cursor!(6);
            let middle = file!(OP_PREAD_V1, 1, 4, 0, b"", 4);
            assert_eq!(middle, if append { b"bcde" } else { b"bXYe" });
            cursor!(6);

            let end = if append { 8 } else { 6 };
            file!(OP_SEEK_V1, (-2i64) as u64, 0, 2, b"", end - 2);
            let tail = file!(OP_READ_V1, 0, 5, 0, b"", 2);
            assert_eq!(tail, if append { b"XY" } else { b"ef" });
            cursor!(end);
            file!(OP_TRUNCATE_V1, 4, 0, 0, b"", 0);
            cursor!(end);
            let first = file!(OP_PREAD_V1, 0, 16, 0, b"", 4);
            assert_eq!(first, if append { b"abcd" } else { b"abXY" });
            cursor!(end);
            assert!(file!(OP_READ_V1, 0, 16, 0, b"", 0).is_empty());
            cursor!(end);

            file!(OP_WRITE_V1, 0, 1, 0, b"!", 1);
            let after = if append { 5 } else { 7 };
            cursor!(after);
            file!(OP_TRUNCATE_V1, 9, 0, 0, b"", 0);
            cursor!(after);
            let expected: &[u8] = if append {
                b"abcd!\0\0\0\0"
            } else {
                b"abXY\0\0!\0\0"
            };
            assert_eq!(file!(OP_PREAD_V1, 0, 16, 0, b"", 9), expected);
            cursor!(after);
            file!(OP_SEEK_V1, 0, 0, 0, b"", 0);
            assert_eq!(file!(OP_READ_V1, 0, 4, 0, b"", 4), &expected[..4]);
            assert_eq!(file!(OP_READ_V1, 0, 16, 0, b"", 5), &expected[4..]);
            cursor!(9);
            file!(OP_SYNC_V1, 0, 0, 0, b"", 0);
            file!(OP_DATASYNC_V1, 0, 0, 0, b"", 0);
            cursor!(9);
            let stat = file!(OP_STAT_V1, 0, 128, 0, b"", 128);
            assert_eq!(u64::from_le_bytes(stat[48..56].try_into().unwrap()), 9);

            // The same directory through separate descriptions and both
            // transports. Use whole records, two per 48-byte output page.
            let mut names = Vec::new();
            let mut cookie = 0i64;
            for expected in [48, 48, 0] {
                let page = step(dk, list_ref, OP_LIST_V1, 0, 48, 0, b"", expected);
                let mut used = 0;
                while used < page.len() {
                    let actual = i64::from_le_bytes(page[used + 8..used + 16].try_into().unwrap());
                    cookie += 1;
                    assert_eq!(actual, cookie);
                    let len =
                        u16::from_le_bytes(page[used + 16..used + 18].try_into().unwrap()) as usize;
                    assert_eq!(len, 24);
                    let name = &page[used + 19..used + len];
                    let end = name.iter().position(|&b| b == 0).unwrap();
                    names.push(name[..end].to_vec());
                    used += len;
                }
            }
            names.sort();
            assert_eq!(
                names,
                [b".".to_vec(), b"..".to_vec(), b"a".to_vec(), b"b".to_vec()]
            );
        }
    }
}

/// The name operations still arrive as a projected request, while an already
/// opened description may be used through the direct ring. Exercise both on
/// the *same* description, not just on equivalent copies of a file. A rename
/// and a later replacement of the old name must not turn the first file's
/// descriptor into the replacement; ordinary writes, reads and positions must
/// keep working after the rename and unlink. Run on the actual temporary and
/// persistent-home dispatchers, using only the existing admitted operations.
#[test]
fn ordinary_name_lifecycle_retains_the_bound_file_on_both_mounts() {
    const FLAGS: u32 = 0o102; // O_CREAT | O_RDWR
    const FILE: &[u8] = b"src/item";
    const MOVED: &[u8] = b"dst/item";

    fn name_result(
        mount: &mut OrdinaryMount,
        op: Op,
        first: &[u8],
        second: &[u8],
        flags: u32,
        offset: u64,
        out: &mut [u8],
    ) -> Result<i64, isize> {
        let mut h = kernel_header(op, 0, flags, offset, first, out.len() as u32);
        h.directory = mount.root();
        let mut body = first.to_vec();
        if !second.is_empty() {
            h.other_directory = mount.root();
            h.second_len = second.len() as u16;
            body.extend_from_slice(second);
        }
        mount.dispatch(h.parse(&body).unwrap(), out)
    }

    fn name_operation(
        mount: &mut OrdinaryMount,
        op: Op,
        first: &[u8],
        second: &[u8],
        flags: u32,
        offset: u64,
        out: &mut [u8],
    ) -> i64 {
        name_result(mount, op, first, second, flags, offset, out).unwrap()
    }

    fn open_record(mount: &mut OrdinaryMount, path: &[u8], flags: u32) -> (u64, u64) {
        let mut inode = [0u8; 8];
        let token = name_operation(mount, Op::Open, path, b"", flags, 0o600, &mut inode);
        (token as u64, u64::from_le_bytes(inode))
    }

    fn fd_operation(
        mount: &mut OrdinaryMount,
        token: u64,
        call: Request,
        input: &[u8],
    ) -> (i64, Vec<u8>) {
        let (h, body) = projected(token, &call, input);
        let mut out = vec![0u8; h.output_limit as usize];
        let result = mount.dispatch(h.parse(&body).unwrap(), &mut out).unwrap();
        if call.op == OP_STAT_V1 {
            // The ordinary projection's completion stamps the owner's ids.
            out[24..28].copy_from_slice(&OWNER.0.to_le_bytes());
            out[28..32].copy_from_slice(&OWNER.1.to_le_bytes());
        }
        if matches!(call.op, OP_READ_V1 | OP_PREAD_V1 | OP_STAT_V1 | OP_LIST_V1) {
            out.truncate(result as usize);
        }
        (result, out)
    }

    fn linked_file(stat: &[u8], inode: u64, links: u32, size: u64) {
        assert_eq!(u64::from_le_bytes(stat[8..16].try_into().unwrap()), inode);
        assert_eq!(u32::from_le_bytes(stat[20..24].try_into().unwrap()), links);
        assert_eq!(u64::from_le_bytes(stat[48..56].try_into().unwrap()), size);
    }

    fn close(mount: &mut OrdinaryMount, token: u64) {
        let h = kernel_header(Op::Close, token, 0, 0, b"", 0);
        assert_eq!(mount.dispatch(h.parse(b"").unwrap(), &mut []), Ok(0));
    }

    fn names(mount: &mut OrdinaryMount, path: &[u8]) -> Vec<Vec<u8>> {
        let token = mount.open(path, 0o40000);
        let mut names = Vec::new();
        // Only three entries can exist in either fixture directory.
        let mut ended = false;
        for _ in 0..4 {
            let (_, page) = fd_operation(
                mount,
                token,
                Request {
                    op: OP_LIST_V1,
                    length: 96,
                    ..Request::default()
                },
                b"",
            );
            if page.is_empty() {
                ended = true;
                break;
            }
            let mut at = 0;
            while at < page.len() {
                let len = u16::from_le_bytes(page[at + 16..at + 18].try_into().unwrap()) as usize;
                assert!(len >= 20 && at + len <= page.len());
                let name = &page[at + 19..at + len];
                let end = name.iter().position(|&b| b == 0).unwrap();
                names.push(name[..end].to_vec());
                at += len;
            }
        }
        assert!(ended);
        close(mount, token);
        names.sort();
        names
    }
    let empty = [b".".to_vec(), b"..".to_vec()];
    let one = [b".".to_vec(), b"..".to_vec(), b"item".to_vec()];

    for home in [false, true] {
        let mut mount = OrdinaryMount::new(home);
        mount.mkdir(b"src");
        mount.mkdir(b"dst");
        let (token, inode) = open_record(&mut mount, FILE, FLAGS);
        assert_ne!(inode, 0);

        let mut direct = Direct::new();
        let mut ring = Ring::new();
        let (local, reference) = direct.bind(WS, token, FLAGS, |_| Ok(ring.info(6))).unwrap();
        let mut sequence = 0;
        let mut call_ring = |mount: &mut OrdinaryMount,
                             op: u64,
                             offset: u64,
                             length: u64,
                             arg: u64,
                             body: &[u8],
                             expected: i64| {
            sequence += 1;
            ring.request(0, sequence, op, reference, offset, length, arg);
            ring.put(0, body);
            assert!(direct.serve(6, 0, (reference, op), |h, input, out| {
                assert_eq!(h.handle, token);
                Some(mount.dispatch(h.parse(input)?, out))
            }));
            assert_eq!(ring.result(0), (sequence, expected), "home={home} op={op}");
            if matches!(op, OP_READ_V1 | OP_PREAD_V1 | OP_STAT_V1) {
                ring.data(0, expected as usize)
            } else {
                Vec::new()
            }
        };
        let seek_current = Request {
            op: OP_SEEK_V1,
            arg: 1,
            ..Request::default()
        };
        let read_at = Request {
            op: OP_PREAD_V1,
            length: 32,
            ..Request::default()
        };
        let stat_request = Request {
            op: OP_STAT_V1,
            length: 128,
            ..Request::default()
        };

        call_ring(&mut mount, OP_WRITE_V1, 0, 4, 0, b"abcd", 4);
        assert_eq!(fd_operation(&mut mount, token, seek_current, b"").0, 4);
        assert_eq!(
            fd_operation(&mut mount, token, read_at, b""),
            (4, b"abcd".to_vec())
        );
        let stat = call_ring(&mut mount, OP_STAT_V1, 0, 128, 0, b"", 128);
        linked_file(&stat, inode, 1, 4);
        assert_eq!(stat, fd_operation(&mut mount, token, stat_request, b"").1);
        assert_eq!(names(&mut mount, b"src"), one);
        assert_eq!(names(&mut mount, b"dst"), empty);

        // Both are normal rename requests for the existing file's same name.
        // With NOREPLACE a present destination is EEXIST; without it the
        // ordinary self-rename is a successful no-op.
        assert_eq!(
            name_result(&mut mount, Op::Rename, FILE, FILE, 1, 0, &mut []),
            Err(-abi::errno::EEXIST),
            "home={home}"
        );
        assert_eq!(
            name_operation(&mut mount, Op::Rename, FILE, FILE, 0, 0, &mut []),
            0
        );
        assert_eq!(names(&mut mount, b"src"), one);
        assert_eq!(fd_operation(&mut mount, token, read_at, b"").1, b"abcd");

        assert_eq!(
            name_operation(&mut mount, Op::Rename, FILE, MOVED, 0, 0, &mut []),
            0
        );
        let (renamed, renamed_inode) = open_record(&mut mount, MOVED, O_RDONLY);
        assert_eq!(renamed_inode, inode);
        let mut by_name = [0u8; 128];
        assert_eq!(
            name_operation(&mut mount, Op::StatAt, MOVED, b"", 0, 0, &mut by_name),
            128
        );
        linked_file(&by_name, inode, 1, 4);
        assert_eq!(names(&mut mount, b"src"), empty);
        assert_eq!(names(&mut mount, b"dst"), one);

        // The open file still has the old cursor. An independent open by its
        // new name sees the same update, and a positional read does not move
        // either cursor.
        call_ring(&mut mount, OP_WRITE_V1, 0, 2, 0, b"ef", 2);
        let content = call_ring(&mut mount, OP_PREAD_V1, 0, 32, 0, b"", 6);
        assert_eq!(content, b"abcdef");
        assert_eq!(fd_operation(&mut mount, renamed, read_at, b"").1, content);
        assert_eq!(fd_operation(&mut mount, renamed, seek_current, b"").0, 0);
        assert_eq!(fd_operation(&mut mount, token, seek_current, b"").0, 6);

        let (replacement, replacement_inode) = open_record(&mut mount, FILE, FLAGS);
        assert_ne!(replacement_inode, inode);
        assert_eq!(
            fd_operation(
                &mut mount,
                replacement,
                Request {
                    op: OP_WRITE_V1,
                    length: 3,
                    ..Request::default()
                },
                b"new"
            )
            .0,
            3
        );
        assert_eq!(
            name_operation(&mut mount, Op::Unlink, MOVED, b"", 0, 0, &mut []),
            0
        );
        assert_eq!(names(&mut mount, b"src"), one);
        assert_eq!(names(&mut mount, b"dst"), empty);
        // Linux permits I/O on a still-open unlinked ordinary file.
        let unlinked = call_ring(&mut mount, OP_STAT_V1, 0, 128, 0, b"", 128);
        linked_file(&unlinked, inode, 0, 6);
        assert_eq!(
            unlinked,
            fd_operation(&mut mount, token, stat_request, b"").1
        );
        assert_eq!(
            call_ring(&mut mount, OP_PREAD_V1, 0, 32, 0, b"", 6),
            b"abcdef"
        );
        assert_eq!(fd_operation(&mut mount, renamed, read_at, b"").1, b"abcdef");
        assert_eq!(
            fd_operation(&mut mount, replacement, read_at, b"").1,
            b"new"
        );

        // Ordinary sequential reads must also consume the retained contents
        // at the shared cursor, even though the pathname is no longer linked.
        call_ring(&mut mount, OP_SEEK_V1, 0, 0, 0, b"", 0);
        let read = Request {
            op: OP_READ_V1,
            length: 2,
            ..Request::default()
        };
        assert_eq!(
            fd_operation(&mut mount, token, read, b""),
            (2, b"ab".to_vec())
        );
        assert_eq!(call_ring(&mut mount, OP_READ_V1, 0, 8, 0, b"", 4), b"cdef");
        assert_eq!(fd_operation(&mut mount, token, seek_current, b"").0, 6);
        assert!(call_ring(&mut mount, OP_READ_V1, 0, 8, 0, b"", 0).is_empty());
        assert_eq!(fd_operation(&mut mount, token, seek_current, b"").0, 6);
        assert_eq!(fd_operation(&mut mount, renamed, seek_current, b"").0, 0);

        call_ring(&mut mount, OP_SYNC_V1, 0, 0, 0, b"", 0);

        // Close normally and report retirement through the existing lifecycle.
        close(&mut mount, renamed);
        close(&mut mount, token);
        direct.unbind(local, reference);
        direct.retired(token);
        close(&mut mount, replacement);
        let (reopened, reopened_inode) = open_record(&mut mount, FILE, O_RDONLY);
        assert_eq!(reopened_inode, replacement_inode);
        assert_eq!(fd_operation(&mut mount, reopened, read_at, b"").1, b"new");
        close(&mut mount, reopened);
        assert_eq!(
            name_operation(&mut mount, Op::Unlink, FILE, b"", 0, 0, &mut []),
            0
        );
        assert_eq!(names(&mut mount, b"src"), empty);

        // Ordinary atomic-save pattern: both draft and published file are
        // already open. Replacing the published name keeps the old reader's
        // bytes, while the new name and draft description share the draft.
        let (draft, draft_inode) = open_record(&mut mount, FILE, FLAGS);
        let (published, published_inode) = open_record(&mut mount, MOVED, FLAGS);
        assert_ne!(draft_inode, published_inode);
        for (handle, bytes) in [(draft, &b"draft"[..]), (published, &b"old"[..])] {
            assert_eq!(
                fd_operation(
                    &mut mount,
                    handle,
                    Request {
                        op: OP_WRITE_V1,
                        length: bytes.len() as u64,
                        ..Request::default()
                    },
                    bytes
                )
                .0,
                bytes.len() as i64
            );
        }
        assert_eq!(
            name_result(&mut mount, Op::Rename, FILE, MOVED, 1, 0, &mut []),
            Err(-abi::errno::EEXIST)
        );
        assert_eq!(fd_operation(&mut mount, draft, read_at, b"").1, b"draft");
        assert_eq!(fd_operation(&mut mount, published, read_at, b"").1, b"old");
        assert_eq!(
            name_operation(&mut mount, Op::Rename, FILE, MOVED, 0, 0, &mut []),
            0
        );
        let (saved, saved_inode) = open_record(&mut mount, MOVED, O_RDONLY);
        assert_eq!(saved_inode, draft_inode);
        assert_eq!(fd_operation(&mut mount, saved, read_at, b"").1, b"draft");
        assert_eq!(fd_operation(&mut mount, draft, read_at, b"").1, b"draft");
        assert_eq!(fd_operation(&mut mount, published, read_at, b"").1, b"old");
        assert_eq!(names(&mut mount, b"src"), empty);
        assert_eq!(names(&mut mount, b"dst"), one);
        close(&mut mount, published);
        close(&mut mount, draft);
        close(&mut mount, saved);
        assert_eq!(
            name_operation(&mut mount, Op::Unlink, MOVED, b"", 0, 0, &mut []),
            0
        );
        assert_eq!(names(&mut mount, b"dst"), empty);

        // Two ordinary hard-link names can identify the same regular file.
        // An unflagged rename is a no-op; NOREPLACE still reports an existing
        // destination. Neither operation changes the links or open contents.
        let (linked, linked_inode) = open_record(&mut mount, FILE, FLAGS);
        assert_eq!(
            fd_operation(
                &mut mount,
                linked,
                Request {
                    op: OP_WRITE_V1,
                    length: 4,
                    ..Request::default()
                },
                b"link"
            )
            .0,
            4
        );
        assert_eq!(
            name_operation(&mut mount, Op::Link, FILE, MOVED, 0, 0, &mut []),
            0
        );
        let (alias, alias_inode) = open_record(&mut mount, MOVED, O_RDONLY);
        assert_eq!(alias_inode, linked_inode);
        assert_eq!(
            name_operation(&mut mount, Op::Rename, FILE, MOVED, 0, 0, &mut []),
            0
        );
        assert_eq!(
            name_result(&mut mount, Op::Rename, FILE, MOVED, 1, 0, &mut []),
            Err(-abi::errno::EEXIST),
            "home={home}"
        );
        assert_eq!(names(&mut mount, b"src"), one);
        assert_eq!(names(&mut mount, b"dst"), one);
        linked_file(
            &fd_operation(&mut mount, linked, stat_request, b"").1,
            linked_inode,
            2,
            4,
        );
        assert_eq!(fd_operation(&mut mount, alias, read_at, b"").1, b"link");

        // Removing each name changes only the ordinary link count. An open
        // description continues to refer to the same file until closed.
        assert_eq!(
            name_operation(&mut mount, Op::Unlink, FILE, b"", 0, 0, &mut []),
            0
        );
        linked_file(
            &fd_operation(&mut mount, linked, stat_request, b"").1,
            linked_inode,
            1,
            4,
        );
        assert_eq!(names(&mut mount, b"src"), empty);
        assert_eq!(names(&mut mount, b"dst"), one);
        assert_eq!(
            name_operation(&mut mount, Op::Unlink, MOVED, b"", 0, 0, &mut []),
            0
        );
        linked_file(
            &fd_operation(&mut mount, alias, stat_request, b"").1,
            linked_inode,
            0,
            4,
        );
        assert_eq!(fd_operation(&mut mount, linked, read_at, b"").1, b"link");
        assert_eq!(fd_operation(&mut mount, alias, read_at, b"").1, b"link");
        let (fresh, fresh_inode) = open_record(&mut mount, FILE, FLAGS);
        assert_ne!(fresh_inode, linked_inode);
        assert_eq!(fd_operation(&mut mount, fresh, read_at, b"").1, b"");
        assert_eq!(fd_operation(&mut mount, linked, read_at, b"").1, b"link");
        close(&mut mount, alias);
        close(&mut mount, linked);
        close(&mut mount, fresh);
        assert_eq!(
            name_operation(&mut mount, Op::Unlink, FILE, b"", 0, 0, &mut []),
            0
        );
        assert_eq!(names(&mut mount, b"src"), empty);
        assert_eq!(names(&mut mount, b"dst"), empty);
    }
}

/// A mounted backend with a sparse representation can report the logical
/// data and hole positions of the already open ordinary file. Its name may
/// change or disappear without changing the retained description's bytes.
#[test]
fn ordinary_home_sparse_file_seek_follows_logical_extents_after_unlink() {
    let page = kagiroi_vfs::volume::PAGE as u64;
    let length = 4 * page + 13;
    let mut mount = OrdinaryMount::new(true);
    let token = mount.open(b"sparse", 0o102);

    fn fd(
        mount: &mut OrdinaryMount,
        token: u64,
        request: Request,
        input: &[u8],
        output: &mut [u8],
    ) -> Result<i64, isize> {
        let (header, body) = projected(token, &request, input);
        assert_eq!(header.output_limit as usize, output.len());
        mount.dispatch(header.parse(&body).unwrap(), output)
    }

    fn seek(mount: &mut OrdinaryMount, token: u64, offset: u64, whence: u64) -> Result<i64, isize> {
        fd(
            mount,
            token,
            Request {
                op: OP_SEEK_V1,
                offset,
                arg: whence,
                ..Request::default()
            },
            b"",
            &mut [],
        )
    }

    assert_eq!(
        fd(
            &mut mount,
            token,
            Request {
                op: OP_TRUNCATE_V1,
                offset: length,
                ..Request::default()
            },
            b"",
            &mut []
        ),
        Ok(0)
    );
    assert_eq!(
        fd(
            &mut mount,
            token,
            Request {
                op: OP_PWRITE_V1,
                offset: 2 * page + 5,
                length: 3,
                ..Request::default()
            },
            b"abc",
            &mut []
        ),
        Ok(3)
    );
    assert_eq!(seek(&mut mount, token, 0, 1), Ok(0));
    assert_eq!(seek(&mut mount, token, 1, 3), Ok((2 * page) as i64));
    assert_eq!(seek(&mut mount, token, 1, 4), Ok(1));
    assert_eq!(
        seek(&mut mount, token, 2 * page + 5, 3),
        Ok((2 * page + 5) as i64)
    );
    assert_eq!(seek(&mut mount, token, 2 * page, 4), Ok((3 * page) as i64));
    assert_eq!(
        seek(&mut mount, token, 3 * page, 3),
        Err(-abi::errno::ENXIO)
    );
    assert_eq!(seek(&mut mount, token, 0, 1), Ok((3 * page) as i64));
    assert_eq!(
        seek(&mut mount, token, length - 1, 4),
        Ok((length - 1) as i64)
    );

    let mut rename = kernel_header(Op::Rename, 0, 0, 0, b"sparse", 0);
    rename.directory = mount.root();
    rename.other_directory = mount.root();
    rename.second_len = b"moved".len() as u16;
    assert_eq!(
        mount.dispatch(rename.parse(b"sparsemoved").unwrap(), &mut []),
        Ok(0)
    );
    let mut unlink = kernel_header(Op::Unlink, 0, 0, 0, b"moved", 0);
    unlink.directory = mount.root();
    assert_eq!(
        mount.dispatch(unlink.parse(b"moved").unwrap(), &mut []),
        Ok(0)
    );
    assert_eq!(seek(&mut mount, token, 1, 3), Ok((2 * page) as i64));
    let mut bytes = [0u8; 8];
    assert_eq!(
        fd(
            &mut mount,
            token,
            Request {
                op: OP_PREAD_V1,
                offset: 2 * page + 4,
                length: bytes.len() as u64,
                ..Request::default()
            },
            b"",
            &mut bytes
        ),
        Ok(8)
    );
    assert_eq!(&bytes, b"\0abc\0\0\0\0");
    assert_eq!(seek(&mut mount, token, 0, 1), Ok((2 * page) as i64));
    let close = kernel_header(Op::Close, token, 0, 0, b"", 0);
    assert_eq!(mount.dispatch(close.parse(b"").unwrap(), &mut []), Ok(0));
}

/// The normal lseek(fd, 0, SEEK_SET) used by rewinddir operates on the
/// already-open directory's list position. Both name mounts support List
/// through the same projected/direct descriptor, so a caller must be able
/// to restart a complete enumeration without closing and reopening it.
#[test]
fn ordinary_directory_can_rewind_and_list_again_on_both_routes() {
    const DIRECTORY: u32 = 0o40000;
    for home in [false, true] {
        let mut mount = OrdinaryMount::new(home);
        mount.mkdir(b"d");
        let file = mount.open(b"d/one", 0o102);
        let h = kernel_header(Op::Close, file, 0, 0, b"", 0);
        assert_eq!(mount.dispatch(h.parse(b"").unwrap(), &mut []), Ok(0));
        let token = mount.open(b"d", DIRECTORY);
        let mut direct = Direct::new();
        let mut ring = Ring::new();
        let (local, reference) = direct
            .bind(WS, token, DIRECTORY, |_| Ok(ring.info(6)))
            .unwrap();
        let mut seq = 0;

        fn list(mount: &mut OrdinaryMount, token: u64, out: &mut [u8]) -> i64 {
            let h = kernel_header(Op::List, token, 0, 0, b"", out.len() as u32);
            mount.dispatch(h.parse(b"").unwrap(), out).unwrap()
        }

        fn names(mut rows: &[u8]) -> Vec<Vec<u8>> {
            let mut names = Vec::new();
            let mut cookie = 0;
            while !rows.is_empty() {
                let len = u16::from_le_bytes(rows[16..18].try_into().unwrap()) as usize;
                cookie += 1;
                assert_eq!(u64::from_le_bytes(rows[8..16].try_into().unwrap()), cookie);
                let name = &rows[19..len];
                let end = name.iter().position(|&b| b == 0).unwrap();
                names.push(name[..end].to_vec());
                rows = &rows[len..];
            }
            names.sort();
            names
        }

        let mut initial = [0; 72];
        assert_eq!(list(&mut mount, token, &mut initial[..48]), 48);
        assert_eq!(list(&mut mount, token, &mut initial[48..]), 24);
        assert_eq!(list(&mut mount, token, &mut [0; 24]), 0);
        assert_eq!(
            names(&initial),
            [b".".to_vec(), b"..".to_vec(), b"one".to_vec()]
        );

        // Rewind by the original projected lseek operation. The direct
        // listing is now the very same directory from its first entry.
        let seek = kernel_header(Op::Seek, token, 0, 0, b"", 0);
        assert_eq!(
            mount.dispatch(seek.parse(b"").unwrap(), &mut []),
            Ok(0),
            "ordinary directory rewind home={home}"
        );
        seq += 1;
        ring.request(0, seq, OP_LIST_V1, reference, 0, 72, 0);
        assert!(
            direct.serve(6, 0, (reference, OP_LIST_V1), |h, input, out| {
                Some(mount.dispatch(h.parse(input)?, out))
            })
        );
        assert_eq!(ring.result(0), (seq, 72));
        assert_eq!(ring.data(0, 72), initial);
        assert_eq!(list(&mut mount, token, &mut [0; 24]), 0);

        // A normal newly-created file becomes visible after the next rewind
        // of this same descriptor, now via the direct request.
        let added = mount.open(b"d/two", 0o102);
        let close = kernel_header(Op::Close, added, 0, 0, b"", 0);
        assert_eq!(mount.dispatch(close.parse(b"").unwrap(), &mut []), Ok(0));
        seq += 1;
        ring.request(0, seq, OP_SEEK_V1, reference, 0, 0, 0);
        assert!(
            direct.serve(6, 0, (reference, OP_SEEK_V1), |h, input, out| {
                Some(mount.dispatch(h.parse(input)?, out))
            })
        );
        assert_eq!(ring.result(0), (seq, 0));
        let mut refreshed = [0; 96];
        assert_eq!(list(&mut mount, token, &mut refreshed), 96);
        assert_eq!(
            names(&refreshed),
            [
                b".".to_vec(),
                b"..".to_vec(),
                b"one".to_vec(),
                b"two".to_vec()
            ]
        );
        assert_eq!(list(&mut mount, token, &mut [0; 24]), 0);
        direct.unbind(local, reference);
        direct.retired(token);
        let close = kernel_header(Op::Close, token, 0, 0, b"", 0);
        assert_eq!(mount.dispatch(close.parse(b"").unwrap(), &mut []), Ok(0));
    }
}

/// The cookies emitted by a normal getdents64 stream belong to the already
/// open directory. Remember a position, read onwards, then resume at that
/// same cookie using the two existing transports. The unchanged directory
/// must return exactly the same trailing records, not restart at the
/// beginning or skip an entry.
#[test]
fn ordinary_directory_can_tell_and_resume_a_returned_cookie_on_both_routes() {
    const DIRECTORY: u32 = 0o40000;
    for home in [false, true] {
        let mut mount = OrdinaryMount::new(home);
        mount.mkdir(b"d");
        for name in [b"d/one", b"d/two", b"d/tri"] {
            let file = mount.open(name, 0o102);
            let close = kernel_header(Op::Close, file, 0, 0, b"", 0);
            assert_eq!(mount.dispatch(close.parse(b"").unwrap(), &mut []), Ok(0));
        }
        let token = mount.open(b"d", DIRECTORY);
        let project = |mount: &mut OrdinaryMount, op: Op, arg: u32, offset: u64, out: &mut [u8]| {
            let h = kernel_header(op, token, arg, offset, b"", out.len() as u32);
            mount.dispatch(h.parse(b"").unwrap(), out)
        };
        let mut initial = [0u8; 72];
        assert_eq!(project(&mut mount, Op::List, 0, 0, &mut initial), Ok(72));
        let cookie = u64::from_le_bytes(initial[56..64].try_into().unwrap());
        let earlier = u64::from_le_bytes(initial[32..40].try_into().unwrap());
        assert_eq!((earlier, cookie), (2, 3));
        assert_eq!(
            project(&mut mount, Op::Seek, 1, 0, &mut []),
            Ok(cookie as i64),
            "ordinary directory tell home={home}"
        );
        let mut tail = [0u8; 48];
        assert_eq!(project(&mut mount, Op::List, 0, 0, &mut tail), Ok(48));
        assert_eq!(project(&mut mount, Op::List, 0, 0, &mut [0; 24]), Ok(0));

        let mut direct = Direct::new();
        let mut ring = Ring::new();
        let (local, reference) = direct
            .bind(WS, token, DIRECTORY, |_| Ok(ring.info(6)))
            .unwrap();
        let mut seq = 0;
        let mut step =
            |mount: &mut OrdinaryMount, op: u64, offset: u64, arg: u64, len: u64, expected: i64| {
                seq += 1;
                ring.request(0, seq, op, reference, offset, len, arg);
                assert!(direct.serve(6, 0, (reference, op), |h, input, out| {
                    Some(mount.dispatch(h.parse(input)?, out))
                }));
                assert_eq!(ring.result(0), (seq, expected), "home={home} op={op}");
                if op == OP_LIST_V1 {
                    ring.data(0, expected as usize)
                } else {
                    Vec::new()
                }
            };
        let end = u64::from_le_bytes(tail[32..40].try_into().unwrap()) as i64;
        assert_eq!(end, 5);
        step(&mut mount, OP_SEEK_V1, 0, 1, 0, end);
        step(&mut mount, OP_SEEK_V1, cookie, 0, 0, cookie as i64);
        let mut repeated = [0u8; 48];
        assert_eq!(project(&mut mount, Op::List, 0, 0, &mut repeated), Ok(48));
        assert_eq!(repeated, tail);
        assert_eq!(project(&mut mount, Op::Seek, 1, 0, &mut []), Ok(end));

        assert_eq!(
            project(&mut mount, Op::Seek, 0, earlier, &mut []),
            Ok(earlier as i64)
        );
        let expected = [initial[48..].as_ref(), tail.as_slice()].concat();
        assert_eq!(step(&mut mount, OP_LIST_V1, 0, 0, 72, 72), expected);
        step(&mut mount, OP_SEEK_V1, 0, 1, 0, end);
        assert!(step(&mut mount, OP_LIST_V1, 0, 0, 24, 0).is_empty());

        direct.unbind(local, reference);
        direct.retired(token);
        assert_eq!(project(&mut mount, Op::Close, 0, 0, &mut []), Ok(0));
    }
}

/// Stage 5c-1: the route generation goes to the windows of live connections
/// only. A revocation the Kernel reported is forgotten first (its window is
/// unmapped from the server then), and a later event of the same batch
/// revokes nothing twice.
#[test]
fn a_reported_revocation_is_forgotten_before_any_window_is_written() {
    let mut direct = Direct::new();
    let (mut a, mut b) = (Ring::new(), Ring::new());
    direct.bind_workspace(WS);
    assert!(direct.learn_connection(&a.info(4)));
    assert!(direct.learn_connection(&b.info(5)));
    let revoked = EventV1 {
        kind: EVENT_REVOKED_V1,
        connection: 4,
        ..EventV1::default()
    };
    direct.forget_revoked(&[revoked]);
    assert!(!direct.knows(4) && direct.knows(5));
    assert_eq!(direct.counters.revoked, 1);
    // The window of connection 4 stands for unmapped pages: nothing writes it.
    a.0.fill(0xdead);
    direct.publish_routes(7);
    assert!(a.0.iter().all(|word| *word == 0xdead));
    assert_eq!(b.0[abi::compat_connection::WORD_ROUTES_V1], 7);
    direct.events(&[revoked], untouched, no_adoption, no_adopt_call, |_, _| {});
    assert_eq!(direct.counters.revoked, 1);
    assert_eq!(direct.stamp_of(5).map(|(w, _)| w), Some(WS));
}
