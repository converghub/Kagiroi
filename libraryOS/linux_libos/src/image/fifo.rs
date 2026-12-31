//! FIFOs of a private workspace, or of the files every other program shares,
//! over the Kernel's channels and its table of names (stage U-4,
//! `abi::channel`).
//!
//! The files' server keeps the FIFO's node and checks an open's access
//! (`RESULT_FIFO_V1`: nothing is issued, the answer is the node's secret).
//! Its openers meet here: a FIFO is a one-way channel whose first end
//! receives (a pipe of 64 KiB, `pipe.rs`) and whose second end sends, and
//! the ends are put under keys of the workspace's own table
//! (`PUBLISH_SCOPED_V1`, `OPEN_SCOPED_V1`: the Kernel puts the workspace's
//! identity before them, so no other workspace and no process outside one
//! reaches them). Without a workspace the table is the one its sockets'
//! names are in, where the Kernel asks nobody's leave: the secret in the key
//! is the leave, and a program that only knows a FIFO's number reaches
//! nothing. The secret opens both sides, so a program that may only read a
//! FIFO can also make itself a writing end. A program with changed
//! credentials has no such table (EACCES), as with a socket's name.
//! A key is the side it names, the node's secret, then the side whose ends
//! keep it: every holder publishes its side's two keys from its own end (one
//! names its end, one the peer), so the FIFO is reached while any holder of
//! either side keeps it. The first opener makes the channel under
//! an anchor key, which a second first opener finds taken: it waits and
//! looks again.
//!
//! Linux's meaning is here: an open for reading or writing waits until the
//! other side is open (not O_RDWR, not a non-blocking reader; the wait looks
//! again every 1 to 32 ms, after two seconds every 256, and a reader also
//! stops waiting for bytes a writer queued before it went); a
//! non-blocking writer with no reader is ENXIO; the end is a pipe's (end of
//! file once every writer closed, EPIPE and SIGPIPE once every reader did).
//! An O_RDWR number is a reading end with a writing end of its own kept at a
//! number of this image's, close-on-exec, which its writes use and which
//! makes it a writer (no end of file while it is open). Its exec'd image
//! keeps the reading end only. A one-way stream opened again for both
//! directions (`procself.rs`) is such a number too.
use core::sync::atomic::{AtomicBool, Ordering};

use abi::channel as wire;

use super::files::Secret;
use super::{Global, pipe, svc6_raw};

const NR_CHANNEL: u64 = abi::syscall::SYS_EXO_CHANNEL_V1 as u64;
const NR_CLOSE: u64 = 57;
const NR_FCNTL: u64 = 25;
const F_DUPFD_CLOEXEC: u64 = 1030;
const O_ACCMODE: u64 = 3;
const O_WRONLY: u64 = 1;
const O_RDWR: u64 = 2;
const O_NONBLOCK: u64 = 0x800;
const O_CLOEXEC: u64 = 0x8_0000;
const ENOENT: i64 = 2;
const ENXIO: i64 = 6;
const EAGAIN: i64 = 11;
const EEXIST: i64 = 17;
const EINVAL: i64 = 22;
/// Linux's default pipe capacity.
const CAPACITY: u64 = 64 * 1024;
/// The lowest number an O_RDWR number's own writing end takes.
const HIDDEN_FLOOR: u64 = 768;
/// Looks before an open gives up (some 11 seconds).
const TRIES: u32 = 100;

/// The sides of a FIFO: its reading and its writing end.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Side {
    Read,
    Write,
}

impl Side {
    const fn end(self) -> usize {
        match self {
            Side::Read => 0,
            Side::Write => 1,
        }
    }

    const fn other(self) -> Side {
        match self {
            Side::Read => Side::Write,
            Side::Write => Side::Read,
        }
    }

    const fn right(self) -> u64 {
        match self {
            Side::Read => wire::RIGHT_RECV_V1,
            Side::Write => wire::RIGHT_SEND_V1,
        }
    }
}

/// The key of side `named`'s end, kept by the ends of side `keeper` (2: the
/// anchor a first opener takes), of the node with secret `node`.
fn key(named: Side, keeper: u8, node: &Secret, out: &mut [u8; wire::MAX_KEY_V1]) -> usize {
    let kind = match named {
        Side::Read => wire::KEY_FIFO_READ_V1,
        Side::Write => wire::KEY_FIFO_WRITE_V1,
    };
    let mut name = [keeper; wire::KEY_SECRET_BYTES_V1 + 1];
    name[..wire::KEY_SECRET_BYTES_V1].copy_from_slice(node);
    wire::key_v1(kind, &name, out).unwrap_or(0)
}

const ANCHOR: u8 = 2;

fn keeper(side: Side) -> u8 {
    side.end() as u8
}

/// `flag`, which names the workspace's table, for a program that has one.
fn scoped(flag: u64) -> u64 {
    if super::files::shared() { 0 } else { flag }
}

fn close(fd: u64) {
    svc6_raw(NR_CLOSE, fd, 0, 0, 0, 0, 0);
}

/// A holder of side `side`'s end of node `node` in this table, with flags
/// word `word`, from either side's keys; `-ENOENT` for none.
fn join(side: Side, node: &Secret, word: u32, cloexec: bool) -> i64 {
    let flags = scoped(wire::OPEN_SCOPED_V1) | if cloexec { wire::OPEN_CLOEXEC_V1 } else { 0 };
    for keeper in [keeper(side), keeper(side.other())] {
        let mut k = [0u8; wire::MAX_KEY_V1];
        let n = key(side, keeper, node, &mut k);
        let rc = svc6_raw(
            NR_CHANNEL,
            wire::OP_OPEN_V1,
            k.as_ptr() as u64,
            n as u64,
            flags,
            u64::from(word),
            0,
        );
        if rc != -ENOENT {
            return rc;
        }
    }
    -ENOENT
}

/// Put `side`'s two keys under end `fd` of that side (one names it, one its
/// peer); a key another holder keeps already is left.
fn publish(side: Side, node: &Secret, fd: u64) {
    for named in [side, side.other()] {
        let mut k = [0u8; wire::MAX_KEY_V1];
        let n = key(named, keeper(side), node, &mut k);
        let peer = if named == side {
            0
        } else {
            wire::PUBLISH_PEER_V1
        };
        svc6_raw(
            NR_CHANNEL,
            wire::OP_PUBLISH_V1,
            fd,
            named.right() | peer | scoped(wire::PUBLISH_SCOPED_V1),
            k.as_ptr() as u64,
            n as u64,
            0,
        );
    }
}

/// Whether a first opener holds the anchor of `node` now.
fn anchored(node: &Secret) -> bool {
    let mut k = [0u8; wire::MAX_KEY_V1];
    let n = key(Side::Read, ANCHOR, node, &mut k);
    svc6_raw(
        NR_CHANNEL,
        wire::OP_OPEN_V1,
        k.as_ptr() as u64,
        n as u64,
        wire::OPEN_PROBE_V1 | scoped(wire::OPEN_SCOPED_V1),
        0,
        0,
    ) == 0
}

/// Make the FIFO's channel as its first opener, keeping side `side`'s end:
/// its number, `-EEXIST` when another first opener holds the anchor.
fn make(side: Side, node: &Secret, words: [u32; 2], cloexec: bool) -> i64 {
    let mut ends = [-1i32; 2];
    let mut x3 = wire::RIGHT_RECV_V1 | wire::RIGHT_SEND_V1 << 2;
    if cloexec {
        x3 |= wire::CREATE_CLOEXEC_V1;
    }
    let rc = svc6_raw(
        NR_CHANNEL,
        wire::OP_CREATE_V1,
        CAPACITY,
        0,
        x3,
        ends.as_mut_ptr() as u64,
        wire::create_words_v1(words[0], words[1]),
    );
    if rc != 0 {
        return rc;
    }
    let kept = ends[side.end()] as u64;
    let other = ends[side.other().end()] as u64;
    let mut k = [0u8; wire::MAX_KEY_V1];
    let n = key(Side::Read, ANCHOR, node, &mut k);
    let anchor = svc6_raw(
        NR_CHANNEL,
        wire::OP_PUBLISH_V1,
        kept,
        side.right() | scoped(wire::PUBLISH_SCOPED_V1),
        k.as_ptr() as u64,
        n as u64,
        0,
    );
    if anchor != 0 {
        close(kept);
        close(other);
        return anchor;
    }
    publish(side, node, kept);
    close(other);
    kept as i64
}

/// A pause of a wait for the other side: `ticks` so far. After two seconds
/// nobody is about to come: a look costs more than waiting a little longer.
fn pause(ticks: &mut u32) -> Result<(), i64> {
    let ns = 1_000_000i64 << if *ticks < 64 { (*ticks).min(5) } else { 8 };
    *ticks += 1;
    let time = [0i64, ns];
    let slept = super::signal::sleep(super::signal::NR_NANOSLEEP, time.as_ptr() as u64, 0, 0, 0);
    if slept != 0 { Err(slept) } else { Ok(()) }
}

/// An end of side `side` of node `node`: joined, or made by its first
/// opener. A non-blocking writer with no reader is ENXIO (nothing is made).
fn end_of(side: Side, node: &Secret, words: [u32; 2], cloexec: bool, refuse: bool) -> i64 {
    let mut ticks = 0;
    for _ in 0..TRIES {
        let rc = join(side, node, words[side.end()], cloexec);
        if rc >= 0 {
            publish(side, node, rc as u64);
            return rc;
        }
        if rc != -ENOENT {
            return rc;
        }
        if refuse {
            return -ENXIO;
        }
        if !anchored(node) {
            let rc = make(side, node, words, cloexec);
            if rc != -EEXIST {
                return rc;
            }
        }
        // Another first opener is making it: look again.
        if let Err(errno) = pause(&mut ticks) {
            return errno;
        }
    }
    -EAGAIN
}

/// Whether the other side came: a holder keeps the peer of end `fd`, or
/// (for a reading end) a writer already queued bytes and may have gone (the
/// wait looks again only now and then; a writer that opened and closed
/// without writing between two looks is not seen).
fn other_side(fd: u64) -> Result<bool, i64> {
    pipe::query(fd).map(|q| q.peer & wire::PEER_HELD_V1 != 0 || q.queued != 0)
}

/// openat of the FIFO whose secret is `node` (the server's `RESULT_FIFO_V1`)
/// for `flags`.
/// `mark`: this image's table is the caller's (not a vfork child's).
pub(super) fn open(node: &Secret, flags: u64, mark: bool) -> i64 {
    let access = flags & O_ACCMODE;
    if access == O_ACCMODE {
        return -EINVAL;
    }
    let nonblock = flags & O_NONBLOCK != 0;
    let cloexec = flags & O_CLOEXEC != 0;
    let status = (flags & O_NONBLOCK) as u32;
    let side = if access == O_WRONLY {
        Side::Write
    } else {
        Side::Read
    };
    // The reading end's word says O_RDWR for an O_RDWR number.
    let words = [
        status | access as u32 & O_RDWR as u32,
        status | O_WRONLY as u32,
    ];
    let fd = end_of(side, node, words, cloexec, side == Side::Write && nonblock);
    if fd < 0 {
        return fd;
    }
    let fd = fd as u64;
    let forget = |errno: i64| {
        close(fd);
        errno
    };
    if access == O_RDWR {
        // Its own writing end, at a number of this image's: no wait.
        if mark && let Err(errno) = keep_writer(fd, node) {
            return forget(errno);
        }
    } else if !(side == Side::Read && nonblock) {
        // Wait for the other side (interruptibly); a non-blocking writer
        // that found the keys of a FIFO no reader holds any more is ENXIO.
        let mut ticks = 0;
        loop {
            match other_side(fd) {
                Ok(true) => break,
                Ok(false) if nonblock => return forget(-ENXIO),
                Ok(false) => {}
                Err(errno) => return forget(errno),
            }
            if let Err(errno) = pause(&mut ticks) {
                return forget(errno);
            }
        }
    }
    if mark {
        pipe::set(fd, pipe::END);
    }
    fd as i64
}

/// The writing end of an O_RDWR number `fd`: joined at a number of this
/// image's, close-on-exec, and noted for `fd`.
fn keep_writer(fd: u64, node: &Secret) -> Result<(), i64> {
    let writer = join(Side::Write, node, O_WRONLY as u32, true);
    if writer < 0 {
        return Err(writer);
    }
    publish(Side::Write, node, writer as u64);
    pair(fd, writer)
}

/// Note `writer`, a sending end just opened (or the errno of its open), as
/// the writing end of the read-write number `fd`, at a number of this
/// image's. On failure the writer is closed and `fd` is the caller's.
pub(super) fn pair(fd: u64, writer: i64) -> Result<(), i64> {
    if writer < 0 {
        return Err(writer);
    }
    let writer = writer as u64;
    let high = svc6_raw(NR_FCNTL, writer, F_DUPFD_CLOEXEC, HIDDEN_FLOOR, 0, 0, 0);
    close(writer);
    if high < 0 {
        return Err(high);
    }
    if !with_table(|t| {
        let slot = t.iter_mut().find(|s| s.0 < 0)?;
        *slot = (fd as i32, high as i32);
        Some(())
    })
    .is_some()
    {
        close(high as u64);
        return Err(-(abi::errno::EMFILE as i64));
    }
    Ok(())
}

/// O_RDWR numbers and their own writing ends.
const SLOTS: usize = 16;
/// Zero until `start_tables` (the image's statics start zeroed, see `mod.rs`).
static TABLE: Global<[(i32, i32); SLOTS]> = Global::new([(0, 0); SLOTS]);

/// Every slot free, at the image's entry.
pub(super) fn start_tables() {
    // SAFETY: the single thread at the image's entry.
    unsafe { *TABLE.get() = [(-1, -1); SLOTS] };
}
static LOCK: AtomicBool = AtomicBool::new(false);

fn with_table<R>(f: impl FnOnce(&mut [(i32, i32); SLOTS]) -> R) -> R {
    while LOCK
        .compare_exchange_weak(false, true, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        core::hint::spin_loop();
    }
    // SAFETY: the lock is held.
    let ret = f(unsafe { &mut *TABLE.get() });
    LOCK.store(false, Ordering::Release);
    ret
}

/// After a fork the child is alone: a lock another thread held is free.
pub(super) fn after_fork() {
    LOCK.store(false, Ordering::Release);
}

/// The writing end an O_RDWR number `fd` writes with.
pub(super) fn writer_of(fd: u64) -> Option<u64> {
    with_table(|t| t.iter().find(|s| s.0 == fd as i32).map(|s| s.1 as u64))
}

/// After dup, dup3 or F_DUPFD* of `a` answered `ret`: the copy writes with
/// the same end.
pub(super) fn duplicated(a: u64, ret: i64) {
    if ret < 0 || ret == a as i64 {
        return;
    }
    with_table(|t| {
        let writer = t.iter().find(|s| s.0 == a as i32)?.1;
        let slot = t.iter_mut().find(|s| s.0 < 0)?;
        *slot = (ret as i32, writer);
        Some(())
    });
}

/// Numbers `first..=last` are closed or replaced: a writing end no other
/// O_RDWR number uses is closed too (unless the same call closes it).
pub(super) fn forget_range(first: u64, last: u64) {
    let mut gone = [-1i32; SLOTS];
    with_table(|t| {
        for (i, s) in t.iter_mut().enumerate() {
            if s.0 >= 0 && (first..=last).contains(&(s.0 as u64)) {
                gone[i] = s.1;
                *s = (-1, -1);
            }
        }
        for g in gone.iter_mut() {
            if *g >= 0 && (t.iter().any(|s| s.1 == *g) || (first..=last).contains(&(*g as u64))) {
                *g = -1;
            }
        }
    });
    for g in gone.iter().filter(|g| **g >= 0) {
        close(*g as u64);
    }
}

pub(super) fn forget(fd: u64) {
    forget_range(fd, fd);
}
