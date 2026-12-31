use super::*;
use abi::compat_connection::{
    ConnectInfoV1, RING_BYTES_V1, SLOT_REQUEST_LENGTH_V1, SLOT_REQUEST_OP_V1,
    SLOT_REQUEST_REFERENCE_V1, SLOT_REQUEST_SEQ_V1, SLOT_RESPONSE_RESULT_V1, SLOT_RESPONSE_SEQ_V1,
    slot_data_offset_v1, slot_word_v1,
};
use alloc::vec;

const SERVER: u32 = 4102;
const GENERATION: u64 = 7;
const CONNECTION: u64 = 1 << 31;
const OTHER: u64 = (1 << 31) + 1;
const O_RDONLY: u32 = 0;
const O_RDWR: u32 = 2;
const O_CREAT: u32 = 0o100;
const O_EXCL: u32 = 0o200;
const O_DIRECTORY: u32 = 0o40000;
const AT_SYMLINK_NOFOLLOW: u32 = 0x100;
const ENOENT: i64 = -(abi::errno::ENOENT as i64);
const EEXIST: i64 = -(abi::errno::EEXIST as i64);
const LOWER: i64 = ring::RESULT_LOWER_V1;
const NEW: u64 = ring::FILES_MODE_NEW_V1;
const COPY_UP: u64 = ring::FILES_MODE_COPY_UP_V1;
const WHITEOUT: u64 = ring::FILES_MODE_WHITEOUT_V1;

/// The pages of one connection, as the Kernel would map them.
struct Ring(Vec<u64>);

impl Ring {
    fn new() -> Self {
        Self(vec![0; RING_BYTES_V1 / 8])
    }
    fn info(&mut self, connection: u64) -> ConnectInfoV1 {
        ConnectInfoV1 {
            connection,
            server_window: self.0.as_mut_ptr() as u64,
            pages: 65,
            created: 1,
            owner_uid: 0,
            owner_gid: 0,
            workspace: GENERATION,
            root_pid: 0,
            fs_namespace: 0,
            withheld: 0,
            reserved: 0,
        }
    }
}

struct Fixture {
    files: Files,
    _rings: Vec<Ring>,
    issued: Vec<(u64, u64, u64, u32)>,
    /// The libOS's facts about the lower layer each request carries: by
    /// default, that it has no node at the name.
    facts: u64,
}

impl Fixture {
    fn new() -> Self {
        let mut files = Files::new(SERVER, GENERATION).unwrap();
        let mut rings = vec![Ring::new(), Ring::new()];
        for (ring, id) in rings.iter_mut().zip([CONNECTION, OTHER]) {
            let info = ring.info(id);
            assert!(files.direct.learn_connection(&info));
            assert!(files.direct.knows(id));
        }
        Self {
            files,
            _rings: rings,
            issued: Vec::new(),
            facts: NEW,
        }
    }

    /// One more group, which gave up `withheld` (`abi::withheld`).
    fn confined(&mut self, connection: u64, withheld: u32) {
        let mut ring = Ring::new();
        let info = ConnectInfoV1 {
            withheld,
            ..ring.info(connection)
        };
        assert!(self.files.direct.learn_connection(&info));
        self._rings.push(ring);
    }

    #[allow(clippy::too_many_arguments)]
    fn ask(
        &mut self,
        connection: u64,
        op: Op,
        flags: u32,
        mode: u64,
        directory: u64,
        first: &[u8],
        second: &[u8],
        output_limit: u32,
    ) -> Answer {
        let request = FilesNameRequestV1 {
            operation: op as u32,
            flags,
            mode: mode | self.facts,
            directory,
            other_directory: directory,
            first_len: first.len() as u32,
            second_len: second.len() as u32,
            output_limit,
            reserved: 0,
        };
        let mut frame = request.to_bytes().to_vec();
        frame.extend_from_slice(first);
        frame.extend_from_slice(second);
        let issued = &mut self.issued;
        self.files
            .name((connection, 0), &frame, |reference, token, inode, flags| {
                issued.push((reference, token, inode, flags));
                0
            })
    }

    fn open(&mut self, connection: u64, directory: u64, name: &[u8], flags: u32) -> Answer {
        self.ask(connection, Op::Open, flags, 0o600, directory, name, b"", 0)
    }

    fn reopen(&mut self, connection: u64, held: i64, flags: u32) -> Answer {
        assert!(held > 0);
        let frame = reopen_wire::frame(held as u64, flags);
        let issued = &mut self.issued;
        self.files
            .name((connection, 0), &frame, |reference, token, inode, flags| {
                issued.push((reference, token, inode, flags));
                0
            })
    }

    /// The inode of a name's stat (`st_ino`), or the errno.
    fn inode(&mut self, name: &[u8], flags: u32) -> Result<u64, i64> {
        let answer = self.ask(CONNECTION, Op::StatAt, flags, 0, 0, name, b"", 128);
        if answer.result < 0 {
            return Err(answer.result);
        }
        assert_eq!(answer.result, 128);
        Ok(u64::from_le_bytes(answer.data[8..16].try_into().unwrap()))
    }

    fn token_of(&self, reference: i64) -> u64 {
        self.issued
            .iter()
            .find(|(r, ..)| *r as i64 == reference)
            .map(|(_, token, ..)| *token)
            .unwrap()
    }

    fn transfer(&mut self, op: Op, token: u64, input: &[u8], read: usize) -> (i64, Vec<u8>) {
        self.transfer_with_flags(op, token, input, read, 1)
    }

    fn transfer_with_flags(
        &mut self,
        op: Op,
        token: u64,
        input: &[u8],
        read: usize,
        flags: u32,
    ) -> (i64, Vec<u8>) {
        let header = WorkspaceRequestHeader {
            version: wire::VERSION,
            operation: op as u16,
            subject_pid: SERVER,
            workspace: self.files.identity,
            request_id: 1,
            handle: token,
            offset: 0,
            flags,
            first_len: 0,
            second_len: 0,
            input_len: input.len() as u32,
            output_limit: read as u32,
            directory: 0,
            other_directory: 0,
        };
        let mut out = vec![0u8; read];
        let value = self
            .files
            .mount
            .dispatch(
                WorkspaceRequest {
                    header,
                    operation: op,
                    first: b"",
                    second: b"",
                    input,
                },
                &mut out,
            )
            .unwrap();
        (value, out)
    }
}

#[test]
fn reopening_a_held_file_keeps_its_object_and_starts_an_independent_cursor() {
    let mut f = Fixture::new();
    let name = b"tmp/reopen";
    let held = f.open(CONNECTION, 0, name, O_CREAT | O_RDWR).result;
    let original = f.token_of(held);
    let inode = f.inode(name, 0).unwrap();
    assert_eq!(f.transfer(Op::Write, original, b"abc", 0).0, 3);
    let read = |f: &mut Fixture, file| f.transfer_with_flags(Op::Read, file, b"", 1, 0);
    assert_eq!(read(&mut f, original), (1, vec![b'a']));
    assert_eq!(
        f.ask(CONNECTION, Op::Unlink, 0, 0, 0, name, b"", 0).result,
        0
    );
    assert!(f.open(CONNECTION, 0, name, O_CREAT | O_RDWR).result > 0);
    assert_ne!(f.inode(name, 0), Ok(inode));

    let reopened = f.reopen(CONNECTION, held, abi::proc_self::O_CLOEXEC);
    let fresh = f.token_of(reopened.result);
    assert_ne!(held, reopened.result);
    assert_ne!(original, fresh);
    assert_eq!(f.issued.last().unwrap().2, inode);
    assert_eq!(
        f.issued.last().unwrap().3,
        abi::proc_self::O_LARGEFILE | abi::proc_self::O_CLOEXEC
    );
    assert_eq!(read(&mut f, fresh), (1, vec![b'a']));
    assert_eq!(read(&mut f, original), (1, vec![b'b']));
    assert_eq!(read(&mut f, fresh), (1, vec![b'b']));
}

#[test]
fn reopening_a_held_file_requires_a_current_readable_reference_and_read_permission() {
    let mut f = Fixture::new();
    let name = b"tmp/reopen";
    let write = f.open(CONNECTION, 0, name, O_CREAT | 1).result;
    let read = f.open(CONNECTION, 0, name, O_RDONLY).result;
    let path = f.open(CONNECTION, 0, name, abi::boot_view::O_PATH).result;
    let dir = f.open(CONNECTION, 0, b"tmp", O_DIRECTORY).result;
    let confined = OTHER + 1;
    f.confined(confined, abi::withheld::HOME_WRITE);
    let readable = f.open(confined, 0, name, O_RDONLY).result;
    assert!(f.reopen(confined, readable, O_RDONLY).result > 0);
    let restricted = confined + 1;
    f.confined(restricted, abi::withheld::HOME);
    let limited = f.open(restricted, 0, name, O_RDONLY).result;
    let before = f.files.mount.open_descriptions();
    for (connection, reference, flags) in [
        (OTHER, read, O_RDONLY),
        (CONNECTION, write, O_RDONLY),
        (CONNECTION, path, O_RDONLY),
        (CONNECTION, dir, O_RDONLY),
        (CONNECTION, read, O_RDWR),
    ] {
        assert!(f.reopen(connection, reference, flags).result < 0);
    }
    assert_eq!(
        f.reopen(restricted, limited, O_RDONLY).result,
        -(abi::errno::EACCES as i64)
    );
    assert_eq!(
        f.ask(CONNECTION, Op::Chmod, 0o200, 0, read as u64, b"", b"", 0)
            .result,
        0
    );
    assert_eq!(
        f.reopen(CONNECTION, read, O_RDONLY).result,
        -(abi::errno::EACCES as i64)
    );
    f.files.direct.release_reference(CONNECTION, read as u64);
    assert_eq!(
        f.reopen(CONNECTION, read, O_RDONLY).result,
        -(abi::errno::EBADF as i64)
    );
    assert_eq!(f.files.mount.open_descriptions(), before);
}

#[test]
fn read_handoffs_only_observe_the_first_unlinked_open_on_its_own_connection() {
    use crate::server::file_trial::Execution;
    use abi::compat_turn::{BLOCK, Receipt, sample};
    let path = b"tmp/kagiroi-lx-0123456789abcdef";
    let status = b"tmp/kagiroi-lx-0123456789abcdef.reads";
    for failure in 0..7 {
        let mut f = Fixture::new();
        let opened = f.open(CONNECTION, 0, path, O_CREAT | O_EXCL | O_RDWR);
        assert!(opened.result > 0);
        let file = f.token_of(opened.result);
        let inode = f.inode(path, 0).unwrap();
        let relay = f.open(CONNECTION, 0, status, O_RDONLY);
        assert!(relay.result > 0, "receipt {}", relay.result);
        let output = f.token_of(relay.result);
        let nonce = *b"0123456789abcdef";
        let body = (0..8).flat_map(|i| sample(nonce, i)).collect::<Vec<_>>();
        assert_eq!(f.transfer(Op::Write, file, &body, 0).0, 512);
        for (idx, name) in [path.as_slice(), status.as_slice()].into_iter().enumerate() {
            if failure != idx + 1 {
                assert_eq!(
                    f.ask(CONNECTION, Op::Unlink, 0, 0, 0, name, b"", 0).result,
                    0
                );
            }
        }
        let event = ring::EventV1 {
            kind: ring::EVENT_RUNG_V1,
            connection: CONNECTION,
            operation: ring::OP_READ_V1,
            reference: opened.result as u64,
            slot: 0,
        };
        let h = WorkspaceRequestHeader {
            version: wire::VERSION,
            operation: Op::Read as u16,
            workspace: f.files.identity,
            subject_pid: SERVER,
            request_id: 4,
            handle: file,
            offset: 0,
            flags: 0,
            first_len: 0,
            second_len: 0,
            input_len: 0,
            output_limit: BLOCK as u32,
            directory: 0,
            other_directory: 0,
        };
        let mut peer = false;
        assert!(f.files.trial.observes(&event, h));
        for foreign in [
            ring::EventV1 {
                connection: OTHER,
                ..event
            },
            ring::EventV1 {
                reference: event.reference + 1,
                ..event
            },
            ring::EventV1 {
                operation: ring::OP_PREAD_V1,
                ..event
            },
        ] {
            assert!(!f.files.trial.observes(&foreign, h));
        }
        assert!(!f.files.trial.observes(
            &event,
            WorkspaceRequestHeader {
                handle: output,
                ..h
            }
        ));
        for i in 0..8u8 {
            let mut data = [0; BLOCK];
            assert_eq!(
                f.files.mount.dispatch(h.parse(&[]).unwrap(), &mut data),
                Ok(BLOCK as i64)
            );
            assert_eq!(data, sample(nonce, i));
            let image = 1 + u8::from(peer);
            if failure == 3 {
                data[63] ^= 1;
            }
            let execution = Execution {
                image,
                code: [image; 32],
                polls: 10 + u64::from(i),
                skipped: [0, 1, 2, 2, 2, 3, 4, 4][i as usize],
                probed: true,
            };
            peer = f.files.trial.published(
                &mut f.files.mount,
                WorkspaceRequestHeader {
                    flags: u32::from(failure == 4),
                    ..h
                },
                (failure != 5).then_some(data),
                (failure != 6).then_some(execution),
            );
            let (n, buf) = f.transfer(Op::Read, output, &[], 8 * Receipt::SIZE);
            if failure != 0 {
                assert!(!peer);
                assert_eq!(n, 0);
                assert!(!f.files.trial.observes(&event, h));
                break;
            }
            assert_eq!(n as usize, (i as usize + 1) * Receipt::SIZE);
            let receipt = Receipt::decode(&buf[n as usize - Receipt::SIZE..n as usize]).unwrap();
            assert_eq!(receipt.ordinal, i);
            assert_eq!(receipt.inode, inode);
            assert_eq!(receipt.image, image);
            assert_eq!(
                peer,
                [true, true, false, false, true, true, false, false][i as usize]
            );
        }
        assert_eq!(f.files.mount.open_descriptions(), 2);
    }
}

#[test]
fn cancelling_a_file_peer_releases_only_the_private_writer() {
    for revoked in [true, false] {
        let mut f = Fixture::new();
        let file = f.open(
            CONNECTION,
            0,
            b"tmp/kagiroi-lx-0123456789abcdef",
            O_RDWR | O_CREAT | O_EXCL,
        );
        let token = f.token_of(file.result);
        f.files.trial.revoked(&mut f.files.mount, OTHER);
        assert_eq!(f.files.mount.open_descriptions(), 2);
        if revoked {
            f.files.trial.revoked(&mut f.files.mount, CONNECTION);
        } else {
            f.files.trial.close(&mut f.files.mount, token);
        }
        assert_eq!(f.files.mount.open_descriptions(), 1);
        assert_eq!(f.transfer(Op::Write, token, b"still open", 0).0, 10);
    }
}

#[test]
fn a_receipt_collision_cannot_reuse_or_truncate_a_file() {
    let mut f = Fixture::new();
    let file = b"tmp/kagiroi-lx-0123456789abcdef";
    let output = b"tmp/kagiroi-lx-0123456789abcdef.reads";
    let original = f.open(CONNECTION, 0, output, O_RDWR | O_CREAT | O_EXCL);
    let held = f.token_of(original.result);
    f.transfer(Op::Write, held, b"keep", 0);
    let opened = f.open(CONNECTION, 0, file, O_RDWR | O_CREAT | O_EXCL);
    assert!(opened.result > 0);
    assert_eq!(f.files.mount.open_descriptions(), 2);
    assert_eq!(f.transfer(Op::Read, held, &[], 4).1, b"keep");
}

#[test]
fn the_roots_exist_and_only_names_of_the_mount_are_served() {
    let mut f = Fixture::new();
    for root in [&b"tmp"[..], b"root", b"home"] {
        assert!(f.inode(root, 0).is_ok());
    }
    // A name the upper layer lacks is the lower layer's.
    assert_eq!(f.inode(b"usr", 0), Err(LOWER));
    // A descriptor operation is no name request.
    let answer = f.ask(CONNECTION, Op::Read, 0, 0, 0, b"tmp", b"", 0);
    assert_eq!(answer.result, -(abi::errno::EINVAL as i64));
    // A malformed frame is refused before any name is looked at.
    let answer = f.files.name((CONNECTION, 0), b"short", |_, _, _, _| 0);
    assert_eq!(answer.result, -(abi::errno::EINVAL as i64));
}

#[test]
fn rename_link_and_unlink_keep_one_file_for_its_names_and_descriptions() {
    let mut f = Fixture::new();
    let open = f.open(CONNECTION, 0, b"tmp/a", O_RDWR | O_CREAT | O_EXCL);
    assert!(open.result > 0, "{}", open.result);
    let token = f.token_of(open.result);
    let inode = u64::from_le_bytes(open.data[..8].try_into().unwrap());
    assert_ne!(inode, 0);
    assert_eq!(f.issued[0].2, inode);
    assert_eq!(f.transfer(Op::Write, token, b"abc", 0).0, 3);
    // An exclusive create of an existing name.
    assert_eq!(
        f.open(CONNECTION, 0, b"tmp/a", O_RDWR | O_CREAT | O_EXCL)
            .result,
        EEXIST
    );
    // A link names the same file.
    let link = f.ask(CONNECTION, Op::Link, 0, 0, 0, b"tmp/a", b"tmp/b", 0);
    assert_eq!(link.result, 0);
    assert_eq!(f.inode(b"tmp/a", 0), Ok(inode));
    assert_eq!(f.inode(b"tmp/b", 0), Ok(inode));
    // A plain rename moves a name; the old one is gone.
    let rename = f.ask(CONNECTION, Op::Rename, 0, 0, 0, b"tmp/a", b"tmp/c", 0);
    assert_eq!(rename.result, 0);
    // (The roots merge with the lower layer: a name gone above is looked
    // up below.)
    assert_eq!(f.inode(b"tmp/a", 0), Err(LOWER));
    assert_eq!(f.inode(b"tmp/c", 0), Ok(inode));
    // Across the roots it is the same mount.
    let moved = f.ask(CONNECTION, Op::Rename, 0, 0, 0, b"tmp/c", b"root/c", 0);
    assert_eq!(moved.result, 0);
    assert_eq!(f.inode(b"root/c", 0), Ok(inode));
    // Unlinked names: the open description keeps the bytes.
    for name in [&b"root/c"[..], b"tmp/b"] {
        assert_eq!(
            f.ask(CONNECTION, Op::Unlink, 0, 0, 0, name, b"", 0).result,
            0
        );
    }
    assert_eq!(f.inode(b"tmp/b", 0), Err(LOWER));
    let (read, bytes) = f.transfer(Op::Read, token, b"", 3);
    assert_eq!((read, &bytes[..]), (3, &b"abc"[..]));
    // The old name made again is another file.
    let again = f.open(CONNECTION, 0, b"tmp/b", O_RDWR | O_CREAT | O_EXCL);
    assert!(again.result > 0);
    let other = u64::from_le_bytes(again.data[..8].try_into().unwrap());
    assert_ne!(other, inode);
    f.files.retire(token);
    assert!(f.files.held(token).is_none());
}

#[test]
fn ordinary_alias_rename_and_replacement_preserve_open_file_contents() {
    let mut f = Fixture::new();
    let source = f.open(CONNECTION, 0, b"tmp/source", O_RDWR | O_CREAT | O_EXCL);
    assert!(source.result > 0);
    let source_token = f.token_of(source.result);
    let source_inode = f.inode(b"tmp/source", 0).unwrap();
    assert_eq!(f.transfer(Op::Write, source_token, b"abc", 0).0, 3);
    assert_eq!(
        f.ask(
            CONNECTION,
            Op::Link,
            0,
            0,
            0,
            b"tmp/source",
            b"tmp/alias",
            0
        )
        .result,
        0
    );
    // Ordinary alias names for one file: no-replace reports a present
    // destination, and the unflagged operation leaves both names unchanged.
    assert_eq!(
        f.ask(
            CONNECTION,
            Op::Rename,
            1,
            0,
            0,
            b"tmp/source",
            b"tmp/alias",
            0,
        )
        .result,
        EEXIST
    );
    assert_eq!(
        f.ask(
            CONNECTION,
            Op::Rename,
            0,
            0,
            0,
            b"tmp/source",
            b"tmp/alias",
            0,
        )
        .result,
        0
    );
    assert_eq!(f.inode(b"tmp/source", 0), Ok(source_inode));
    assert_eq!(f.inode(b"tmp/alias", 0), Ok(source_inode));

    // Now replace a distinct ordinary destination while both descriptions
    // are open. The destination name changes, but the old open file does not.
    let destination = f.open(CONNECTION, 0, b"tmp/destination", O_RDWR | O_CREAT | O_EXCL);
    assert!(destination.result > 0);
    let destination_token = f.token_of(destination.result);
    assert_ne!(f.inode(b"tmp/destination", 0), Ok(source_inode));
    assert_eq!(f.transfer(Op::Write, destination_token, b"xyz", 0).0, 3);
    assert_eq!(
        f.ask(
            CONNECTION,
            Op::Rename,
            0,
            0,
            0,
            b"tmp/source",
            b"tmp/destination",
            0,
        )
        .result,
        0
    );
    assert_eq!(f.inode(b"tmp/source", 0), Err(LOWER));
    assert_eq!(f.inode(b"tmp/destination", 0), Ok(source_inode));
    assert_eq!(f.inode(b"tmp/alias", 0), Ok(source_inode));
    let reopened = f.open(CONNECTION, 0, b"tmp/destination", O_RDONLY);
    assert!(reopened.result > 0);
    let reopened_token = f.token_of(reopened.result);
    for (token, expected) in [
        (source_token, &b"abc"[..]),
        (destination_token, &b"xyz"[..]),
        (reopened_token, &b"abc"[..]),
    ] {
        let (read, bytes) = f.transfer(Op::Read, token, b"", expected.len());
        assert_eq!((read, bytes.as_slice()), (expected.len() as i64, expected));
        f.files.retire(token);
    }
}

#[test]
fn a_directory_reference_is_its_own_connections_and_links_stay_in_the_roots() {
    let mut f = Fixture::new();
    assert_eq!(
        f.ask(CONNECTION, Op::Mkdir, 0, 0o755, 0, b"tmp/d", b"", 0)
            .result,
        0
    );
    let dir = f.open(CONNECTION, 0, b"tmp/d", O_RDONLY | O_DIRECTORY);
    assert!(dir.result > 0);
    let file = f.open(CONNECTION, dir.result as u64, b"x", O_RDWR | O_CREAT);
    assert!(file.result > 0);
    assert!(f.inode(b"tmp/d/x", 0).is_ok());
    // The open directory's name (fchdir), with the mount's root as `/`.
    let name = f.ask(
        CONNECTION,
        Op::Getcwd,
        0,
        0,
        dir.result as u64,
        b"",
        b"",
        64,
    );
    assert_eq!((name.result, &name.data[..]), (7, &b"/tmp/d\0"[..]));
    let unnamed = f.ask(CONNECTION, Op::Getcwd, 0, 0, 0, b"", b"", 64);
    assert_eq!(unnamed.result, -(abi::errno::EBADF as i64));
    // Another connection cannot name it.
    let foreign = f.open(OTHER, dir.result as u64, b"y", O_RDWR | O_CREAT);
    assert_eq!(foreign.result, -(abi::errno::EBADF as i64));
    // An absolute link target below a root stays in the mount.
    let inside = f.ask(CONNECTION, Op::SymlinkAt, 0, 0, 0, b"tmp/l", b"/tmp/d", 0);
    assert_eq!(inside.result, 0);
    assert_eq!(f.inode(b"tmp/l/x", 0), f.inode(b"tmp/d/x", 0));
    let target = f.ask(CONNECTION, Op::ReadlinkAt, 0, 0, 0, b"tmp/l", b"", 64);
    assert_eq!((target.result, &target.data[..]), (6, &b"/tmp/d"[..]));
    // One to a name the upper layer lacks: the name to look up below.
    let outside = f.ask(CONNECTION, Op::SymlinkAt, 0, 0, 0, b"tmp/u", b"/usr/bin", 0);
    assert_eq!(outside.result, 0);
    let below = f.ask(CONNECTION, Op::StatAt, 0, 0, 0, b"tmp/u/env", b"", 128);
    assert_eq!(
        (below.result, &below.data[..]),
        (LOWER, &b"/usr/bin/env\0"[..])
    );
    let apart = f.ask(
        CONNECTION,
        Op::SymlinkAt,
        0,
        0,
        0,
        b"tmp/n",
        b"/dev/null",
        0,
    );
    assert_eq!(apart.result, 0);
    let device = f.ask(CONNECTION, Op::StatAt, 0, 0, 0, b"tmp/n", b"", 128);
    assert_eq!(
        (device.result, &device.data[..]),
        (LOWER, &b"/dev/null\0"[..])
    );
    // Without a link, the asked name itself.
    let plain = f.ask(CONNECTION, Op::StatAt, 0, 0, 0, b"tmp/none", b"", 128);
    assert_eq!((plain.result, &plain.data[..]), (LOWER, &b"\0"[..]));
    assert!(f.inode(b"tmp/u", AT_SYMLINK_NOFOLLOW).is_ok());
    // A failed issue takes the description back.
    let refused = f
        .files
        .name((CONNECTION, 0), &open_frame(b"tmp/z"), |_, _, _, _| {
            -(abi::errno::ENOSPC)
        });
    assert_eq!(refused.result, -(abi::errno::ENOSPC as i64));
}

fn open_frame(name: &[u8]) -> Vec<u8> {
    let request = FilesNameRequestV1 {
        operation: Op::Open as u32,
        flags: O_RDWR | O_CREAT,
        mode: 0o600 | NEW,
        first_len: name.len() as u32,
        ..FilesNameRequestV1::default()
    };
    let mut frame = request.to_bytes().to_vec();
    frame.extend_from_slice(name);
    frame
}

#[test]
fn a_name_ring_is_served_once_from_the_slot_and_answered_there() {
    let mut f = Fixture::new();
    let frame = open_frame(b"tmp/ring");
    let slot = 2;
    {
        let ring = &mut f._rings[0];
        let words = &mut ring.0;
        let data = slot_data_offset_v1(slot) / 8;
        let bytes = unsafe {
            core::slice::from_raw_parts_mut(words[data..].as_mut_ptr().cast::<u8>(), frame.len())
        };
        bytes.copy_from_slice(&frame);
        words[slot_word_v1(slot, SLOT_REQUEST_OP_V1)] = ring::FILES_OP_NAME_V1;
        words[slot_word_v1(slot, SLOT_REQUEST_REFERENCE_V1)] = 0;
        words[slot_word_v1(slot, SLOT_REQUEST_LENGTH_V1)] = frame.len() as u64;
        words[slot_word_v1(slot, SLOT_REQUEST_SEQ_V1)] = 5;
    }
    let mut issued = 0;
    assert!(f.files.serve_name(CONNECTION, slot, |_, _, _, _| {
        issued += 1;
        0
    }));
    assert_eq!(issued, 1);
    let words = &f._rings[0].0;
    assert_eq!(words[slot_word_v1(slot, SLOT_RESPONSE_SEQ_V1)], 5);
    assert!(words[slot_word_v1(slot, SLOT_RESPONSE_RESULT_V1)] as i64 > 0);
    // The same sequence is not served twice.
    assert!(!f.files.serve_name(CONNECTION, slot, |_, _, _, _| 0));
}

/// The changed directories' table as the connection's control page holds it.
fn changed_of(f: &Fixture, connection: usize, path: &[u8]) -> (u64, bool) {
    let words = &f._rings[connection].0;
    let bit = ring::changed_bit_v1(ring::changed_hash_v1(path));
    (
        words[ring::WORD_CHANGED_V1],
        words[ring::WORD_CHANGED_V1 + 1 + bit / 64] & (1 << (bit % 64)) != 0,
    )
}

#[test]
fn the_upper_layer_makes_lower_names_only_on_the_libos_facts() {
    let mut f = Fixture::new();
    f.files.publish_changed(true);
    assert_eq!(changed_of(&f, 0, b"/etc").0, 1);
    // Without a fact the upper layer cannot tell what the lower one has.
    f.facts = 0;
    assert_eq!(
        f.ask(CONNECTION, Op::Mkdir, 0, 0o755, 0, b"etc", b"", 0)
            .result,
        LOWER
    );
    assert_eq!(
        f.open(CONNECTION, 0, b"etc/x", O_RDWR | O_CREAT).result,
        LOWER
    );
    // The lower layer's directory, copied up: its parent's names unchanged.
    f.facts = COPY_UP;
    assert_eq!(
        f.ask(CONNECTION, Op::Mkdir, 0, 0o751, 0, b"etc", b"", 0)
            .result,
        0
    );
    assert_eq!(
        f.ask(CONNECTION, Op::Mkdir, 0, 0o751, 0, b"etc", b"", 0)
            .result,
        0
    );
    assert_eq!(changed_of(&f, 0, b"/"), (1, false));
    // A missing name of a merged directory stays the lower layer's.
    f.facts = 0;
    assert_eq!(f.inode(b"etc/passwd", 0), Err(LOWER));
    assert_eq!(
        f.open(CONNECTION, 0, b"etc/hostname", O_RDWR | O_CREAT)
            .result,
        LOWER
    );
    // A name the lower layer lacks is made, and its directory is changed
    // for every connection.
    f.facts = NEW;
    let made = f.open(CONNECTION, 0, b"etc/x", O_RDWR | O_CREAT);
    assert!(made.result > 0);
    assert_eq!(u64::from_le_bytes(made.data[8..16].try_into().unwrap()), 0);
    let (generation, set) = changed_of(&f, 1, b"/etc");
    assert!(generation > 1 && set);
    assert!(f.inode(b"etc/x", 0).is_ok());
    // A directory made in the upper layer hides the lower one: nothing
    // below it is looked up below, and its own changes add no bit.
    assert_eq!(
        f.ask(CONNECTION, Op::Mkdir, 0, 0o755, 0, b"etc/d", b"", 0)
            .result,
        0
    );
    assert_eq!(f.inode(b"etc/d/y", 0), Err(ENOENT));
    f.facts = 0;
    assert!(f.open(CONNECTION, 0, b"etc/d/y", O_RDWR | O_CREAT).result > 0);
    assert_eq!(changed_of(&f, 0, b"/etc/d").1, false);
    // A copied-up directory merges; an opened made one does not.
    let merged = f.open(CONNECTION, 0, b"etc", O_RDONLY | O_DIRECTORY);
    assert_eq!(
        u64::from_le_bytes(merged.data[8..16].try_into().unwrap()),
        ring::OPEN_MERGED_V1
    );
    let hidden = f.open(CONNECTION, 0, b"etc/d", O_RDONLY | O_DIRECTORY);
    assert_eq!(
        u64::from_le_bytes(hidden.data[8..16].try_into().unwrap()),
        0
    );
    // The roots are the upper layer's: their changes add no bit.
    f.facts = NEW;
    assert!(f.open(CONNECTION, 0, b"tmp/t", O_RDWR | O_CREAT).result > 0);
    assert_eq!(changed_of(&f, 0, b"/tmp").1, false);
}

#[test]
fn a_whiteout_hides_a_lower_name_until_a_node_takes_it() {
    let mut f = Fixture::new();
    f.facts = COPY_UP;
    assert_eq!(
        f.ask(CONNECTION, Op::Mkdir, 0, 0o755, 0, b"usr", b"", 0)
            .result,
        0
    );
    // An unlink of a lower name leaves a whiteout, private to the mount.
    f.facts = WHITEOUT;
    assert_eq!(
        f.ask(CONNECTION, Op::Unlink, 0, 0, 0, b"usr/old", b"", 0)
            .result,
        0
    );
    assert_eq!(f.inode(b"usr/old", 0), Err(ENOENT));
    assert_eq!(
        f.ask(CONNECTION, Op::Unlink, 0, 0, 0, b"usr/old", b"", 0)
            .result,
        ENOENT
    );
    f.facts = 0;
    assert_eq!(
        f.ask(CONNECTION, Op::Unlink, 0, 0, 0, b"usr/old", b"", 0)
            .result,
        ENOENT
    );
    let dir = f.open(CONNECTION, 0, b"usr", O_RDONLY | O_DIRECTORY);
    let token = f.token_of(dir.result);
    let (n, listing) = f.transfer(Op::List, token, b"", 512);
    let mut at = 0;
    let mut visible = Vec::new();
    while at < n as usize {
        let len = u16::from_le_bytes([listing[at + 16], listing[at + 17]]) as usize;
        let name = &listing[at + 19..at + len];
        let name = &name[..name.iter().position(|b| *b == 0).unwrap()];
        assert_ne!(listing[at + 18], 14);
        visible.push(name.to_vec());
        at += len;
    }
    assert_eq!(visible, [b".".to_vec(), b"..".to_vec()]);
    // A new file takes the name (no lower fact needed: the lower one is gone).
    assert!(f.open(CONNECTION, 0, b"usr/old", O_RDWR | O_CREAT).result > 0);
    assert!(f.inode(b"usr/old", 0).is_ok());
    // A directory over a whiteout is opaque.
    f.facts = WHITEOUT;
    assert_eq!(
        f.ask(CONNECTION, Op::Unlink, 0, 0, 0, b"usr/old", b"", 0)
            .result,
        0
    );
    f.facts = 0;
    assert_eq!(
        f.ask(CONNECTION, Op::Mkdir, 0, 0o755, 0, b"usr/old", b"", 0)
            .result,
        0
    );
    assert_eq!(f.inode(b"usr/old/x", 0), Err(ENOENT));
    // A rename of a lower name copied up leaves a whiteout at the old one.
    f.facts = COPY_UP;
    assert!(
        f.open(CONNECTION, 0, b"usr/conf", O_RDWR | O_CREAT | O_EXCL)
            .result
            > 0
    );
    f.facts = WHITEOUT;
    assert_eq!(
        f.ask(
            CONNECTION,
            Op::Rename,
            0,
            0,
            0,
            b"usr/conf",
            b"usr/conf2",
            0
        )
        .result,
        0
    );
    assert_eq!(f.inode(b"usr/conf", 0), Err(ENOENT));
    assert!(f.inode(b"usr/conf2", 0).is_ok());
    // A lower directory goes once each lower name in it is hidden: two
    // hidden of two.
    f.facts = COPY_UP;
    assert_eq!(
        f.ask(CONNECTION, Op::Mkdir, 0, 0o755, 0, b"usr/lib", b"", 0)
            .result,
        0
    );
    f.facts = WHITEOUT;
    assert_eq!(
        f.ask(CONNECTION, Op::Unlink, 0, 0, 0, b"usr/lib/a", b"", 0)
            .result,
        0
    );
    let lower_dir = 1 << 31;
    assert_eq!(
        f.ask(
            CONNECTION,
            Op::Unlink,
            0x200,
            lower_dir | 2,
            0,
            b"usr/lib",
            b"",
            0
        )
        .result,
        -(abi::errno::ENOTEMPTY as i64)
    );
    assert_eq!(
        f.ask(CONNECTION, Op::Unlink, 0, 0, 0, b"usr/lib/b", b"", 0)
            .result,
        0
    );
    assert_eq!(
        f.ask(
            CONNECTION,
            Op::Unlink,
            0x200,
            lower_dir | 2,
            0,
            b"usr/lib",
            b"",
            0
        )
        .result,
        0
    );
    // Where the upper layer has no node, the lower one's kind decides.
    assert_eq!(
        f.ask(
            CONNECTION,
            Op::Unlink,
            0,
            lower_dir,
            0,
            b"usr/share",
            b"",
            0
        )
        .result,
        -(abi::errno::EISDIR as i64)
    );
    assert_eq!(
        f.ask(CONNECTION, Op::Unlink, 0x200, 0, 0, b"usr/file", b"", 0)
            .result,
        -(abi::errno::ENOTDIR as i64)
    );
    assert_eq!(
        f.ask(
            CONNECTION,
            Op::Unlink,
            0x200,
            lower_dir | 3,
            0,
            b"usr/share",
            b"",
            0
        )
        .result,
        -(abi::errno::ENOTEMPTY as i64)
    );
    assert_eq!(
        f.ask(
            CONNECTION,
            Op::Unlink,
            0x200,
            lower_dir,
            0,
            b"usr/empty",
            b"",
            0
        )
        .result,
        0
    );
    assert_eq!(f.inode(b"usr/lib", 0), Err(ENOENT));
    assert_eq!(f.inode(b"usr/lib/a", 0), Err(ENOENT));
}

#[test]
fn lower_metadata_keeps_links_into_upper_and_changed_boot_names_on_their_routes() {
    let root = boot::Node {
        parent: 0,
        name: b"",
        kind: boot::KIND_DIR,
        archive: true,
        mode: 0o40755,
        uid: 0,
        gid: 0,
        size: 0,
        ino: 1,
        link: b"",
    };
    let file = boot::Node {
        name: b"outside",
        kind: boot::KIND_FILE,
        mode: 0o100644,
        ino: 42,
        ..root
    };
    let link = boot::Node {
        name: b"redirect",
        kind: boot::KIND_SYMLINK,
        mode: 0o120777,
        size: 8,
        ino: 43,
        link: b"/outside",
        ..root
    };
    let nodes = [root, file, link];
    let len = boot::bytes_needed(&nodes).unwrap();
    let mut storage = vec![0u64; len.div_ceil(8)];
    let base = storage.as_mut_ptr().cast::<u8>();
    // SAFETY: storage owns the range and stays put through the test.
    let bytes = unsafe { core::slice::from_raw_parts_mut(base, len) };
    boot::write(&nodes, bytes).unwrap();
    // SAFETY: only the epoch and change marks mutate while the view is read.
    let owner = unsafe { boot::ViewMut::new(base, len) }.unwrap();
    let mut f = Fixture::new();
    f.files.mount.boot = unsafe { View::new(base, len) };
    assert_eq!(f.inode(b"outside", 0), Ok(42));
    assert_eq!(f.inode(b"redirect", AT_SYMLINK_NOFOLLOW), Ok(43));
    assert_eq!(f.inode(b"redirect", 0), Err(LOWER));
    let link = f.ask(CONNECTION, Op::ReadlinkAt, 0, 0, 0, b"redirect", b"", 4);
    assert_eq!(link.result, 4);
    assert_eq!(link.data, b"/out");

    owner.mark_path(b"/outside");
    assert_eq!(f.inode(b"outside", 0), Err(LOWER));
    assert_eq!(f.inode(b"missing", 0), Err(LOWER));
}

/// A store with `clock/bin/clock.py` ("tick") and the link `clock/run` to it.
fn small_store(identity: WorkspaceIdentity) -> BackendMount {
    use kagiroi_vfs::{
        Timestamp,
        volume::{RamDevice, Volume},
    };
    let clock = || Timestamp(1);
    let volume = Volume::format(RamDevice::new(256), [1; 16], clock()).unwrap();
    let prefix = store_mount::PREFIX;
    let mut store = BackendMount::new(
        identity,
        store_mount::MOUNT,
        prefix,
        alloc::boxed::Box::new(volume),
        clock,
        8,
    )
    .unwrap();
    let root = mount_root_token(store_mount::MOUNT);
    let mut call = |op: Op, handle, first: &[u8], second: &[u8], input: &[u8], flags, mode| {
        let output_limit = if op == Op::Open { wire::INODE_BYTES } else { 0 };
        let header = WorkspaceRequestHeader {
            version: wire::VERSION,
            operation: op as u16,
            subject_pid: SERVER,
            workspace: identity,
            request_id: 1,
            handle,
            offset: mode,
            flags,
            first_len: first.len() as u16,
            second_len: second.len() as u16,
            input_len: input.len() as u32,
            output_limit: output_limit as u32,
            directory: if handle == 0 { root } else { 0 },
            other_directory: 0,
        };
        let request = WorkspaceRequest {
            header,
            operation: op,
            first,
            second,
            input,
        };
        store.dispatch(request, &mut vec![0; output_limit]).unwrap()
    };
    call(Op::Mkdir, 0, b"clock", b"", b"", 0, 0o755);
    call(Op::Mkdir, 0, b"clock/bin", b"", b"", 0, 0o755);
    let file = call(
        Op::Open,
        0,
        b"clock/bin/clock.py",
        b"",
        b"",
        O_CREAT | O_RDWR,
        0o644,
    ) as u64;
    assert_eq!(call(Op::Write, file, b"", b"", b"tick", 0, 0), 4);
    call(Op::SymlinkAt, 0, b"clock/run", b"bin/clock.py", b"", 0, 0);
    store.release(file).unwrap();
    store
}

#[test]
fn ordinary_groups_read_the_package_store_beside_their_own_files() {
    let mut f = Fixture::new();
    let program = b"opt/kagiroi/pkg/clock/bin/clock.py";
    // Not there yet: a name of the lower layer, and nobody asks here.
    assert_eq!(f.inode(program, 0), Err(LOWER));
    assert_eq!(f.files.mount.changed().0, 1);

    f.files.put_store(small_store(f.files.identity));
    let (generation, bits) = f.files.mount.changed();
    assert_eq!(generation, 2);
    let bit = ring::changed_bit_v1(ring::changed_hash_v1(store_mount::PREFIX.as_bytes()));
    assert_ne!(bits[bit / 64] & (1 << (bit % 64)), 0);

    // By its name, through a link in the store and through one from /tmp.
    let inode = f.inode(program, 0).unwrap();
    assert_eq!(f.inode(b"opt/kagiroi/pkg/clock/run", 0), Ok(inode));
    let made = f.ask(
        CONNECTION,
        Op::SymlinkAt,
        0,
        0,
        0,
        b"tmp/clock",
        b"/opt/kagiroi/pkg/clock",
        0,
    );
    assert_eq!(made.result, 0);
    assert_eq!(f.inode(b"tmp/clock/bin/clock.py", 0), Ok(inode));
    assert_ne!(f.inode(b"opt/kagiroi/pkg", 0), Err(LOWER));
    assert_eq!(f.inode(b"opt/kagiroi/pkg/nosuch", 0), Err(ENOENT));
    // A name that only begins alike is another one.
    assert_eq!(f.inode(b"opt/kagiroi/pkg-store/x", 0), Err(LOWER));

    // Opened by name and relative to an open directory of the store.
    let opened = f.open(CONNECTION, 0, program, O_RDONLY);
    assert!(opened.result > 0, "{}", opened.result);
    let token = f.token_of(opened.result);
    assert_eq!(mount_of_token(token), store_mount::MOUNT);
    assert_eq!(f.files.held(token), Some((f.files.identity, O_RDONLY)));
    let bin = f.open(CONNECTION, 0, b"opt/kagiroi/pkg/clock/bin", O_DIRECTORY);
    assert!(bin.result > 0);
    let beside = f.open(CONNECTION, bin.result as u64, b"clock.py", O_RDONLY);
    assert!(beside.result > 0);
    let at = f.ask(
        CONNECTION,
        Op::Getcwd,
        0,
        0,
        bin.result as u64,
        b"",
        b"",
        4096,
    );
    let end = at
        .data
        .iter()
        .position(|b| *b == 0)
        .unwrap_or(at.data.len());
    assert_eq!(&at.data[..end], b"/opt/kagiroi/pkg/clock/bin");

    // No name goes from one to the other.
    let own = f.open(CONNECTION, 0, b"tmp/own", O_CREAT | O_RDWR);
    assert!(own.result > 0);
    for (from, to) in [
        (&program[..], &b"tmp/taken"[..]),
        (b"tmp/own", b"opt/kagiroi/pkg/own"),
    ] {
        for op in [Op::Link, Op::Rename] {
            let answer = f.ask(CONNECTION, op, 0, 0, 0, from, to, 0);
            assert_eq!(answer.result, -(super::super::vfs_mount::EXDEV as i64));
        }
    }

    // Each description closes in the mount that opened it.
    f.files.retire(token);
    assert_eq!(f.files.held(token), None);
    let own = f.token_of(own.result);
    assert!(f.files.held(own).is_some());
    f.files.retire(own);
    assert_eq!(f.files.held(own), None);
}

/// A disk that outlives the volumes mounted on it.
#[derive(Clone)]
struct Disk(alloc::sync::Arc<spin::Mutex<kagiroi_vfs::volume::RamDevice>>);

impl kagiroi_vfs::volume::PageDevice for Disk {
    fn pages(&self) -> u32 {
        self.0.lock().pages()
    }
    fn read(&mut self, page: u32, out: &mut [u8; 4096]) -> kagiroi_vfs::Result<()> {
        self.0.lock().read(page, out)
    }
    fn write(&mut self, page: u32, input: &[u8; 4096]) -> kagiroi_vfs::Result<()> {
        self.0.lock().write(page, input)
    }
    fn flush(&mut self) -> kagiroi_vfs::Result<()> {
        self.0.lock().flush()
    }
}

fn home_on(
    volume: super::super::shared_backend::SharedBackend,
    identity: WorkspaceIdentity,
) -> [BackendMount; 2] {
    persistent_home::mounts(identity, volume, || kagiroi_vfs::Timestamp(1), 64).unwrap()
}

/// What a program without a workspace saves below `/home` is on the disk, and
/// the private workspace sees the same files.
#[test]
fn ordinary_groups_keep_their_home_on_the_disk() {
    use super::super::shared_backend::SharedBackend;
    use kagiroi_vfs::{
        Backend, Timestamp,
        volume::{RamDevice, Volume},
    };
    let disk = Disk(alloc::sync::Arc::new(spin::Mutex::new(RamDevice::new(256))));
    let volume = Volume::format(disk.clone(), [1; 16], Timestamp(1)).unwrap();
    let mut volume = SharedBackend::new(alloc::boxed::Box::new(volume));
    let mut f = Fixture::new();
    let listed_home = |f: &mut Fixture| {
        let root = f.open(CONNECTION, 0, b"", O_DIRECTORY).result;
        let token = f.token_of(root);
        let (count, data) = f.transfer(Op::List, token, b"", 512);
        assert!(count > 0);
        f.files.retire(token);
        let mut entries = &data[..count as usize];
        while !entries.is_empty() {
            let len = u16::from_le_bytes(entries[16..18].try_into().unwrap()) as usize;
            let name = entries[19..len].split(|byte| *byte == 0).next().unwrap();
            if name == b"home" {
                return u64::from_le_bytes(entries[..8].try_into().unwrap());
            }
            entries = &entries[len..];
        }
        panic!("home was missing");
    };
    // Without a disk the names are the overlay's, as before.
    let above = f.open(CONNECTION, 0, b"home", O_DIRECTORY);
    assert_eq!(mount_of_token(f.token_of(above.result)), 0);

    let upper = listed_home(&mut f);
    assert_eq!(f.inode(b"home", 0), Ok(upper));
    f.files.put_home(home_on(volume.clone(), f.files.identity));
    let on_disk = listed_home(&mut f);
    assert_ne!(upper, on_disk);
    assert_eq!(f.inode(b"home", 0), Ok(on_disk));
    let made = f.ask(CONNECTION, Op::Mkdir, 0, 0o755, 0, b"home/dawn", b"", 0);
    assert_eq!(made.result, 0);
    // The mount's own root is there, and is no entry of the mount.
    use crate::server::vfs_mount::EXDEV;
    use abi::errno as e;
    const REMOVE_DIRECTORY: u32 = 0x200;
    for (op, flags, first, second, answer) in [
        (Op::Mkdir, 0, &b"home"[..], &b""[..], -e::EEXIST),
        (Op::Mkfifo, 0, b"home", b"", -e::EEXIST),
        (Op::SymlinkAt, 0, b"home", b"/tmp", -e::EEXIST),
        (Op::Link, 0, b"home", b"home/again", -e::EPERM),
        (Op::Unlink, 0, b"home", b"", -e::EISDIR),
        (Op::Unlink, REMOVE_DIRECTORY, b"home", b"", -e::EBUSY),
        (Op::Unlink, REMOVE_DIRECTORY, b"home/", b"", -e::EBUSY),
        (Op::Unlink, REMOVE_DIRECTORY, b"home/.", b"", -e::EINVAL),
        (Op::Rename, 0, b"home", b"home", 0),
        (Op::Rename, 1, b"home", b"home", -e::EEXIST),
        (Op::Rename, 0, b"home", b"home/dawn/in", -EXDEV),
        (Op::Rename, 0, b"home/dawn", b"home", -EXDEV),
    ] {
        let asked = f.ask(CONNECTION, op, flags, 0o755, 0, first, second, 0);
        assert_eq!(asked.result, answer as i64, "{op:?} {flags}");
    }
    assert_eq!(f.inode(b"home", 0), Ok(on_disk));
    let opened = f.open(CONNECTION, 0, b"home/dawn/memo", O_CREAT | O_RDWR);
    assert!(opened.result > 0, "{}", opened.result);
    let token = f.token_of(opened.result);
    assert_eq!(mount_of_token(token), persistent_home::HOME);
    assert_eq!(f.files.held(token), Some((f.files.identity, O_RDWR)));
    let write = |f: &mut Fixture, handle: u64, op: Op, input: &[u8], flags: u32| {
        let request = WorkspaceRequest {
            header: WorkspaceRequestHeader {
                version: wire::VERSION,
                operation: op as u16,
                subject_pid: SERVER,
                workspace: f.files.identity,
                request_id: 1,
                handle,
                offset: 0,
                flags,
                first_len: 0,
                second_len: 0,
                input_len: input.len() as u32,
                output_limit: 0,
                directory: 0,
                other_directory: 0,
            },
            operation: op,
            first: b"",
            second: b"",
            input,
        };
        f.files.beside(handle).unwrap().dispatch(request, &mut [])
    };
    assert_eq!(write(&mut f, token, Op::Write, b"kept", 0), Ok(4));
    // By its name, relative to an open directory and through a link in /tmp.
    let inode = f.inode(b"home/dawn/memo", 0).unwrap();
    let dawn = f.open(CONNECTION, 0, b"home/dawn", O_DIRECTORY);
    let beside = f.open(CONNECTION, dawn.result as u64, b"memo", O_RDONLY);
    assert!(beside.result > 0);
    let link = |f: &mut Fixture| {
        let (name, target) = (b"tmp/mine", b"/home/dawn");
        f.ask(CONNECTION, Op::SymlinkAt, 0, 0, 0, name, target, 0)
    };
    assert_eq!(link(&mut f).result, 0);
    assert_eq!(f.inode(b"tmp/mine/memo", 0), Ok(inode));
    // A name that only begins alike is another one.
    assert_eq!(f.inode(b"homes/x", 0), Err(LOWER));
    // Links out of it: to a file of the overlay, there and back, to the
    // image's files (the libOS goes on there), and in a ring.
    let own = f.open(CONNECTION, 0, b"tmp/own", O_CREAT | O_RDWR);
    assert!(own.result > 0);
    for (name, target) in [
        (&b"home/dawn/own"[..], &b"/tmp/own"[..]),
        (b"home/dawn/back", b"/tmp/mine/memo"),
        (b"home/dawn/python", b"/usr/bin/python3"),
        (b"home/dawn/env", b"../../usr/lib"),
        (b"home/dawn/new", b"/tmp/made"),
        (b"home/ring", b"/tmp/ring"),
        (b"tmp/ring", b"/home/ring"),
    ] {
        let made = f.ask(CONNECTION, Op::SymlinkAt, 0, 0, 0, name, target, 0);
        assert_eq!(made.result, 0);
    }
    assert_eq!(f.inode(b"home/dawn/own", 0), f.inode(b"tmp/own", 0));
    assert_eq!(f.inode(b"home/dawn/back", 0), Ok(inode));
    let mut goes_on = |name: &[u8]| {
        let answer = f.ask(CONNECTION, Op::StatAt, 0, 0, 0, name, b"", 128);
        assert_eq!(answer.result, LOWER);
        answer.data
    };
    assert_eq!(goes_on(b"home/dawn/python"), b"/usr/bin/python3\0");
    assert_eq!(goes_on(b"home/dawn/env/x.so"), b"/usr/lib/x.so\0");
    assert_eq!(f.inode(b"home/ring", 0), Err(-(abi::errno::ELOOP as i64)));
    // A step up on the way, from the root and from an open directory.
    let tmp = f.open(CONNECTION, 0, b"tmp", O_DIRECTORY).result as u64;
    assert_eq!(f.inode(b"tmp/../home/dawn/back", 0), Ok(inode));
    let from_tmp = f.ask(
        CONNECTION,
        Op::StatAt,
        0,
        0,
        tmp,
        b"../home/dawn/back",
        b"",
        128,
    );
    assert_eq!(from_tmp.data[8..16], inode.to_le_bytes());
    // An open root: the directory a stat of `/` finds, and every mount's
    // names below it.
    let root = f.open(CONNECTION, 0, b"", O_DIRECTORY).result as u64;
    for (name, want) in [
        (&b"."[..], abi::boot_view::path_inode(b"/")),
        (b"home/dawn/back", inode),
        (b".././home/dawn/memo", inode),
    ] {
        let from_root = f.ask(CONNECTION, Op::StatAt, 0, 0, root, name, b"", 128);
        assert_eq!(from_root.data[8..16], want.to_le_bytes());
    }
    let missing = f.open(CONNECTION, tmp, b"../tmp/../home/dawn/nosuch", O_RDONLY);
    assert_eq!(missing.result, ENOENT);
    // The libOS looked below for the asked name, not for this one.
    let made = f.open(CONNECTION, 0, b"home/dawn/new", O_CREAT | O_RDWR);
    assert_eq!(made.result, LOWER);
    assert_eq!(made.data, b"/tmp/made\0");

    // The private workspace has the same files under an identity of its own.
    let workspace = WorkspaceIdentity {
        generation: GENERATION + 1,
        ..f.files.identity
    };
    let [mut other, _] = home_on(volume.clone(), workspace);
    let mut unlink = |name: &[u8]| {
        let request = WorkspaceRequest {
            header: WorkspaceRequestHeader {
                version: wire::VERSION,
                operation: Op::Unlink as u16,
                subject_pid: SERVER,
                workspace,
                request_id: 1,
                handle: 0,
                offset: 0,
                flags: 0,
                first_len: name.len() as u16,
                second_len: 0,
                input_len: 0,
                output_limit: 0,
                directory: mount_root_token(persistent_home::HOME),
                other_directory: 0,
            },
            operation: Op::Unlink,
            first: name,
            second: b"",
            input: &[],
        };
        other.dispatch(request, &mut [])
    };
    let copy = f.ask(
        CONNECTION,
        Op::Link,
        0,
        0,
        0,
        b"home/dawn/memo",
        b"home/second",
        0,
    );
    assert_eq!(copy.result, 0);
    assert_eq!(unlink(b"dawn/memo"), Ok(0));
    assert_eq!(f.inode(b"home/dawn/memo", 0), Err(ENOENT));
    // The open description goes on.
    assert_eq!(write(&mut f, token, Op::Write, b" and more", 0), Ok(9));

    // No name goes from one to the other.
    for (from, to) in [
        (&b"home/second"[..], &b"tmp/taken"[..]),
        (b"tmp/mine", b"home/mine"),
    ] {
        let answer = f.ask(CONNECTION, Op::Rename, 0, 0, 0, from, to, 0);
        assert_eq!(answer.result, -(super::super::vfs_mount::EXDEV as i64));
    }

    volume.sync().unwrap();
    f.files.retire(token);
    assert_eq!(f.files.held(token), None);
    drop((f, other, volume));
    let volume = Volume::mount(disk).unwrap();
    let mut f = Fixture::new();
    let volume = SharedBackend::new(alloc::boxed::Box::new(volume));
    f.files.put_home(home_on(volume, f.files.identity));
    let kept = f.ask(CONNECTION, Op::StatAt, 0, 0, 0, b"home/second", b"", 128);
    assert_eq!(kept.result, 128);
    let size = u64::from_le_bytes(kept.data[48..56].try_into().unwrap());
    assert_eq!(size, b"kept and more".len() as u64);
}

/// A program's own folder is all of the home it reaches, by whatever name; the
/// folders of the others are hidden even from one that may use the home.
#[test]
fn a_program_reaches_its_own_folder_and_no_other_one() {
    use super::super::shared_backend::SharedBackend;
    use abi::withheld as w;
    use kagiroi_vfs::{
        Timestamp,
        volume::{RamDevice, Volume},
    };
    const EACCES: i64 = -(abi::errno::EACCES as i64);
    const EXDEV: i64 = -(super::super::vfs_mount::EXDEV as i64);
    let disk = Disk(alloc::sync::Arc::new(spin::Mutex::new(RamDevice::new(256))));
    let volume = Volume::format(disk, [1; 16], Timestamp(1)).unwrap();
    let volume = SharedBackend::new(alloc::boxed::Box::new(volume));
    let mut f = Fixture::new();
    f.files.put_home(home_on(volume, f.files.identity));
    // As the runner makes them, before it gives anything up.
    let mkdir = |f: &mut Fixture, group, name: &[u8]| {
        f.ask(group, Op::Mkdir, 0, 0o755, 0, name, b"", 0).result
    };
    let number = |f: &mut Fixture, name: &[u8]| {
        let stat = f.ask(CONNECTION, Op::StatAt, 0, 0, 0, name, b"", 128);
        let inode = u64::from_le_bytes(stat.data[8..16].try_into().unwrap());
        assert_eq!(inode >> 48, u64::from(persistent_home::HOME));
        inode & ((1 << 48) - 1)
    };
    for name in [&b"home/.apps"[..], b"home/.apps/memo", b"home/.apps/memo2"] {
        assert_eq!(mkdir(&mut f, CONNECTION, name), 0);
    }
    for name in [&b"home/.apps/memo2/secret"[..], b"home/letter"] {
        assert!(f.open(CONNECTION, 0, name, O_CREAT | O_RDWR).result > 0);
    }
    let one = w::own(number(&mut f, b"home/.apps/memo")).unwrap();
    let two = w::own(number(&mut f, b"home/.apps/memo2")).unwrap();
    let all = w::ALL & !w::OWN;
    let (memo, memo2, with_home, none, both) =
        (OTHER + 1, OTHER + 2, OTHER + 3, OTHER + 4, OTHER + 5);
    f.confined(memo, all | one);
    f.confined(memo2, all | two);
    f.confined(with_home, one);
    f.confined(none, w::OWN);
    f.confined(both, all | one | two);

    // Its own folder, by its name and from inside.
    for group in [memo, with_home] {
        let made = f.open(group, 0, b"home/.apps/memo/kept", O_CREAT | O_RDWR);
        assert!(made.result > 0, "{}", made.result);
        assert!(f.open(group, 0, b"home/.apps/memo//kept", O_RDWR).result > 0);
        let inside = f.open(group, 0, b"home/.apps/memo", O_DIRECTORY).result as u64;
        assert!(f.open(group, inside, b"kept", O_RDWR).result > 0);
        assert!(f.open(group, inside, b"./../memo/kept", O_RDONLY).result > 0);
        let named = f.ask(group, Op::Getcwd, 0, 0, inside, b"", b"", 64);
        assert_eq!(named.data, b"/home/.apps/memo\0");
        // Neither from there, nor by a link it makes, to another one.
        for name in [
            &b"../memo2/secret"[..],
            b"../../.apps/memo2/secret",
            b"../memo2",
        ] {
            assert_eq!(f.open(group, inside, name, O_RDONLY).result, EACCES);
        }
        for (link, target) in [
            (&b"home/.apps/memo/a"[..], &b"../memo2/secret"[..]),
            (b"home/.apps/memo/b", b"/home/.apps/memo2/secret"),
            (b"tmp/c", b"/home/.apps/memo2/secret"),
        ] {
            // The first may write nothing below /tmp.
            if group == memo && link == b"tmp/c" {
                continue;
            }
            f.ask(group, Op::SymlinkAt, 0, 0, 0, link, target, 0);
            assert!(f.open(CONNECTION, 0, link, O_RDONLY).result > 0);
            assert_eq!(f.open(group, 0, link, O_RDONLY).result, EACCES);
        }
    }
    // The person's own view of it, with the same number.
    let seen = f.inode(b"home/.apps/memo/kept", 0).unwrap();
    let own = f.open(memo, 0, b"home/.apps/memo/kept", O_RDWR);
    assert_eq!(own.data[..8], seen.to_le_bytes());

    // A folder on the way says what it is, so that a path can be made plain.
    for name in [&b"home"[..], b"home/.apps", b"home/.apps/memo"] {
        let asked = f.ask(memo, Op::StatAt, 0, 0, 0, name, b"", 128);
        assert_eq!(asked.result, 128);
        let link = f.ask(memo, Op::ReadlinkAt, 0, 0, 0, name, b"", 64);
        assert_eq!(link.result, -(abi::errno::EINVAL as i64));
    }
    // The other groups' folders, and the list of them.
    for group in [memo, with_home, none, both] {
        for name in [
            &b"home/.apps/memo2"[..],
            b"home/.apps/memo2/secret",
            b"home/./.apps/memo2/secret",
            b"home/.apps/./memo2/secret",
            b"home/.apps/nosuch",
            b"home/.apps",
            b"tmp/../home/.apps/memo2/secret",
        ] {
            let opened = f.open(group, 0, name, O_RDONLY).result;
            assert_eq!(opened, EACCES, "{}", name.escape_ascii());
        }
        assert_eq!(mkdir(&mut f, group, b"home/.apps/mine"), EACCES);
        for (from, to) in [
            (&b"home/.apps"[..], &b"home/apps"[..]),
            (b"home/.apps/memo2", b"home/mine"),
            (b"home/letter", b"home/.apps/memo2/letter"),
        ] {
            assert_eq!(
                f.ask(group, Op::Rename, 0, 0, 0, from, to, 0).result,
                EACCES
            );
        }
    }
    // One whose folder is none, or was made none by adding to its word.
    for group in [none, both] {
        let asked = f.open(group, 0, b"home/.apps/memo/kept", O_RDONLY);
        assert_eq!(asked.result, EACCES);
    }
    // The home stays closed or open as before.
    assert_eq!(f.open(memo, 0, b"home/letter", O_RDONLY).result, EACCES);
    assert!(f.open(with_home, 0, b"home/letter", O_RDWR).result > 0);
    // What is its own is another filesystem than the home.
    let out = f.ask(
        with_home,
        Op::Rename,
        0,
        0,
        0,
        b"home/.apps/memo/kept",
        b"home/kept",
        0,
    );
    assert_eq!(out.result, EXDEV);
    // Its folder gone, it has none, and never one made later by that name.
    let gone = f.ask(
        memo2,
        Op::Unlink,
        0,
        0,
        0,
        b"home/.apps/memo2/secret",
        b"",
        0,
    );
    assert_eq!(gone.result, 0);
    let flags = 0x200;
    let gone = f.ask(
        CONNECTION,
        Op::Unlink,
        flags,
        0,
        0,
        b"home/.apps/memo2",
        b"",
        0,
    );
    assert_eq!(gone.result, 0);
    assert_eq!(mkdir(&mut f, CONNECTION, b"home/.apps/memo2"), 0);
    let made = f.open(memo2, 0, b"home/.apps/memo2/x", O_CREAT | O_RDWR);
    assert_eq!(made.result, EACCES);
}

/// A group that gave up rights (`abi::withheld`) reaches a place it gave up
/// by no way of naming it, and the other groups notice nothing.
#[test]
fn a_group_reaches_nothing_it_gave_up_by_any_name() {
    use super::super::shared_backend::SharedBackend;
    use abi::withheld as w;
    use kagiroi_vfs::{
        Timestamp,
        volume::{RamDevice, Volume},
    };
    const EACCES: i64 = -(abi::errno::EACCES as i64);
    const EROFS: i64 = -(abi::errno::EROFS as i64);
    let disk = Disk(alloc::sync::Arc::new(spin::Mutex::new(RamDevice::new(256))));
    let volume = Volume::format(disk, [1; 16], Timestamp(1)).unwrap();
    let volume = SharedBackend::new(alloc::boxed::Box::new(volume));
    for on_disk in [false, true] {
        let mut f = Fixture::new();
        if on_disk {
            f.files.put_home(home_on(volume.clone(), f.files.identity));
        }
        // What an ordinary group left: files, and links and names that lead
        // from /tmp to them.
        for name in [&b"home/memo"[..], b"root/key", b"tmp/own", b"tmp/shared"] {
            assert!(f.open(CONNECTION, 0, name, O_CREAT | O_RDWR).result > 0);
        }
        for (name, target) in [
            (&b"tmp/to-home"[..], &b"/home"[..]),
            (b"tmp/to-memo", b"/home/memo"),
            (b"tmp/to-key", b"../root/key"),
            (b"tmp/to-etc", b"/etc"),
        ] {
            let made = f.ask(CONNECTION, Op::SymlinkAt, 0, 0, 0, name, target, 0);
            assert_eq!(made.result, 0);
        }
        let (tmp_only, looks, nothing) = (OTHER + 1, OTHER + 2, OTHER + 3);
        let writes = w::HOME_WRITE | w::TMP_WRITE | w::WORK_WRITE | w::SYSTEM_WRITE;
        f.confined(tmp_only, w::ALL & !(w::TMP | w::TMP_WRITE));
        f.confined(looks, writes);
        f.confined(nothing, w::ALL);

        // /tmp only: its own files work as ever.
        assert!(f.open(tmp_only, 0, b"tmp/own", O_RDWR).result > 0);
        assert!(f.open(tmp_only, 0, b"tmp/new", O_CREAT | O_RDWR).result > 0);
        let made = f.ask(tmp_only, Op::Mkdir, 0, 0o755, 0, b"tmp/dir", b"", 0);
        assert_eq!(made.result, 0);
        let tmp = f.open(tmp_only, 0, b"tmp", O_DIRECTORY).result as u64;
        assert!(f.open(tmp_only, tmp, b"own", O_RDWR).result > 0);
        // The home by its name, dots, links and an open directory.
        for name in [
            &b"home/memo"[..],
            b"home",
            b"root/key",
            b"tmp/../home/memo",
            b"tmp/../root/key",
            b"tmp/to-home/memo",
            b"tmp/to-memo",
            b"tmp/to-key",
            // Nor is told what is there.
            b"home/nosuch",
            b"root/nosuch/x",
            b"root/../tmp/own",
        ] {
            assert_eq!(f.open(tmp_only, 0, name, O_RDONLY).result, EACCES);
        }
        assert_eq!(
            f.open(tmp_only, tmp, b"../root/key", O_RDONLY).result,
            EACCES
        );
        assert_eq!(
            f.open(tmp_only, tmp, b"to-home/memo", O_RDONLY).result,
            EACCES
        );
        let ask = |f: &mut Fixture, group, op, flags, first: &[u8], second: &[u8], out| {
            f.ask(group, op, flags, 0, 0, first, second, out).result
        };
        assert_eq!(
            ask(&mut f, tmp_only, Op::StatAt, 0, b"home/memo", b"", 128),
            EACCES
        );
        assert_eq!(
            ask(&mut f, tmp_only, Op::StatAt, 0, b"root/key", b"", 128),
            EACCES
        );
        // That there is a home is no secret.
        assert_eq!(ask(&mut f, tmp_only, Op::StatAt, 0, b"root", b"", 128), 128);
        assert_eq!(ask(&mut f, tmp_only, Op::StatAt, 0, b"home", b"", 128), 128);
        // No name of its own for what it may not have, nor a way out for it.
        for op in [Op::Link, Op::Rename] {
            assert!(ask(&mut f, tmp_only, op, 0, b"root/key", b"tmp/mine", 0) < 0);
            assert!(ask(&mut f, tmp_only, op, 0, b"home/memo", b"tmp/mine", 0) < 0);
            assert!(ask(&mut f, tmp_only, op, 0, b"tmp/own", b"root/mine", 0) < 0);
        }
        assert_eq!(f.inode(b"tmp/mine", 0), Err(LOWER));
        // The image's files: to look at, never to change or copy up.
        assert_eq!(f.open(tmp_only, 0, b"etc/hosts", O_RDONLY).result, LOWER);
        assert_eq!(f.open(tmp_only, 0, b"etc", O_CREAT | O_RDWR).result, EROFS);
        assert_eq!(
            f.open(tmp_only, 0, b"tmp/to-etc", O_CREAT | O_RDWR).result,
            EROFS
        );
        let copy = f.ask(tmp_only, Op::Mkdir, 0, COPY_UP, 0, b"etc", b"", 0);
        assert_eq!(copy.result, EROFS);
        assert_eq!(ask(&mut f, tmp_only, Op::Unlink, 0, b"etc", b"", 0), EROFS);

        // Looking everywhere, changing nothing, by a held description either.
        let memo = f.open(looks, 0, b"home/memo", O_RDONLY).result;
        let own = f.open(looks, 0, b"tmp/own", O_RDONLY).result;
        assert!(memo > 0 && own > 0);
        for held in [memo, own] {
            let chmod = f.ask(looks, Op::Chmod, 0o777, 0, held as u64, b"", b"", 0);
            assert_eq!(chmod.result, EROFS);
        }
        for name in [&b"home/memo"[..], b"tmp/own", b"root/key"] {
            assert_eq!(f.open(looks, 0, name, O_RDWR).result, EROFS);
            assert_eq!(ask(&mut f, looks, Op::Unlink, 0, name, b"", 0), EROFS);
            assert_eq!(ask(&mut f, looks, Op::Truncate, 0, name, b"", 0), EROFS);
            assert_eq!(ask(&mut f, looks, Op::ChmodAt, 0o777, name, b"", 0), EROFS);
            assert_eq!(ask(&mut f, looks, Op::Access, 2, name, b"", 0), EROFS);
            assert_eq!(ask(&mut f, looks, Op::Access, 4, name, b"", 0), 0);
        }
        assert_eq!(
            f.open(looks, 0, b"home/new", O_CREAT | O_RDWR).result,
            EROFS
        );

        // Nothing at all: the image's files only.
        assert_eq!(f.open(nothing, 0, b"tmp/shared", O_RDONLY).result, EACCES);
        assert_eq!(
            f.open(nothing, 0, b"tmp/x", O_CREAT | O_RDWR).result,
            EACCES
        );
        assert_eq!(f.open(nothing, 0, b"usr/bin/env", O_RDONLY).result, LOWER);

        // The others go on as before, also right after a refusal.
        assert!(f.open(CONNECTION, 0, b"home/memo", O_RDWR).result > 0);
        assert!(f.open(OTHER, 0, b"home/made", O_CREAT | O_RDWR).result > 0);
        assert!(f.open(OTHER, 0, b"root/key", O_RDWR).result > 0);
    }
}

/// One request about the open description `handle`.
fn held_request(
    f: &mut Fixture,
    handle: u64,
    op: Op,
    (offset, flags): (u64, u32),
    input: &[u8],
    out: &mut [u8],
) -> Result<i64, isize> {
    let request = WorkspaceRequest {
        header: WorkspaceRequestHeader {
            version: wire::VERSION,
            operation: op as u16,
            subject_pid: SERVER,
            workspace: f.files.identity,
            request_id: 1,
            handle,
            offset,
            flags,
            first_len: 0,
            second_len: 0,
            input_len: input.len() as u32,
            output_limit: out.len() as u32,
            directory: 0,
            other_directory: 0,
        },
        operation: op,
        first: b"",
        second: b"",
        input,
    };
    match f.files.beside(handle) {
        Some(mount) => mount.dispatch(request, out),
        None => f.files.mount.dispatch(request, out),
    }
}

/// msync as the libOS asks it: by the reference its mapping kept.
fn sync(f: &mut Fixture, reference: u64) -> i64 {
    let frame = FilesNameRequestV1 {
        operation: Op::SyncMapped as u32,
        directory: reference,
        ..Default::default()
    };
    let nothing = |_, _, _, _| unreachable!();
    f.files
        .name((CONNECTION, 0), &frame.to_bytes(), nothing)
        .result
}

/// Pages of a file on the disk that programs map: reads and writes see the
/// same bytes, and what a program changed without a call reaches the disk.
#[test]
fn pages_programs_map_are_the_files_own_and_reach_the_disk() {
    use super::super::shared_backend::SharedBackend;
    use kagiroi_vfs::{
        Backend, Match, Name, Stream, Timestamp,
        volume::{RamDevice, Volume},
    };
    let disk = Disk(alloc::sync::Arc::new(spin::Mutex::new(RamDevice::new(256))));
    let volume = Volume::format(disk.clone(), [1; 16], Timestamp(1)).unwrap();
    let mut volume = SharedBackend::new(alloc::boxed::Box::new(volume));
    let mut f = Fixture::new();
    f.files.put_home(home_on(volume.clone(), f.files.identity));
    let opened = f.open(CONNECTION, 0, b"home/memo", O_CREAT | O_RDWR);
    let reference = opened.result as u64;
    let token = f.token_of(opened.result);
    let looking = f.open(CONNECTION, 0, b"home/memo", O_RDONLY);
    let looking = f.token_of(looking.result);
    let node = volume
        .lookup(volume.root(), Name::new(b"memo").unwrap(), Match::Exact)
        .unwrap();
    let write = |f: &mut Fixture, at: u64, bytes: &[u8]| {
        held_request(f, token, Op::Write, (at, 1), bytes, &mut [])
    };
    let map = |f: &mut Fixture, handle: u64, at: u64, len: u64, prot: u32| {
        held_request(
            f,
            handle,
            Op::MapShared,
            (at, prot),
            &len.to_le_bytes(),
            &mut [],
        )
    };
    let bytes = |f: &mut Fixture, at: u64| {
        let mut out = [0; 5];
        held_request(f, looking, Op::Read, (at, 1), b"", &mut out).map(|_| out)
    };
    assert_eq!(write(&mut f, 0, &[b'a'; 6000]), Ok(6000));

    // Only as the file was opened, and only pages it has.
    assert_eq!(map(&mut f, looking, 0, 4096, 3), Err(-abi::errno::EACCES));
    assert_eq!(map(&mut f, token, 8192, 4096, 3), Err(-abi::errno::ENXIO));
    assert_eq!(map(&mut f, token, 100, 4096, 3), Err(-abi::errno::EINVAL));
    let key = map(&mut f, token, 0, 8192, 1).unwrap();
    assert_eq!(map(&mut f, looking, 4096, 100, 1), Ok(key));
    assert_eq!(volume.lent_files(), 1);

    // A program's change, seen by a read, before it is on the disk.
    let on_disk = |at: u64| {
        let mut again = Volume::mount(disk.clone()).unwrap();
        let mut out = [0; 5];
        again.read(node, Stream::Data, at, &mut out).unwrap();
        out
    };
    volume.sync().unwrap();
    volume.poke(node, 4094, b"mine!");
    assert_eq!(bytes(&mut f, 4094), Ok(*b"mine!"));
    assert_eq!(&on_disk(4094), b"aaaaa");
    assert_eq!(sync(&mut f, reference), 0);
    assert_eq!(&on_disk(4094), b"mine!");
    assert_eq!(sync(&mut f, 0), -(abi::errno::EINVAL as i64));
    assert_eq!(sync(&mut f, reference + 77), -(abi::errno::EBADF as i64));

    // A write is in the pages, one past the end leaves zeros between, and a
    // shorter file does not get its old bytes back.
    assert_eq!(write(&mut f, 4096, b"write"), Ok(5));
    assert_eq!(bytes(&mut f, 4096), Ok(*b"write"));
    volume.poke(node, 7000, b"stray");
    assert_eq!(write(&mut f, 7990, b"far"), Ok(3));
    assert_eq!(bytes(&mut f, 7000), Ok([0; 5]));
    assert_eq!(
        held_request(&mut f, token, Op::Truncate, (4097, 0), b"", &mut []),
        Ok(0)
    );
    assert_eq!(
        held_request(&mut f, token, Op::Truncate, (8192, 0), b"", &mut []),
        Ok(0)
    );
    assert_eq!(bytes(&mut f, 4096), Ok(*b"w\0\0\0\0"));

    // fsync takes what was changed along; so does the last look once no
    // program has the pages (the double says so at once).
    volume.poke(node, 10, b"fsync");
    assert_eq!(
        held_request(&mut f, token, Op::Sync, (0, 0), b"", &mut []),
        Ok(0)
    );
    assert_eq!(&on_disk(10), b"fsync");
    volume.poke(node, 20, b"later");
    volume.settle(Timestamp(2));
    volume.sync().unwrap();
    assert_eq!(&on_disk(20), b"later");
    assert_eq!(volume.lent_files(), 0);
    assert_eq!(bytes(&mut f, 20), Ok(*b"later"));
}

/// The same for a file of `/tmp`, which has no disk below it.
#[test]
fn pages_of_a_temporary_file_are_shared_until_the_last_close() {
    let mut f = Fixture::new();
    let opened = f.open(CONNECTION, 0, b"tmp/shared", O_CREAT | O_RDWR);
    let token = f.token_of(opened.result);
    let write = held_request(&mut f, token, Op::Write, (0, 1), b"before", &mut []);
    assert_eq!(write, Ok(6));
    let len = 4096u64.to_le_bytes();
    let mapped = held_request(&mut f, token, Op::MapShared, (0, 3), &len, &mut []);
    assert!(mapped.is_ok_and(|key| key > 0), "{mapped:?}");
    assert_eq!(
        held_request(&mut f, token, Op::Write, (0, 1), b"after!", &mut []),
        Ok(6)
    );
    assert_eq!(sync(&mut f, opened.result as u64), 0);
    let again = f.open(CONNECTION, 0, b"tmp/shared", O_RDONLY);
    let again = f.token_of(again.result);
    f.files.retire(token);
    let mut out = [0; 6];
    assert_eq!(
        held_request(&mut f, again, Op::Read, (0, 1), b"", &mut out),
        Ok(6)
    );
    assert_eq!(&out, b"after!");
}

/// inotify.
mod watch;

#[test]
fn a_merged_directory_has_one_cursor_and_never_exposes_a_hidden_or_replaced_name() {
    let root = boot::Node {
        parent: 0,
        name: b"",
        kind: boot::KIND_DIR,
        archive: true,
        mode: 0o40755,
        uid: 0,
        gid: 0,
        size: 0,
        ino: 1,
        link: b"",
    };
    let dir = boot::Node {
        name: b"etc",
        ino: 2,
        ..root
    };
    let file = boot::Node {
        parent: 1,
        name: b"gone",
        kind: boot::KIND_FILE,
        mode: 0o100644,
        ino: 3,
        ..root
    };
    let nodes = [
        root,
        dir,
        file,
        boot::Node {
            name: b"kept",
            ino: 4,
            ..file
        },
        boot::Node {
            name: b"same",
            ino: 5,
            ..file
        },
    ];
    let len = boot::bytes_needed(&nodes).unwrap();
    let mut storage = vec![0u64; len.div_ceil(8)];
    let base = storage.as_mut_ptr().cast::<u8>();
    // SAFETY: storage remains the owner and outlives the fixture.
    let bytes = unsafe { core::slice::from_raw_parts_mut(base, len) };
    boot::write(&nodes, bytes).unwrap();
    let mut f = Fixture::new();
    // SAFETY: the complete index remains in the aligned allocation above.
    f.files.mount.boot = Some(unsafe { View::new(base, len) }.unwrap());
    f.facts = COPY_UP;
    assert_eq!(
        f.ask(CONNECTION, Op::Mkdir, 0, 0o755, 0, b"etc", b"", 0)
            .result,
        0
    );
    assert!(f.open(CONNECTION, 0, b"etc/same", O_RDWR | O_CREAT).result > 0);
    f.facts = WHITEOUT;
    assert_eq!(
        f.ask(CONNECTION, Op::Unlink, 0, 0, 0, b"etc/gone", b"", 0)
            .result,
        0
    );
    f.facts = 0;
    let mut opened = Vec::new();
    for _ in 0..17 {
        let token = f.open(CONNECTION, 0, b"etc", O_RDONLY | O_DIRECTORY).result;
        assert!(token > 0);
        opened.push(f.token_of(token));
    }
    let list = |f: &mut Fixture, token| {
        let (n, row) = f.transfer(Op::List, token, b"", 24);
        assert_eq!(n, 24);
        let len = row[19..].iter().position(|v| *v == 0).unwrap();
        let name = row[19..19 + len].to_vec();
        let ino = u64::from_le_bytes(row[..8].try_into().unwrap());
        (name, ino)
    };
    let token = opened[16];
    assert_eq!(list(&mut f, token).0, b".");
    assert_eq!(
        list(&mut f, token),
        (b"..".to_vec(), boot::path_inode(b"/"))
    );
    let (name, ino) = list(&mut f, token);
    assert_eq!(name, b"same");
    assert_eq!(Ok(ino), f.inode(b"etc/same", 0));
    assert_eq!(list(&mut f, token), (b"kept".to_vec(), 4));
    assert_eq!(f.transfer(Op::List, token, b"", 24).0, 0);
    assert_eq!(list(&mut f, opened[0]).0, b".");
}
