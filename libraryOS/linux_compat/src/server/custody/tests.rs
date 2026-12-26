use super::*;
use crate::server::private_workspace::mount::WorkspaceMount;
use abi::linux_workspace::{VERSION, WorkspaceRequestHeader};
use alloc::vec;

const SCOPE: WorkspaceIdentity = WorkspaceIdentity {
    root_pid: 4103,
    fs_namespace: 7,
    generation: 9,
};
const A: Subject = 4103;
const B: Subject = 4104;
const C: Subject = 4105;
const O_RDONLY: u32 = 0;
const O_WRONLY: u32 = 1;
const O_RDWR: u32 = 2;
const O_CREAT: u32 = 0o100;

#[derive(Clone, Copy)]
struct Frame<'a> {
    op: Op,
    handle: u64,
    directory: u64,
    other_directory: u64,
    first: &'a [u8],
    second: &'a [u8],
    input: &'a [u8],
    flags: u32,
    offset: u64,
    out: usize,
}

impl Default for Frame<'_> {
    fn default() -> Self {
        Self {
            op: Op::Close,
            handle: 0,
            directory: 0,
            other_directory: 0,
            first: b"",
            second: b"",
            input: b"",
            flags: 0,
            offset: 0,
            out: 0,
        }
    }
}

impl Frame<'_> {
    fn header(&self, subject: Subject) -> WorkspaceRequestHeader {
        WorkspaceRequestHeader {
            version: VERSION,
            operation: self.op as u16,
            subject_pid: subject,
            workspace: SCOPE,
            request_id: 1,
            handle: self.handle,
            offset: self.offset,
            flags: self.flags,
            first_len: self.first.len() as u16,
            second_len: self.second.len() as u16,
            input_len: self.input.len() as u32,
            output_limit: self.out as u32,
            directory: self.directory,
            other_directory: self.other_directory,
        }
    }

    fn payload(&self) -> Vec<u8> {
        [self.first, self.second, self.input].concat()
    }
}

struct Parents;
impl Kinship for Parents {
    fn creator_of(&self, subject: Subject) -> Option<Subject> {
        // B was forked by A; C has no relation to either.
        (subject == B).then_some(A)
    }
}

/// Stage 5a's server in miniature. The existing openat path (the Kernel
/// checks the subject's workspace and namespace) registers the opened
/// description on the opener's connection. Every later request arrives on a
/// connection and carries only references; the server translates them with
/// the connection they arrived on, then runs the mount.
struct Server {
    mount: WorkspaceMount,
    custody: Custody,
}

impl Server {
    fn new() -> Self {
        let mut custody = Custody::new();
        custody.bind(Some(SCOPE));
        Self {
            mount: WorkspaceMount::new(SCOPE, 64, 1 << 20, 64).unwrap(),
            custody,
        }
    }

    fn connect(&mut self, subject: Subject) -> ConnectionId {
        self.custody.open_connection(subject).unwrap()
    }

    fn open(&mut self, subject: Subject, path: &[u8], flags: u32) -> Result<u64, isize> {
        let frame = Frame {
            op: Op::Open,
            first: path,
            flags,
            offset: 0o600,
            out: 8,
            ..Default::default()
        };
        let header = frame.header(subject);
        let payload = frame.payload();
        let request = header.parse(&payload).ok_or(-EINVAL)?;
        let token = self.mount.dispatch(request, &mut [0; 8])? as u64;
        let connection = self.custody.connection_of(subject).ok_or(-EBADF)?;
        self.custody
            .register(connection, token, Rights::of_open_flags(flags))
            .inspect_err(|_| {
                self.mount.release(token).unwrap();
            })
            .map_err(Refusal::errno)
    }

    fn call(
        &mut self,
        connection: ConnectionId,
        frame: Frame<'_>,
    ) -> Result<(i64, Vec<u8>), isize> {
        let subject = self
            .custody
            .connections
            .get(connection)
            .map_or(C, |c| c.peer);
        let header = frame.header(subject);
        let payload = frame.payload();
        let request = header.parse(&payload).ok_or(-EINVAL)?;
        let translated = self
            .custody
            .translate(connection, &request)
            .map_err(Refusal::errno)?;
        let request = translated.parse(&payload).ok_or(-EINVAL)?;
        let mut out = vec![0; frame.out];
        let value = self.mount.dispatch(request, &mut out)?;
        Ok((value, out))
    }

    /// The first stage 5a request: a reference, a position and a length.
    fn pread(
        &mut self,
        connection: ConnectionId,
        reference: u64,
        offset: u64,
        len: usize,
    ) -> Result<Vec<u8>, isize> {
        let (value, mut out) = self.call(
            connection,
            Frame {
                op: Op::Read,
                handle: reference,
                flags: 1,
                offset,
                out: len,
                ..Default::default()
            },
        )?;
        out.truncate(value as usize);
        Ok(out)
    }

    fn read(
        &mut self,
        connection: ConnectionId,
        reference: u64,
        len: usize,
    ) -> Result<Vec<u8>, isize> {
        let (value, mut out) = self.call(
            connection,
            Frame {
                op: Op::Read,
                handle: reference,
                out: len,
                ..Default::default()
            },
        )?;
        out.truncate(value as usize);
        Ok(out)
    }

    fn write(
        &mut self,
        connection: ConnectionId,
        reference: u64,
        bytes: &[u8],
    ) -> Result<i64, isize> {
        self.call(
            connection,
            Frame {
                op: Op::Write,
                handle: reference,
                input: bytes,
                ..Default::default()
            },
        )
        .map(|(value, _)| value)
    }

    fn close(&mut self, connection: ConnectionId, reference: u64) -> Result<(), isize> {
        if let Released::Last(token) = self
            .custody
            .release(connection, reference)
            .map_err(Refusal::errno)?
        {
            self.mount.release(token)?;
        }
        Ok(())
    }

    fn exit(&mut self, subject: Subject) {
        for token in self.custody.forget(subject) {
            self.mount.release(token).unwrap();
        }
    }

    /// The bytes of `path`, read by the mount alone.
    fn contents(&mut self, path: &[u8]) -> Vec<u8> {
        let frame = Frame {
            op: Op::Open,
            first: path,
            ..Default::default()
        };
        let header = frame.header(A);
        let payload = frame.payload();
        let token = self
            .mount
            .dispatch(header.parse(&payload).unwrap(), &mut [])
            .unwrap() as u64;
        let read = Frame {
            op: Op::Read,
            handle: token,
            flags: 1,
            out: 64,
            ..Default::default()
        };
        let mut out = vec![0; 64];
        let header = read.header(A);
        let n = self
            .mount
            .dispatch(header.parse(b"").unwrap(), &mut out)
            .unwrap();
        self.mount.release(token).unwrap();
        out.truncate(n as usize);
        out
    }
}

/// A file opened by A, holding `secret`.
fn with_secret() -> (Server, ConnectionId, u64) {
    let mut server = Server::new();
    let a = server.connect(A);
    let reference = server.open(A, b"f", O_RDWR | O_CREAT).unwrap();
    assert_eq!(server.write(a, reference, b"secret"), Ok(6));
    (server, a, reference)
}

// ---- refusals every later stage must keep ----------------------------------

#[test]
fn a_reference_issued_on_another_connection_is_refused() {
    let (mut server, a, reference) = with_secret();
    let b = server.connect(B);
    assert_eq!(server.pread(a, reference, 0, 6), Ok(b"secret".to_vec()));
    // The same number arriving on B's connection names nothing B was given.
    assert_eq!(server.pread(b, reference, 0, 6), Err(-EBADF));
    assert_eq!(server.write(b, reference, b"stolen"), Err(-EBADF));
    assert_eq!(
        server.custody.resolve(b, reference, Rights::READ),
        Err(Refusal::ForeignReference)
    );
    // Nor as a directory, a copy destination or a stat handle.
    let mine = server.open(B, b"g", O_RDWR | O_CREAT).unwrap();
    for frame in [
        Frame {
            op: Op::StatAt,
            directory: reference,
            first: b"x",
            out: 128,
            ..Default::default()
        },
        Frame {
            op: Op::CopyRange,
            handle: mine,
            offset: reference,
            flags: 6,
            ..Default::default()
        },
        Frame {
            op: Op::Stat,
            handle: reference,
            out: 128,
            ..Default::default()
        },
    ] {
        assert_eq!(server.call(b, frame).map(|_| ()), Err(-EBADF));
    }
    assert_eq!(server.contents(b"f"), b"secret");
    // A forged number is refused the same way on every connection.
    for forged in [mine + 1000, 0x7fff_ffff, u64::MAX >> 2] {
        assert_eq!(server.pread(b, forged, 0, 1), Err(-EBADF));
        assert_eq!(server.pread(a, forged, 0, 1), Err(-EBADF));
    }
}

#[test]
fn references_of_an_ended_connection_are_refused() {
    let (mut server, a, reference) = with_secret();
    let opened = server.mount.open_descriptions();
    server.exit(A);
    // The connection is gone; its number cannot carry a request.
    assert_eq!(server.pread(a, reference, 0, 6), Err(-EBADF));
    assert_eq!(
        server.custody.resolve(a, reference, Rights::NONE),
        Err(Refusal::UnknownConnection)
    );
    // Its last reference closed the description in the mount.
    assert_eq!(server.mount.open_descriptions(), opened - 1);
    // A new connection for the same subject starts with nothing.
    let again = server.connect(A);
    assert_ne!(again, a);
    assert_eq!(server.pread(again, reference, 0, 6), Err(-EBADF));
    assert_eq!(
        server.custody.resolve(again, reference, Rights::NONE),
        Err(Refusal::UnknownReference)
    );
    // A closed reference of a live connection is refused too.
    let fresh = server.open(A, b"f", O_RDONLY).unwrap();
    server.close(again, fresh).unwrap();
    assert_eq!(server.pread(again, fresh, 0, 6), Err(-EBADF));
    assert_eq!(server.close(again, fresh), Err(-EBADF));
}

#[test]
fn a_reference_without_write_rights_cannot_change_the_file() {
    let (mut server, a, _) = with_secret();
    let read_only = server.open(A, b"f", O_RDONLY).unwrap();
    assert_eq!(server.pread(a, read_only, 0, 6), Ok(b"secret".to_vec()));
    assert_eq!(server.write(a, read_only, b"XXXXXX"), Err(-EBADF));
    for frame in [
        Frame {
            op: Op::Truncate,
            handle: read_only,
            ..Default::default()
        },
        Frame {
            op: Op::MapShared,
            handle: read_only,
            flags: 3,
            input: &4096u64.to_le_bytes(),
            ..Default::default()
        },
        Frame {
            op: Op::PunchHole,
            handle: read_only,
            flags: 4,
            ..Default::default()
        },
    ] {
        assert_eq!(server.call(a, frame).map(|_| ()), Err(-EBADF));
    }
    let writer = server.open(A, b"g", O_RDWR | O_CREAT).unwrap();
    let copy_into_read_only = Frame {
        op: Op::CopyRange,
        handle: writer,
        offset: read_only,
        flags: 6,
        ..Default::default()
    };
    assert_eq!(server.call(a, copy_into_read_only).map(|_| ()), Err(-EBADF));
    assert_eq!(
        server.custody.resolve(a, read_only, Rights::WRITE),
        Err(Refusal::Access)
    );
    // A write-only reference cannot read either.
    let write_only = server.open(A, b"f", O_WRONLY).unwrap();
    assert_eq!(server.pread(a, write_only, 0, 6), Err(-EBADF));
    // Registration cannot widen the description's own access mode.
    let token = server.custody.resolve(a, read_only, Rights::NONE).unwrap();
    assert_eq!(
        server.custody.register(a, token, Rights::READ_WRITE),
        Err(Refusal::Access)
    );
    assert_eq!(server.contents(b"f"), b"secret");
}

// ---- tickets: moving references to another connection ---------------------

#[test]
fn a_fork_ticket_gives_the_child_its_own_references_sharing_the_position() {
    let (mut server, a, reference) = with_secret();
    let ticket = server
        .custody
        .issue(a, &[reference], Redeemer::ChildOf(A))
        .unwrap();
    let b = server.connect(B);
    let c = server.connect(C);
    // Neither an unrelated connection nor the parent itself may redeem it.
    assert_eq!(
        server.custody.redeem(c, ticket, &Parents),
        Err(Refusal::NotRedeemer)
    );
    assert_eq!(
        server.custody.redeem(a, ticket, &Parents),
        Err(Refusal::NotRedeemer)
    );
    let inherited = server.custody.redeem(b, ticket, &Parents).unwrap();
    assert_eq!(inherited.len(), 1);
    assert_ne!(inherited[0], reference);
    assert_eq!(
        server.custody.redeem(b, ticket, &Parents),
        Err(Refusal::UnknownTicket)
    );
    // One open description: the parent's read moves the child's position.
    let seek = Frame {
        op: Op::Seek,
        handle: reference,
        ..Default::default()
    };
    server.call(a, seek).unwrap();
    assert_eq!(server.read(a, reference, 2), Ok(b"se".to_vec()));
    assert_eq!(server.read(b, inherited[0], 2), Ok(b"cr".to_vec()));
    // Each side's reference is still its own.
    assert_eq!(server.pread(a, inherited[0], 0, 1), Err(-EBADF));
    assert_eq!(server.pread(b, reference, 0, 1), Err(-EBADF));
    // The description closes only when both have let go.
    let opened = server.mount.open_descriptions();
    server.close(a, reference).unwrap();
    assert_eq!(server.mount.open_descriptions(), opened);
    server.exit(B);
    assert_eq!(server.mount.open_descriptions(), opened - 1);
}

#[test]
fn tickets_keep_rights_and_refuse_foreign_or_unknown_references() {
    let (mut server, a, _) = with_secret();
    let read_only = server.open(A, b"f", O_RDONLY).unwrap();
    let b = server.connect(B);
    let theirs = server.open(B, b"h", O_RDWR | O_CREAT).unwrap();
    assert_eq!(
        server.custody.issue(a, &[theirs], Redeemer::Peer(B)),
        Err(Refusal::ForeignReference)
    );
    assert_eq!(
        server.custody.issue(a, &[], Redeemer::Peer(B)),
        Err(Refusal::InvalidTicket)
    );
    assert_eq!(
        server
            .custody
            .issue(a, &[read_only + 999], Redeemer::Peer(B)),
        Err(Refusal::UnknownReference)
    );
    let ticket = server
        .custody
        .issue(a, &[read_only, read_only], Redeemer::Peer(B))
        .unwrap();
    let given = server.custody.redeem(b, ticket, &Parents).unwrap();
    assert_eq!(given.len(), 2);
    for reference in given {
        assert_eq!(server.pread(b, reference, 0, 6), Ok(b"secret".to_vec()));
        assert_eq!(server.write(b, reference, b"XXXXXX"), Err(-EBADF));
    }
    assert_eq!(server.contents(b"f"), b"secret");
}

#[test]
fn bearer_tickets_need_a_key_and_guessing_locks_the_connection() {
    let (mut server, a, reference) = with_secret();
    assert_eq!(
        server.custody.issue(a, &[reference], Redeemer::Bearer),
        Err(Refusal::NoKey)
    );
    server.custody.set_ticket_key([0x5a; 32]);
    let first = server
        .custody
        .issue(a, &[reference], Redeemer::Bearer)
        .unwrap();
    let second = server
        .custody
        .issue(a, &[reference], Redeemer::Bearer)
        .unwrap();
    assert!(first > 1 << 16 && second > 1 << 16 && first != second);
    let c = server.connect(C);
    let mut refused = 0;
    let mut guess = first ^ 1;
    while server.custody.redeem(c, guess, &Parents) == Err(Refusal::UnknownTicket) {
        refused += 1;
        guess = guess.wrapping_add(7);
    }
    assert_eq!(refused, usize::from(MAX_FAILED_REDEMPTIONS));
    // A locked connection cannot redeem even a real number.
    assert_eq!(
        server.custody.redeem(c, first, &Parents),
        Err(Refusal::Locked)
    );
    let b = server.connect(B);
    let received = server.custody.redeem(b, second, &Parents).unwrap();
    assert_eq!(server.pread(b, received[0], 0, 6), Ok(b"secret".to_vec()));
    // The issuer may discard what was never delivered.
    assert_eq!(server.custody.discard(a, first, &Parents), Ok(vec![]));
}

#[test]
fn a_ticket_outlives_its_issuer_for_one_sweep_then_releases_the_file() {
    let (mut server, a, reference) = with_secret();
    let opened = server.mount.open_descriptions();
    let ticket = server
        .custody
        .issue(a, &[reference], Redeemer::ChildOf(A))
        .unwrap();
    let addressed = server
        .custody
        .issue(a, &[reference], Redeemer::Peer(C))
        .unwrap();
    server.exit(A);
    // The pins keep the description open after its last reference ended.
    assert_eq!(server.mount.open_descriptions(), opened);
    // The child started before the exit was swept: it still gets the file.
    let b = server.connect(B);
    let given = server.custody.redeem(b, ticket, &Parents).unwrap();
    assert_eq!(server.pread(b, given[0], 0, 6), Ok(b"secret".to_vec()));
    // A receiver that exits never redeems; its ticket is dropped at once.
    let lost = server.custody.forget(C);
    assert!(lost.is_empty());
    assert_eq!(
        server.custody.discard(b, addressed, &Parents),
        Err(Refusal::UnknownTicket)
    );
    // An orphaned ticket nobody redeems is released after a sweep.
    let late = server
        .custody
        .issue(b, &given, Redeemer::ChildOf(B))
        .unwrap();
    server.close(b, given[0]).unwrap();
    assert_eq!(server.mount.open_descriptions(), opened);
    server.exit(B);
    for token in server.custody.sweep(16, |_| Ok(None)) {
        server.mount.release(token).unwrap();
    }
    assert_eq!(server.mount.open_descriptions(), opened);
    for token in server.custody.sweep(16, |_| Ok(None)) {
        server.mount.release(token).unwrap();
    }
    assert_eq!(server.mount.open_descriptions(), opened - 1);
    let d = server.connect(B);
    assert_eq!(
        server.custody.redeem(d, late, &Parents),
        Err(Refusal::UnknownTicket)
    );
}

// ---- exits found by the lifecycle observation -----------------------------

#[test]
fn a_sweep_closes_exactly_the_connections_of_exited_subjects() {
    let mut server = Server::new();
    let subjects: Vec<Subject> = (0..40).map(|i| 4110 + i).collect();
    for &subject in &subjects {
        server.connect(subject);
        server.open(subject, b"f", O_RDWR | O_CREAT).unwrap();
    }
    let exited = |subject: Subject| subject % 3 == 0;
    let mut asked = Vec::new();
    // Removals shift entries behind the rotating cursor; a second pass
    // around the table still reaches them.
    for _ in 0..6 {
        for token in server.custody.sweep(16, |subject| {
            asked.push(subject);
            if exited(subject) {
                Ok(Some(0))
            } else if subject % 3 == 1 {
                Err(crate::Error::WouldBlock)
            } else {
                Ok(None)
            }
        }) {
            server.mount.release(token).unwrap();
        }
    }
    let counted = server.custody.counters;
    assert_eq!(counted.sweeps, 6);
    assert_eq!(counted.exited, 14);
    assert!(counted.exit_pending > 0 && counted.exit_unknown > 0);
    asked.sort();
    asked.dedup();
    assert_eq!(asked, subjects);
    let live = subjects.iter().filter(|s| !exited(**s)).count();
    assert_eq!(server.custody.connection_count(), live);
    assert_eq!(server.custody.reference_count(), live);
    assert_eq!(server.mount.open_descriptions(), live);
    // An absent subject (NotFound) is gone as well.
    let survivor = subjects.iter().copied().find(|s| !exited(*s)).unwrap();
    for _ in 0..4 {
        for token in server.custody.sweep(16, |subject| {
            if subject == survivor {
                Err(crate::Error::NotFound)
            } else {
                Ok(None)
            }
        }) {
            server.mount.release(token).unwrap();
        }
    }
    assert!(server.custody.connection_of(survivor).is_none());
    assert_eq!(server.mount.open_descriptions(), live - 1);
}

// ---- observation of the current Kernel path ---------------------------------

/// The Kernel's request flow, unchanged: its descriptor table authorizes each
/// call and the frame carries mount tokens. The observer must not change any
/// answer, and its table must follow the mount up and down.
struct KernelPath {
    mount: WorkspaceMount,
    custody: Custody,
}

impl KernelPath {
    fn new() -> Self {
        let mut custody = Custody::observing();
        custody.bind(Some(SCOPE));
        Self {
            mount: WorkspaceMount::new(SCOPE, 64, 1 << 20, 32).unwrap(),
            custody,
        }
    }

    fn call(
        &mut self,
        subject: Subject,
        frame: Frame<'_>,
        observe: bool,
    ) -> Result<(i64, Vec<u8>), isize> {
        let header = frame.header(subject);
        let payload = frame.payload();
        let request = header.parse(&payload).ok_or(-EINVAL)?;
        if observe {
            self.custody.observe_request(subject, &request);
        }
        let mut out = vec![0; frame.out];
        let value = self
            .mount
            .dispatch(header.parse(&payload).unwrap(), &mut out);
        if observe && let Ok(value) = value {
            self.custody.observe_reply(subject, &request, value);
        }
        value.map(|value| (value, out))
    }

    fn retire(&mut self, token: u64, observe: bool) {
        if observe {
            self.custody.observe_retired(token);
        }
        self.mount.release(token).unwrap();
    }

    fn in_step(&self) -> bool {
        self.custody.description_count(0) == self.mount.open_descriptions()
    }
}

fn kernel_session(path: &mut KernelPath, observe: bool) -> Vec<Result<(i64, Vec<u8>), isize>> {
    let mut answers = Vec::new();
    let open = |name: &'static [u8], flags| Frame {
        op: Op::Open,
        first: name,
        flags,
        offset: 0o600,
        out: 8,
        ..Default::default()
    };
    let opened = path.call(A, open(b"f", O_RDWR | O_CREAT), observe);
    let token = opened.as_ref().unwrap().0 as u64;
    answers.push(opened);
    assert!(!observe || path.in_step());
    for (subject, frame) in [
        (
            A,
            Frame {
                op: Op::Write,
                handle: token,
                input: b"hello",
                ..Default::default()
            },
        ),
        // B inherited A's descriptor through fork; a thread would look the same.
        (
            B,
            Frame {
                op: Op::Read,
                handle: token,
                flags: 1,
                out: 5,
                ..Default::default()
            },
        ),
        (
            B,
            Frame {
                op: Op::Stat,
                handle: token,
                out: 128,
                ..Default::default()
            },
        ),
        (
            A,
            Frame {
                op: Op::Mkdir,
                first: b"d",
                offset: 0o755,
                ..Default::default()
            },
        ),
        (
            A,
            Frame {
                op: Op::Chdir,
                first: b"d",
                out: 4096,
                ..Default::default()
            },
        ),
    ] {
        answers.push(path.call(subject, frame, observe));
    }
    let directory = answers.last().unwrap().as_ref().unwrap().0 as u64;
    answers.push(path.call(B, open(b"g", O_RDONLY | O_CREAT), observe));
    let read_only = answers.last().unwrap().as_ref().unwrap().0 as u64;
    // Relative to the directory A changed into, then a write the mount refuses.
    answers.push(path.call(
        A,
        Frame {
            op: Op::StatAt,
            directory,
            first: b"..",
            out: 128,
            ..Default::default()
        },
        observe,
    ));
    answers.push(path.call(
        B,
        Frame {
            op: Op::Write,
            handle: read_only,
            input: b"x",
            ..Default::default()
        },
        observe,
    ));
    assert!(!observe || path.in_step());
    // The last Kernel descriptor of each goes away.
    path.retire(token, observe);
    assert!(!observe || path.in_step());
    path.retire(read_only, observe);
    path.retire(directory, observe);
    assert!(!observe || path.in_step());
    answers
}

#[test]
fn observing_the_kernel_path_changes_no_answer_and_follows_the_mount() {
    let plain = kernel_session(&mut KernelPath::new(), false);
    let mut path = KernelPath::new();
    let observed = kernel_session(&mut path, true);
    assert_eq!(plain, observed);
    assert_eq!(observed.last(), Some(&Err(-EBADF)));
    let counted = path.custody.counters;
    assert_eq!(counted.registered, 3, "f, the directory and g");
    assert_eq!(counted.retired, 3);
    assert_eq!(counted.retired_unknown, 0);
    // B's two uses of A's file count once; the next use already had a reference.
    assert_eq!(counted.inherited, 1);
    assert_eq!(counted.unknown_use, 0);
    // B's write through its read-only description is what the mount refused.
    assert_eq!(counted.access_disagree, 1);
    assert_eq!(path.custody.reference_count(), 0);
    assert_eq!(path.custody.connection_count(), 2);
    assert!(!path.custody.disabled());
    // Exits leave no connection behind; nothing is closed by the observer.
    let opened = path.mount.open_descriptions();
    assert!(path.custody.sweep(16, |_| Ok(Some(0))).is_empty());
    assert_eq!(path.custody.connection_count(), 0);
    assert_eq!(path.custody.counters.exited, 2);
    assert_eq!(path.mount.open_descriptions(), opened);
}

#[test]
fn observation_counts_what_it_cannot_explain_and_resets_per_generation() {
    let mut path = KernelPath::new();
    let stray = Frame {
        op: Op::Read,
        handle: 77,
        flags: 1,
        out: 1,
        ..Default::default()
    };
    assert_eq!(path.call(A, stray, true), Err(-EBADF));
    assert_eq!(path.custody.counters.unknown_use, 1);
    path.custody.observe_retired(77);
    assert_eq!(path.custody.counters.retired_unknown, 1);
    // Another generation's frame is not observed against this one.
    let other = WorkspaceIdentity {
        generation: SCOPE.generation + 1,
        ..SCOPE
    };
    let header = WorkspaceRequestHeader {
        workspace: other,
        ..stray.header(A)
    };
    path.custody.observe_request(A, &header.parse(b"").unwrap());
    assert_eq!(path.custody.counters.unknown_use, 1);
    path.call(
        A,
        Frame {
            op: Op::Open,
            first: b"f",
            flags: O_RDWR | O_CREAT,
            offset: 0o600,
            out: 8,
            ..Default::default()
        },
        true,
    )
    .unwrap();
    assert_eq!(path.custody.reference_count(), 1);
    path.custody.bind(Some(other));
    assert_eq!(path.custody.reference_count(), 0);
    assert_eq!(path.custody.connection_count(), 0);
    assert_eq!(path.custody.workspace(), Some(other));
}
