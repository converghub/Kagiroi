//! inotify from a program's request to the event in its channel, over a
//! channel that keeps the records in memory.
use super::*;
use crate::server::{shared_backend::SharedBackend, watch::Watches, watch_wire::*};
use abi::{channel as wire, withheld};
use kagiroi_vfs::{
    Timestamp,
    volume::{RamDevice, Volume},
};
use libos_common::ipc::channel::Channels;
use std::{cell::RefCell, collections::VecDeque, string::String};

const EACCES: i64 = -(abi::errno::EACCES as i64);
const EBADF: i64 = -(abi::errno::EBADF as i64);
const EINVAL: i64 = -(abi::errno::EINVAL as i64);
const ENOSPC: i64 = -(abi::errno::ENOSPC as i64);
const QUEUE: usize = 64 << 10;

#[derive(Default)]
struct End {
    word: u32,
    record_limit: usize,
    asked: VecDeque<u64>,
    told: VecDeque<Vec<u8>>,
}

std::thread_local! {
    static ENDS: RefCell<Vec<End>> = const { RefCell::new(Vec::new()) };
}

fn queued(end: &End) -> usize {
    end.told.iter().map(Vec::len).sum()
}

/// The Kernel's channels, as far as inotify asks for them.
fn channel<const LIMIT_RECORDS: bool>(_: usize, a: [usize; 6]) -> isize {
    ENDS.with(|ends| {
        let mut ends = ends.borrow_mut();
        // SAFETY: the pointers of this very call, which outlive it.
        unsafe {
            match a[0] as u64 {
                wire::OP_OFFER_V1 => {
                    let offer = &*(a[3] as *const wire::OfferV1);
                    ends.push(End {
                        word: (offer.words >> 32) as u32,
                        record_limit: if LIMIT_RECORDS {
                            offer.records as usize
                        } else {
                            usize::MAX
                        },
                        ..End::default()
                    });
                    ends.len() as isize - 1
                }
                wire::OP_SEND_V1 => {
                    let end = &mut ends[a[1]];
                    if end.told.len() >= end.record_limit || queued(end) + a[3] > QUEUE {
                        return -abi::poll_arm::WOULD_BLOCK_V1;
                    }
                    let raw = core::slice::from_raw_parts(a[2] as *const u8, a[3]);
                    end.told.push_back(raw.to_vec());
                    a[3] as isize
                }
                wire::OP_RECV_V1 => {
                    let Some(proof) = ends[a[1]].asked.pop_front() else {
                        return -abi::poll_arm::WOULD_BLOCK_V1;
                    };
                    (a[2] as *mut [u8; 8]).write(proof.to_le_bytes());
                    (*(a[5] as *mut wire::RecvInfoV1)).flags = wire::RECV_RECORD_V1;
                    8
                }
                wire::OP_QUERY_V1 => {
                    let info = &mut *(a[2] as *mut wire::QueryV1);
                    info.room = (QUEUE - queued(&ends[a[1]])) as u64;
                    info.peer = wire::PEER_HELD_V1;
                    0
                }
                _ => -abi::errno::EINVAL,
            }
        }
    })
}

impl Fixture {
    /// A fixture with a home on a disk, whose channels are the ones above.
    fn watching() -> Self {
        // Exercise the byte limit independently of the number of records.
        Self::with_channels(Channels(channel::<false>))
    }

    fn with_channels(channels: Channels) -> Self {
        let disk = Disk(alloc::sync::Arc::new(spin::Mutex::new(RamDevice::new(256))));
        let volume = Volume::format(disk, [1; 16], Timestamp(1)).unwrap();
        let volume = SharedBackend::new(alloc::boxed::Box::new(volume));
        ENDS.with(|ends| ends.borrow_mut().clear());
        let mut f = Self::new();
        f.files.watches = Watches::new(channels);
        f.files.put_home(home_on(volume, f.files.identity));
        f
    }

    fn call(
        &mut self,
        group: u64,
        asked: u64,
        flags: u32,
        mode: u64,
        file: u64,
        name: &[u8],
    ) -> i64 {
        let request = FilesNameRequestV1 {
            operation: Op::Link as u32,
            flags,
            mode,
            directory: file,
            other_directory: asked,
            first_len: name.len() as u32,
            second_len: NAME.len() as u32,
            output_limit: 0,
            reserved: 0,
        };
        let frame = [&request.to_bytes()[..], name, NAME].concat();
        self.files.name((group, 0), &frame, |_, _, _, _| 0).result
    }

    /// inotify_init1: the end's index, which here is its slot too.
    fn inotify(&mut self) -> usize {
        let mut key = [b'k'; KEY_BYTES];
        key[0] = KEY;
        assert_eq!(self.call(CONNECTION, asked(INIT, 0), 0, 9, 0, &key), 0);
        ENDS.with(|ends| {
            let ends = ends.borrow();
            let end = ends.len() - 1;
            assert_eq!(slot_of(ends[end].word), Some(end));
            end
        })
    }

    /// inotify_add_watch by `group`, which holds the inotify.
    fn add(&mut self, group: u64, inotify: usize, name: &[u8], mask: u32) -> i64 {
        ENDS.with(|ends| ends.borrow_mut()[inotify].asked.push_back(77));
        let asked = asked(ADD, inotify);
        let file = self.open(group, 0, name, O_RDONLY).result;
        if file == LOWER {
            let name = [b"/", name].concat();
            return self.call(group, asked, mask, 77, 0, &name);
        }
        assert!(file > 0, "{file}");
        let wd = self.call(group, asked, mask, 77, file as u64, b"");
        let token = self.token_of(file);
        self.files.retire(token);
        wd
    }

    fn remove(&mut self, inotify: usize, wd: i64) -> i64 {
        ENDS.with(|ends| ends.borrow_mut()[inotify].asked.push_back(78));
        self.call(CONNECTION, asked(REMOVE, inotify), wd as u32, 78, 0, b"")
    }

    fn done(&mut self, op: Op, flags: u32, name: &[u8], other: &[u8]) {
        let answer = self.ask(OTHER, op, flags, 0o700, 0, name, other, 0);
        assert_eq!(answer.result, 0, "{op:?} {}", name.escape_ascii());
    }

    /// Another program opens `name`, writes to it and closes it.
    fn written(&mut self, name: &[u8]) {
        let opened = self.open(OTHER, 0, name, O_CREAT | O_RDWR).result;
        assert!(opened > 0, "{opened}");
        let token = self.token_of(opened);
        let header = WorkspaceRequestHeader {
            version: wire_version(),
            operation: Op::Write as u16,
            subject_pid: SERVER,
            workspace: self.files.identity,
            request_id: 1,
            handle: token,
            offset: 0,
            flags: 1,
            first_len: 0,
            second_len: 0,
            input_len: 1,
            output_limit: 0,
            directory: 0,
            other_directory: 0,
        };
        let request = WorkspaceRequest {
            header,
            operation: Op::Write,
            first: b"",
            second: b"",
            input: b"x",
        };
        let wrote = match self.files.beside(token) {
            Some(home) => home.dispatch(request, &mut []),
            None => self.files.mount.dispatch(request, &mut []),
        };
        assert_eq!(wrote, Ok(1));
        self.files.retire(token);
        self.files.watches.round();
    }
}

fn wire_version() -> u16 {
    abi::linux_workspace::VERSION
}

/// What the program reads from its inotify: `wd mask cookie? name`.
fn heard(f: &mut Fixture, inotify: usize) -> String {
    let mut all = Vec::new();
    loop {
        let raw = ENDS.with(|ends| core::mem::take(&mut ends.borrow_mut()[inotify].told));
        if raw.is_empty() {
            break;
        }
        all.extend(raw);
        f.files.watches.round();
    }
    describe_events(all)
}

fn describe_events(all: Vec<Vec<u8>>) -> String {
    let mut cookies = Vec::new();
    let mut text = Vec::new();
    for raw in all {
        let word = |at: usize| u32::from_le_bytes(raw[at..at + 4].try_into().unwrap());
        assert_eq!(raw.len(), HEAD + word(12) as usize);
        let names = [
            (IN_MODIFY, "modify"),
            (IN_ATTRIB, "attrib"),
            (IN_CLOSE_WRITE, "close"),
            (IN_MOVED_FROM, "from"),
            (IN_MOVED_TO, "to"),
            (IN_CREATE, "create"),
            (IN_DELETE, "delete"),
            (IN_DELETE_SELF, "gone"),
            (IN_MOVE_SELF, "moved"),
            (IN_Q_OVERFLOW, "overflow"),
            (IN_IGNORED, "ignored"),
        ];
        let is_directory = word(4) & IN_ISDIR != 0;
        let (_, what) = names
            .iter()
            .find(|(mask, _)| *mask == word(4) & !IN_ISDIR)
            .unwrap();
        if word(8) != 0 {
            cookies.push(word(8));
        }
        let name = raw[HEAD..].split(|byte| *byte == 0).next().unwrap();
        text.push(std::format!(
            "{}{what}{}{}",
            word(0) as i32,
            if is_directory { "/" } else { "" },
            std::str::from_utf8(name).unwrap()
        ));
    }
    // The two halves of a rename have the same number, no two renames.
    assert!(cookies.chunks(2).all(|pair| pair[0] == pair[1]));
    text.join(" ")
}

/// Another program's work in a folder, on the overlay and on the disk's home,
/// as Linux tells it to a watch on the folder and to one on a file.
#[test]
fn what_another_program_does_reaches_the_watches_on_the_folder_and_the_file() {
    for top in [&b"tmp"[..], b"home"] {
        let mut f = Fixture::watching();
        let at = |name: &[u8]| [top, b"/dir/", name].concat();
        f.done(Op::Mkdir, 0, &[top, b"/dir"].concat(), b"");
        f.written(&at(b"a"));
        let inotify = f.inotify();
        assert_eq!(
            f.add(CONNECTION, inotify, &[top, b"/dir"].concat(), EVENTS),
            1
        );
        assert_eq!(f.add(CONNECTION, inotify, &at(b"a"), EVENTS), 2);
        assert_eq!(heard(&mut f, inotify), "");

        f.written(&at(b"a"));
        assert_eq!(heard(&mut f, inotify), "1modifya 2modify 1closea 2close");
        f.done(Op::ChmodAt, 0o600, &at(b"a"), b"");
        assert_eq!(heard(&mut f, inotify), "1attriba 2attrib");
        f.written(&at(b"b"));
        assert_eq!(heard(&mut f, inotify), "1createb 1modifyb 1closeb");
        // An editor's save: the new file takes the old one's name.
        f.done(Op::Rename, 0, &at(b"b"), &at(b"a"));
        assert_eq!(heard(&mut f, inotify), "1fromb 1toa 2attrib 2gone 2ignored");
        f.done(Op::Mkdir, 0, &at(b"d"), b"");
        assert_eq!(f.add(CONNECTION, inotify, &at(b"d"), EVENTS), 3);
        f.done(Op::Rename, 0, &at(b"d"), &at(b"e"));
        f.done(Op::Unlink, 0x200, &at(b"e"), b"");
        f.done(Op::Unlink, 0, &at(b"a"), b"");
        assert_eq!(
            heard(&mut f, inotify),
            "1create/d 1from/d 1to/e 3moved 1delete/e 3gone 3ignored 1deletea"
        );
        // Nothing more once the watch is taken away.
        assert_eq!(f.remove(inotify, 1), 0);
        assert_eq!(f.remove(inotify, 1), EINVAL);
        f.written(&at(b"a"));
        assert_eq!(heard(&mut f, inotify), "1ignored");
    }
}

/// A file only the boot archive has is watched too: through the copy a write
/// makes of it, and until it is removed.
#[test]
fn a_file_of_the_boot_archive_is_watched_by_its_name_until_it_is_copied() {
    let mut f = Fixture::watching();
    let inotify = f.inotify();
    f.facts = 0;
    assert_eq!(f.add(CONNECTION, inotify, b"etc", EVENTS), 1);
    assert_eq!(f.add(CONNECTION, inotify, b"etc/hosts", EVENTS), 2);
    assert_eq!(f.add(CONNECTION, inotify, b"etc/motd", EVENTS), 3);
    f.facts = COPY_UP;
    f.done(Op::Mkdir, 0, b"etc", b"");
    let copy = f.open(OTHER, 0, b"etc/hosts", O_CREAT | O_EXCL | 1).result;
    let copy = f.token_of(copy);
    f.files.retire(copy);
    assert_eq!(heard(&mut f, inotify), "");
    f.written(b"etc/hosts");
    assert_eq!(
        heard(&mut f, inotify),
        "1modifyhosts 2modify 1closehosts 2close"
    );
    // A save over one of them, as an editor does it, and an unlink.
    assert_eq!(f.add(CONNECTION, inotify, b"etc/conf", EVENTS), 4);
    f.facts = NEW;
    f.written(b"etc/new");
    heard(&mut f, inotify);
    f.done(Op::Rename, 0, b"etc/new", b"etc/conf");
    assert_eq!(
        heard(&mut f, inotify),
        "1fromnew 1toconf 4attrib 4gone 4ignored"
    );
    f.facts = WHITEOUT;
    f.done(Op::Unlink, 0, b"etc/motd", b"");
    assert_eq!(heard(&mut f, inotify), "1deletemotd 3attrib 3gone 3ignored");
}

/// The masks' own flags, and who may ask.
#[test]
fn a_watch_is_its_holders_and_only_on_what_that_program_may_read() {
    let mut f = Fixture::watching();
    let inotify = f.inotify();
    f.written(b"tmp/a");
    assert_eq!(f.add(CONNECTION, inotify, b"tmp", IN_DELETE), 1);
    assert_eq!(
        f.add(CONNECTION, inotify, b"tmp", IN_CREATE | IN_MASK_ADD),
        1
    );
    let new = f.add(CONNECTION, inotify, b"tmp", IN_CREATE | IN_MASK_CREATE);
    assert_eq!(new, EEXIST);
    f.written(b"tmp/b");
    f.done(Op::Unlink, 0, b"tmp/b", b"");
    assert_eq!(heard(&mut f, inotify), "1createb 1deleteb");
    f.add(CONNECTION, inotify, b"tmp", IN_CREATE | IN_ONESHOT);
    f.written(b"tmp/c");
    f.written(b"tmp/d");
    assert_eq!(heard(&mut f, inotify), "1createc 1ignored");

    // A file that lost its name is not told of under it, if asked so.
    for (mask, told) in [(EVENTS, "2closec"), (EVENTS | IN_EXCL_UNLINK, "")] {
        f.written(b"tmp/c");
        let held = f.open(OTHER, 0, b"tmp/c", O_RDWR).result;
        let held = f.token_of(held);
        f.done(Op::Unlink, 0, b"tmp/c", b"");
        f.add(CONNECTION, inotify, b"tmp", mask);
        heard(&mut f, inotify);
        f.files.retire(held);
        f.files.watches.round();
        assert_eq!(heard(&mut f, inotify), told);
    }

    // Not without the inotify itself, and not where the program may not look.
    let other = f.inotify();
    let guessed = f.call(OTHER, asked(ADD, other), EVENTS, 5, 0, b"/tmp/a");
    assert_eq!(guessed, EBADF);
    f.confined(OTHER + 1, withheld::HOME | withheld::TMP);
    for name in [&b"/tmp/a"[..], b"/root/lower"] {
        ENDS.with(|ends| ends.borrow_mut()[other].asked.push_back(5));
        let asked = asked(ADD, other);
        assert_eq!(f.call(OTHER + 1, asked, EVENTS, 5, 0, name), EACCES);
    }
}

/// With no other work, a successful refill keeps the server running. A
/// blocked reader must neither keep it spinning nor hold up another reader.
#[test]
fn refilling_inotifies_visits_every_reader_and_reports_only_actual_progress() {
    let mut f = Fixture::with_channels(Channels(channel::<true>));
    let readers = [f.inotify(), f.inotify()];
    for slot in readers {
        assert_eq!(f.add(CONNECTION, slot, b"tmp", IN_CREATE | IN_DELETE), 1);
    }
    let limit = wire::MAX_RECORDS_V1 as usize;
    for _ in 0..limit / 2 + 1 {
        f.done(Op::Mkdir, 0, b"tmp/d", b"");
        f.done(Op::Unlink, 0x200, b"tmp/d", b"");
    }
    let server = crate::server::LinuxCompatServer::new(SERVER, Default::default());
    *server.files.lock() = Some(f.files);
    let idle = Err(crate::Error::WouldBlock);
    let read_one = |slot: usize| {
        ENDS.with(|ends| {
            let end = &mut ends.borrow_mut()[slot];
            assert_eq!(end.told.len(), limit);
            end.told.pop_front().unwrap();
        });
    };
    assert_eq!(server.serve_files_once(), idle);
    for slot in readers {
        read_one(slot);
    }
    assert_eq!(server.serve_files_once(), Ok(()));
    assert_eq!(server.serve_files_once(), idle);
    read_one(readers[1]);
    assert_eq!(server.serve_files_once(), Ok(()));
    read_one(readers[0]);
    assert_eq!(server.serve_files_once(), Ok(()));
    assert_eq!(server.serve_files_once(), idle);
}

#[test]
fn a_slow_inotify_reader_gets_one_overflow_after_the_last_kept_record() {
    let mut f = Fixture::with_channels(Channels(channel::<true>));
    assert!(!f.files.watches.round());
    let slot = f.inotify();
    assert_eq!(f.add(CONNECTION, slot, b"tmp", IN_CREATE | IN_DELETE), 1);
    for _ in 0..6000 {
        f.done(Op::Mkdir, 0, b"tmp/o", b"");
        f.done(Op::Unlink, 0x200, b"tmp/o", b"");
    }
    // Read what is available without running the server in the reader.
    let read =
        || ENDS.with(|ends| describe_events(ends.borrow_mut()[slot].told.drain(..).collect()));
    let records = wire::MAX_RECORDS_V1 as usize;
    let batch = "1create/o 1delete/o ".repeat(records / 2);
    assert_eq!(read(), batch.trim_end());
    assert_eq!(read(), "");
    for i in 0..(256 << 10) / 32 / records {
        assert!(f.files.watches.round());
        if i == 0 {
            // Room in the backlog, but the loss marker has yet to be sent.
            f.done(Op::Mkdir, 0, b"tmp/during", b"");
        }
        assert_eq!(read(), batch.trim_end());
    }
    assert!(f.files.watches.round());
    assert_eq!(read(), "-1overflow");
    assert!(!f.files.watches.round());
    f.done(Op::Mkdir, 0, b"tmp/after", b"");
    assert_eq!(heard(&mut f, slot), "1create/after");
}

/// Past what is kept for a reader that does not read, one event says so, and
/// what happens after it was read arrives again.
#[test]
fn a_full_inotify_says_once_that_events_are_lost_and_watches_have_a_limit() {
    let mut f = Fixture::watching();
    let inotify = f.inotify();
    assert_eq!(f.add(CONNECTION, inotify, b"tmp", IN_CREATE | IN_DELETE), 1);
    for _ in 0..8000 {
        f.done(Op::Mkdir, 0, b"tmp/d", b"");
        f.done(Op::Unlink, 0x200, b"tmp/d", b"");
    }
    let told = heard(&mut f, inotify);
    assert!(told.starts_with("1create/d 1delete/d "));
    assert!(told.ends_with(" -1overflow"));
    assert_eq!(told.matches("overflow").count(), 1);
    // 64 KiB in the channel and 256 KiB here.
    assert_eq!(told.split(' ').count(), (64 + 256) * 1024 / 32 + 1);
    f.done(Op::Mkdir, 0, b"tmp/d", b"");
    assert_eq!(heard(&mut f, inotify), "1create/d");

    f.facts = 0;
    let watches = (0..9000)
        .map(|n| std::format!("etc/{n}"))
        .take_while(|name| f.add(CONNECTION, inotify, name.as_bytes(), EVENTS) > 0)
        .count();
    assert_eq!(watches, 8191);
    assert_eq!(f.add(CONNECTION, inotify, b"etc/more", EVENTS), ENOSPC);
}

/// truncate of a name, on the overlay and on the disk's home: the file is cut
/// or grown, its watch hears it, and what Linux refuses is refused.
#[test]
fn a_file_is_cut_by_its_name_or_refused_as_linux_does() {
    let errno = |errno: isize| -(errno as i64);
    // What the overlay lacks may be the boot archive's.
    for (top, missing) in [(&b"tmp"[..], LOWER), (b"home", ENOENT)] {
        let mut f = Fixture::watching();
        let at = |name: &[u8]| [top, b"/", name].concat();
        let cut = |f: &mut Fixture, name: &[u8], length: i64| {
            let (high, low) = ((length >> 32) as u32, length as u64 & 0xffff_ffff);
            f.ask(OTHER, Op::Truncate, high, low, 0, &at(name), b"", 0)
                .result
        };
        f.written(&at(b"a"));
        f.done(Op::SymlinkAt, 0, &at(b"link"), b"a");
        let inotify = f.inotify();
        f.add(CONNECTION, inotify, &at(b"a"), EVENTS);
        for length in [5000, 0] {
            assert_eq!(cut(&mut f, b"link", length), 0);
            let stat = f.ask(OTHER, Op::StatAt, 0, 0, 0, &at(b"a"), b"", 128);
            assert_eq!(stat.data[48..56], length.to_le_bytes());
            assert_eq!(heard(&mut f, inotify), "1modify");
        }
        assert_eq!(cut(&mut f, b"a", -1), EINVAL);
        assert_eq!(cut(&mut f, b"a", 1 << 45), errno(27));
        assert_eq!(cut(&mut f, b"none", 0), missing);
        assert_eq!(cut(&mut f, b".", 0), errno(abi::errno::EISDIR));
        f.done(Op::Mkfifo, 0, &at(b"pipe"), b"");
        assert_eq!(cut(&mut f, b"pipe", 0), EINVAL);
        f.done(Op::ChmodAt, 0o400, &at(b"a"), b"");
        heard(&mut f, inotify);
        assert_eq!(cut(&mut f, b"a", 0), EACCES);
        assert_eq!(heard(&mut f, inotify), "");
    }
}

/// A pipe of the shared files: everyone who may open it is told the same
/// secret to meet under, no two pipes have one, and nothing stays open here.
#[test]
fn the_openers_of_a_pipe_are_told_one_secret_to_meet_under() {
    let mut f = Fixture::watching();
    let mut numbers = Vec::new();
    for name in [&b"tmp/a"[..], b"tmp/b", b"home/a"] {
        let inotify = f.inotify();
        f.add(CONNECTION, inotify, &name[..name.len() - 2], EVENTS);
        f.done(Op::Mkfifo, 0, name, b"");
        let ends = [(CONNECTION, O_RDONLY), (OTHER, 1), (OTHER, O_RDWR)].map(|(group, flags)| {
            let answer = f.open(group, 0, name, flags);
            assert_eq!(answer.result, ring::RESULT_FIFO_V1);
            answer.data
        });
        assert!(ends[0] == ends[1] && ends[0] == ends[2]);
        numbers.push(ends[0].clone());
        assert_eq!(
            heard(&mut f, inotify),
            std::format!("1create{}", name[name.len() - 1] as char)
        );
        let again = f.ask(OTHER, Op::Mkfifo, 0, 0o600, 0, name, b"", 0);
        assert_eq!(again.result, EEXIST);
        f.done(Op::ChmodAt, 0o400, name, b"");
        assert_eq!(f.open(OTHER, 0, name, 1).result, EACCES);
    }
    assert!(numbers[0] != numbers[1] && numbers[0] != numbers[2]);
    assert_eq!(f.files.mount.open_descriptions(), 0);
}

/// Only a program that may bind or connect is told a socket's secret. It
/// goes with the socket through a rename, and a new socket has another one.
#[test]
fn a_sockets_secret_is_told_to_those_who_may_connect_and_to_nobody_else() {
    let mut f = Fixture::watching();
    let ask = |f: &mut Fixture, group, op, name: &[u8]| f.ask(group, op, 0, 0o600, 0, name, b"", 0);
    let bound = ask(&mut f, CONNECTION, Op::BindSocket, b"tmp/s");
    assert_eq!(
        (bound.result, bound.data.len()),
        (0, wire::KEY_SECRET_BYTES_V1)
    );
    let met = ask(&mut f, OTHER, Op::ConnectSocket, b"tmp/s");
    assert!(met.result == 0 && met.data == bound.data);
    f.confined(OTHER + 1, withheld::TMP);
    f.confined(OTHER + 2, withheld::TMP_WRITE);
    for (group, refused) in [
        (OTHER + 1, EACCES),
        (OTHER + 2, -(abi::errno::EROFS as i64)),
    ] {
        let answer = ask(&mut f, group, Op::ConnectSocket, b"tmp/s");
        assert_eq!((answer.result, answer.data.len()), (refused, 0));
    }
    assert_eq!(
        f.ask(OTHER, Op::Rename, 0, 0, 0, b"tmp/s", b"tmp/t", 0)
            .result,
        0
    );
    assert!(ask(&mut f, OTHER, Op::ConnectSocket, b"tmp/t").data == bound.data);
    f.done(Op::ChmodAt, 0o400, b"tmp/t", b"");
    let answer = ask(&mut f, OTHER, Op::ConnectSocket, b"tmp/t");
    assert_eq!((answer.result, answer.data.len()), (EACCES, 0));
    f.done(Op::Unlink, 0, b"tmp/t", b"");
    let again = ask(&mut f, OTHER, Op::BindSocket, b"tmp/t");
    assert!(again.result == 0 && again.data != bound.data);
}

#[test]
fn overlay_socket_needs_its_parent_and_keeps_its_identity_across_rename() {
    let mut f = Fixture::watching();
    let original = b"usr/lib/service";
    let moved = b"usr/lib/moved";
    let bind = |f: &mut Fixture, group| {
        f.ask(
            group,
            Op::BindSocket,
            abi::linux_workspace::SOCKET_CREATION_MODE,
            0o600,
            0,
            original,
            b"",
            0,
        )
    };
    let meet =
        |f: &mut Fixture, name: &[u8]| f.ask(OTHER, Op::ConnectSocket, 0, 0, 0, name, b"", 0);

    // A fact about the leaf alone cannot create a parent. The libOS has
    // to confirm and copy up each directory from the boot archive first.
    assert_eq!(bind(&mut f, CONNECTION).result, LOWER);
    f.facts = COPY_UP;
    f.done(Op::Mkdir, 0, b"usr", b"");
    f.done(Op::Mkdir, 0, b"usr/lib", b"");
    f.facts = 0;
    assert_eq!(bind(&mut f, CONNECTION).result, LOWER);
    f.facts = NEW;
    f.confined(OTHER + 1, withheld::SYSTEM_WRITE);
    let denied = bind(&mut f, OTHER + 1);
    assert_eq!(
        (denied.result, denied.data.len()),
        (-(abi::errno::EROFS as i64), 0)
    );
    f.done(Op::ChmodAt, 0o500, b"usr/lib", b"");
    assert_eq!(bind(&mut f, CONNECTION).result, EACCES);
    f.done(Op::ChmodAt, 0o700, b"usr/lib", b"");

    let first = bind(&mut f, CONNECTION);
    assert_eq!(
        (first.result, first.data.len()),
        (0, wire::KEY_SECRET_BYTES_V1)
    );
    assert_eq!(bind(&mut f, OTHER).result, -(abi::errno::EADDRINUSE as i64));
    let inode = f.inode(original, 0).unwrap();
    f.done(Op::Rename, 0, original, moved);
    assert_eq!(f.inode(moved, 0), Ok(inode));
    assert_eq!(meet(&mut f, original).result, LOWER);
    assert!(meet(&mut f, moved).data == first.data);
    f.done(Op::ChmodAt, 0o400, moved, b"");
    let denied = meet(&mut f, moved);
    assert_eq!((denied.result, denied.data.len()), (EACCES, 0));

    // Replay the unlink used when publishing a newly bound name fails.
    let second = bind(&mut f, CONNECTION);
    assert!(second.result == 0 && second.data != first.data);
    f.done(Op::Unlink, 0, original, b"");
    let again = bind(&mut f, OTHER);
    assert!(again.result == 0 && again.data != second.data);
    assert_eq!(f.inode(moved, 0), Ok(inode));
}

#[test]
fn renaming_two_links_to_the_same_inode_leaves_no_whiteout_or_move_event() {
    let mut f = Fixture::watching();
    let src = b"tmp/source";
    let alias = b"tmp/alias";
    f.written(src);
    f.done(Op::Link, 0, src, alias);
    let inode = f.inode(src, 0).unwrap();
    let inotify = f.inotify();
    assert_eq!(f.add(CONNECTION, inotify, b"tmp", EVENTS), 1);
    assert_eq!(f.add(CONNECTION, inotify, src, EVENTS), 2);
    assert_eq!(heard(&mut f, inotify), "");
    for destination in [&src[..], &alias[..]] {
        // The lower layer would show its original file if this name moved.
        f.facts = WHITEOUT;
        assert_eq!(
            f.ask(OTHER, Op::Rename, 1, 0, 0, src, destination, 0)
                .result,
            EEXIST
        );
        f.done(Op::Rename, 0, src, destination);
        f.facts = NEW;
        assert_eq!(f.inode(src, 0), Ok(inode));
        assert_eq!(f.inode(alias, 0), Ok(inode));
        assert_eq!(heard(&mut f, inotify), "");
    }
    f.facts = WHITEOUT;
    f.done(Op::Rename, 0, src, b"tmp/other");
    assert_eq!(f.inode(src, 0), Err(ENOENT));
    assert_eq!(f.inode(alias, 0), Ok(inode));
    assert_eq!(f.inode(b"tmp/other", 0), Ok(inode));
    assert_eq!(heard(&mut f, inotify), "1fromsource 1toother 2moved");
}
