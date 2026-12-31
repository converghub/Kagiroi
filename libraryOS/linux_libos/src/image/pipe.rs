//! Pipes over the Kernel's channels (stage U-1, `abi::channel`).
//!
//! pipe2 makes a channel whose first end only receives and whose second end
//! only sends, with a 64 KiB queue into the first. The Kernel keeps the
//! bytes, the holders of each end and the threads armed on them; fork, dup,
//! SCM_RIGHTS and exec carry the ends as any descriptor, so this module keeps
//! no object of its own: per number only whether it is a channel end, and
//! whether a pipe's or an AF_UNIX socket's (`CHANNEL`, shared with
//! `unix.rs`). The kind travels in the end's descriptor flags word, which
//! the Kernel keeps unread: an inherited end is listed at exec and a received
//! one is looked up at its receipt (its class in 674's listing of the own
//! table, which needs no filter ticket), and any other is found when the
//! Kernel answers EINVAL or ENOTSOCK to an ordinary call on it. A channel's
//! query is used only within a call that names its number.
//!
//! Linux's meaning is here: a write of up to `PIPE_BUF` bytes is queued
//! whole or not at all, a longer blocking write goes on until all of it is
//! queued, a receive of nothing from an end whose writers are all gone is
//! end of file, a send to an end whose readers are all gone is EPIPE with
//! SIGPIPE, an operation that cannot move now waits on an arming unless the
//! descriptor is O_NONBLOCK (EAGAIN), lseek is ESPIPE, fstat reports a FIFO,
//! FIONREAD and F_GETPIPE_SZ are answered from the end's query. pipe2 gives
//! the Kernel each end's descriptor flags word (O_RDONLY or O_WRONLY, and
//! O_NONBLOCK), which it keeps unread: fcntl's F_GETFL reports it and the
//! query returns it. An answer for the application's memory is copied by
//! the Kernel (`abi::proc_self::OP_COPY_V1`): a bad address is EFAULT, never
//! a fault of this image.
//!
//! Under a Linux syscall filter the Kernel admits a channel operation only
//! on its judgment of the application's call in the same redirected call
//! (F1): a call from a rewritten site is issued again through the filter
//! first (`patch::judged_call`).
use core::sync::atomic::{AtomicU8, Ordering};

use abi::channel as wire;
use linux_libos::transfer as rules;

use super::eventfd::{self, MAX_NUMBER};
use super::{blocking, svc6_raw};

pub(super) const NR_PIPE2: u64 = 59;
const NR_CHANNEL: u64 = abi::syscall::SYS_EXO_CHANNEL_V1 as u64;
const NR_LSEEK: u64 = 62;
const NR_READV: u64 = 65;
const NR_WRITEV: u64 = 66;
const NR_FSTAT: u64 = 80;
const NR_NEWFSTATAT: u64 = 79;
const NR_STATX: u64 = 291;
const AT_EMPTY_PATH: u64 = 0x1000;
/// `struct statx`'s `stx_mode` (a u16).
const STATX_MODE_AT: u64 = 0x1c;
const NR_IOCTL: u64 = 29;
const FIONREAD: u64 = 0x541b;
const F_SETPIPE_SZ: u64 = 1031;
const F_GETPIPE_SZ: u64 = 1032;
const O_WRONLY: u32 = 1;
const O_NONBLOCK: u64 = 0x800;
const O_CLOEXEC: u64 = 0x8_0000;
const O_DIRECT: u64 = 0x1_0000;
const EPERM: i64 = 1;
const EAGAIN: i64 = 11;
const EINVAL: i64 = 22;
const EPIPE: i64 = 32;
const ESPIPE: i64 = 29;
const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;
/// Linux's `PIPE_BUF`.
const PIPE_BUF: u64 = 4096;
/// Linux's default pipe capacity.
const CAPACITY: u64 = 64 * 1024;
const S_IFMT: u32 = 0o170000;
const S_IFIFO: u32 = 0o010000;
pub(super) const S_IFSOCK: u32 = 0o140000;
const IOV_STACK: usize = 64;

pub(super) const UNKNOWN: u8 = 0;
/// A pipe's end.
pub(super) const END: u8 = 1;
pub(super) const OTHER: u8 = 2;
/// An AF_UNIX socket's end (`unix.rs`), and whether it passes credentials.
pub(super) const STREAM: u8 = 3;
pub(super) const SEQPACKET: u8 = 4;
pub(super) const DGRAM: u8 = 5;
/// An AF_UNIX socket not connected yet, and a listener (`named.rs`, stage
/// U-3); the socket type is in the end's flags word.
pub(super) const UNCONNECTED: u8 = 6;
pub(super) const LISTENER: u8 = 7;
/// A datagram socket's bound receiving end (`named.rs`, stage U-4): each of
/// its records starts with its sender's framed name.
pub(super) const BOUND: u8 = 8;
/// An inotify (`inotify.rs`).
pub(super) const INOTIFY: u8 = 9;
pub(super) const PASSCRED: u8 = 0x80;
/// The socket type in an end's flags word (`unix.rs`; the Kernel keeps the
/// word unread).
pub(super) const WORD_TYPE_MASK: u64 = wire::WORD_TYPE_MASK_V1 as u64;

/// Per number: unknown, a pipe's or a socket's channel end, or known not to
/// be one.
static CHANNEL: [AtomicU8; MAX_NUMBER] = [const { AtomicU8::new(UNKNOWN) }; MAX_NUMBER];

pub(super) fn set(fd: u64, word: u8) {
    if (fd as usize) < MAX_NUMBER {
        CHANNEL[fd as usize].store(word, Ordering::Release);
    }
}

fn word_of(fd: u64) -> u8 {
    if (fd as usize) < MAX_NUMBER {
        CHANNEL[fd as usize].load(Ordering::Acquire)
    } else {
        UNKNOWN
    }
}

/// The number's kind (without the credential mark).
pub(super) fn kind(fd: u64) -> u8 {
    word_of(fd) & !PASSCRED
}

pub(super) fn passcred(fd: u64) -> bool {
    word_of(fd) & PASSCRED != 0
}

fn is_end(fd: u64) -> bool {
    if fd < MAX_NUMBER as u64 {
        return kind(fd) == END;
    }
    // Large public numbers have no cache entry. Ask for the current
    // class on every operation so a close, reuse or exec cannot leave
    // a stale mark. The channel operation still checks the actual end.
    fd <= i32::MAX as u64
        && matches!(record_of(fd), Some((abi::proc_self::CLASS_CHANNEL, flags))
            if kind_of_word(flags) == END)
}

/// The kind an end's flags word names.
pub(super) fn kind_of_word(word: u64) -> u8 {
    if linux_libos::watch::slot_of(word as u32).is_some() {
        return INOTIFY;
    }
    if word as u32 & wire::WORD_STATE_MASK_V1 == wire::WORD_BOUND_V1 {
        return BOUND;
    }
    if word as u32 & wire::WORD_LISTENING_V1 != 0 {
        return LISTENER;
    }
    if word as u32 & wire::WORD_UNCONNECTED_V1 != 0 {
        return UNCONNECTED;
    }
    match (word & WORD_TYPE_MASK) as u32 {
        wire::WORD_STREAM_V1 => STREAM,
        wire::WORD_SEQPACKET_V1 => SEQPACKET,
        wire::WORD_DGRAM_V1 => DGRAM,
        _ => END,
    }
}

/// The Kernel's class and flags word of this process's number `fd`, from
/// 674's listing of the caller's own table: it needs no filter ticket, so a
/// number received under another descriptor's call is known at once (a
/// channel's query is used only within a call naming its number).
pub(super) fn record_of(fd: u64) -> Option<(u16, u64)> {
    let mut raw = [0u8; abi::proc_self::FD_RECORD_BYTES_V1];
    let n = svc6_raw(
        abi::syscall::SYS_EXO_PROC_SELF_V1 as u64,
        abi::proc_self::OP_FDS_V1,
        fd,
        raw.as_mut_ptr() as u64,
        raw.len() as u64,
        0,
        0,
    );
    if n != 1 {
        return None;
    }
    let record = abi::proc_self::FdRecordV1::from_bytes(&raw)?;
    (record.number as u64 == fd).then_some((record.class, u64::from(record.flags)))
}

/// Learn whether `fd` is a channel end (and which) from its class.
pub(super) fn learn(fd: u64) -> u8 {
    let kind = match record_of(fd) {
        Some((abi::proc_self::CLASS_CHANNEL, word)) => kind_of_word(word),
        Some(_) => OTHER,
        None => UNKNOWN,
    };
    set(fd, kind);
    kind
}

/// A fork copies libOS memory separately from the descriptor table. A
/// sibling may have closed or replaced a channel between those snapshots.
/// Only the private child may refresh these slots. Retain the local socket
/// option only on a channel with the same kind in the child's table.
pub(super) fn after_fork() {
    for (index, entry) in CHANNEL.iter().enumerate() {
        let old = entry.load(Ordering::Relaxed);
        if !matches!(old & !PASSCRED, UNKNOWN | OTHER) {
            let current = record_of(index as u64).and_then(|(class, flags)| {
                (class == abi::proc_self::CLASS_CHANNEL).then(|| kind_of_word(flags))
            });
            let word = linux_libos::clone::inherited_channel(old, current, PASSCRED);
            entry.store(word.unwrap_or(UNKNOWN), Ordering::Release);
        }
    }
}

/// The number was closed or replaced.
pub(super) fn forget(fd: u64) {
    set(fd, UNKNOWN);
}

pub(super) fn forget_range(first: u64, last: u64) {
    let mut n = first;
    while n <= last.min(MAX_NUMBER as u64 - 1) {
        forget(n);
        n += 1;
    }
}

/// After dup, dup3 or F_DUPFD* of `a` answered `ret`: a copy of a channel
/// end is one of the same kind (a socket's credential mark included).
pub(super) fn duplicated(a: u64, ret: i64) {
    let word = word_of(a);
    if ret >= 0 && !matches!(word & !PASSCRED, UNKNOWN | OTHER) {
        set(ret as u64, word);
    }
}

pub(super) fn query(fd: u64) -> Result<wire::QueryV1, i64> {
    let mut info = wire::QueryV1::default();
    let rc = svc6_raw(
        NR_CHANNEL,
        wire::OP_QUERY_V1,
        fd,
        (&raw mut info) as u64,
        wire::QUERY_BYTES_V1 as u64,
        0,
        0,
    );
    if rc == 0 { Ok(info) } else { Err(rc) }
}

/// pipe2: a channel, its receiving end first. The Kernel writes both
/// numbers to the application's `fds` (EFAULT before either is published).
/// `mark`: this image's table is the caller's (not a vfork child's).
pub(super) fn create(fds: u64, flags: u64, mark: bool) -> i64 {
    // Packet mode (O_DIRECT) and unknown flags are refused.
    if flags & !(O_NONBLOCK | O_CLOEXEC) != 0 || flags & O_DIRECT != 0 {
        return -EINVAL;
    }
    let mut word = wire::RIGHT_RECV_V1 | wire::RIGHT_SEND_V1 << 2;
    if flags & O_CLOEXEC != 0 {
        word |= wire::CREATE_CLOEXEC_V1;
    }
    let status = (flags & O_NONBLOCK) as u32;
    let words = wire::create_words_v1(status, status | O_WRONLY);
    let rc = svc6_raw(
        NR_CHANNEL,
        wire::OP_CREATE_V1,
        CAPACITY,
        0,
        word,
        fds,
        words,
    );
    if rc != 0 || !mark {
        return rc;
    }
    // SAFETY: the two numbers the Kernel has just written there.
    let pair = unsafe { (fds as *const [i32; 2]).read_unaligned() };
    for fd in pair {
        set(fd as u64, END);
    }
    0
}

/// After an exec: the channel ends the image inherits (the Kernel's listing
/// names their class), each of the kind its flags word names.
pub(super) fn adopt_inherited() {
    let mut raw = [0u8; 16 * abi::proc_self::FD_RECORD_BYTES_V1];
    let mut first = 0u64;
    loop {
        let n = svc6_raw(
            abi::syscall::SYS_EXO_PROC_SELF_V1 as u64,
            abi::proc_self::OP_FDS_V1,
            first,
            raw.as_mut_ptr() as u64,
            raw.len() as u64,
            0,
            0,
        );
        if n <= 0 {
            return;
        }
        for chunk in raw
            .chunks_exact(abi::proc_self::FD_RECORD_BYTES_V1)
            .take(n as usize)
        {
            let Some(record) = abi::proc_self::FdRecordV1::from_bytes(chunk) else {
                return;
            };
            let number = record.number as u64;
            if record.class == abi::proc_self::CLASS_CHANNEL {
                set(number, kind_of_word(u64::from(record.flags)));
            }
            first = number + 1;
        }
        if (n as usize) < 16 {
            return;
        }
    }
}

/// Copy `bytes` to the application's `dst` through the Kernel.
pub(super) fn copy_out(dst: u64, bytes: &[u8]) -> i64 {
    svc6_raw(
        abi::syscall::SYS_EXO_PROC_SELF_V1 as u64,
        abi::proc_self::OP_COPY_V1,
        bytes.as_ptr() as u64,
        dst,
        bytes.len() as u64,
        0,
        0,
    )
}

/// A vfork child's call (its table is its own, the numbers' words its
/// parent's): a pipe it makes, and a transfer on a number the Kernel names
/// a channel end.
pub(super) fn child(nr: u64, a: u64, b: u64, c: u64) -> Option<i64> {
    if nr == NR_PIPE2 {
        return Some(create(a, b, false));
    }
    if !matches!(
        nr,
        eventfd::NR_READ | eventfd::NR_WRITE | NR_READV | NR_WRITEV | NR_LSEEK | NR_FSTAT
    ) || !query(a).is_ok_and(|info| kind_of_word(info.flags) == END)
    {
        return None;
    }
    Some(serve(nr, a, b, c))
}

/// Whether this module answers call `nr` on number `a` now.
pub(super) fn owns(nr: u64, a: u64, b: u64) -> bool {
    let candidate = match nr {
        eventfd::NR_READ | eventfd::NR_WRITE | NR_READV | NR_WRITEV | NR_LSEEK | NR_FSTAT => true,
        NR_IOCTL => b == FIONREAD,
        eventfd::NR_FCNTL => b == F_GETPIPE_SZ || b == F_SETPIPE_SZ,
        _ => false,
    };
    candidate && is_end(a)
}

/// The ordinary call `nr` on `a` answered `ret`: an EINVAL to a transfer,
/// or an ENOTSOCK to a socket call, on a number not known yet may be a
/// channel end this image did not make. Whether it is one (of either kind).
pub(super) fn found(nr: u64, a: u64, ret: i64) -> bool {
    const ENOTSOCK: i64 = 88;
    let transfer = matches!(
        nr,
        eventfd::NR_READ | eventfd::NR_WRITE | NR_READV | NR_WRITEV
    );
    if !(ret == -EINVAL && transfer || ret == -ENOTSOCK && (198..=212).contains(&nr))
        || (a as usize) >= MAX_NUMBER
        || kind(a) != UNKNOWN
    {
        return false;
    }
    learn(a) != OTHER
}

/// A call `owns` took. From a rewritten site (no filter saw it) in a
/// process that may have a Linux syscall filter, the call is issued again
/// through the redirect first: the filter judges every call answered here
/// (lseek's ESPIPE included), and its judgment is the ticket (F1) the
/// channel's operations need.
pub(super) fn call(nr: u64, a: u64, b: u64, c: u64, d: u64, judged: bool) -> i64 {
    if !judged && super::arm::rejudges() {
        return super::patch::judged_call(nr, a, b, c, d, 0, 0);
    }
    serve(nr, a, b, c)
}

fn serve(nr: u64, a: u64, b: u64, c: u64) -> i64 {
    // An O_RDWR FIFO's number writes with its own writing end (`fifo.rs`).
    let sender = super::fifo::writer_of(a).unwrap_or(a);
    match nr {
        eventfd::NR_READ => transfer(a, Dir::Recv, &[[b, c]]),
        eventfd::NR_WRITE => transfer(sender, Dir::Send, &[[b, c]]),
        NR_READV | NR_WRITEV => {
            if c > linux_libos::direct_read::IOV_MAX {
                return -EINVAL;
            }
            let mut iov = [[0u64; 2]; IOV_STACK];
            let n = (c as usize).min(IOV_STACK);
            for (i, slot) in iov[..n].iter_mut().enumerate() {
                // SAFETY: the application's iovec array (a fault is its own).
                *slot = unsafe { ((b + 16 * i as u64) as *const [u64; 2]).read_unaligned() };
            }
            if nr == NR_READV {
                transfer(a, Dir::Recv, &iov[..n])
            } else {
                transfer(sender, Dir::Send, &iov[..n])
            }
        }
        NR_LSEEK => -ESPIPE,
        NR_FSTAT => {
            let ret = super::descriptor::fstat(a, b);
            if ret != 0 {
                return ret;
            }
            // SAFETY: the stat the Kernel just wrote there (st_mode at 16).
            let mode = unsafe { ((b + 16) as *const u32).read_unaligned() };
            copy_out(b + 16, &(mode & !S_IFMT | S_IFIFO).to_ne_bytes())
        }
        NR_IOCTL => match query(a) {
            Ok(info) => copy_out(c, &(info.queued.min(i32::MAX as u64) as i32).to_ne_bytes()),
            Err(errno) => errno,
        },
        _ => match c {
            // F_SETPIPE_SZ: the capacity is fixed at creation.
            size if b == F_SETPIPE_SZ && size > CAPACITY => -EPERM,
            _ => CAPACITY as i64,
        },
    }
}

/// newfstatat or statx of a channel end's empty name (`AT_EMPTY_PATH`, as
/// glibc's fstat issues it): the Kernel's answer with the type of a FIFO or
/// a socket. A terminal's end keeps its own type (`descriptor::fstat`).
pub(super) fn stat_empty_name(
    nr: u64,
    a: u64,
    b: u64,
    c: u64,
    d: u64,
    e: u64,
    judged: bool,
) -> Option<i64> {
    let (flags, mode_at) = match nr {
        NR_NEWFSTATAT => (d, c + 16),
        NR_STATX => (c, e + STATX_MODE_AT),
        _ => return None,
    };
    let socket = matches!(kind(a), STREAM | SEQPACKET | DGRAM | BOUND);
    if !(is_end(a) || socket) || flags & AT_EMPTY_PATH == 0 {
        return None;
    }
    let ifmt = if socket { S_IFSOCK } else { S_IFIFO };
    let ret = super::descriptor::kernel(nr, a, b, c, d, e, 0, judged);
    // SAFETY: the name read for this successful call.
    if ret != 0
        || super::pty::visible(a).is_some()
        || unsafe { (b as *const u8).read_volatile() } != 0
    {
        return Some(ret);
    }
    Some(if nr == NR_STATX {
        // SAFETY: the statx the Kernel has just written there.
        let mode = unsafe { (mode_at as *const u16).read_unaligned() };
        copy_out(
            mode_at,
            &(mode & !(S_IFMT as u16) | ifmt as u16).to_ne_bytes(),
        )
    } else {
        // SAFETY: the stat the Kernel has just written there.
        let mode = unsafe { (mode_at as *const u32).read_unaligned() };
        copy_out(mode_at, &(mode & !S_IFMT | ifmt).to_ne_bytes())
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Dir {
    Recv,
    Send,
}

/// One application transfer over `iov` (buffer, length pairs).
fn transfer(fd: u64, dir: Dir, iov: &[[u64; 2]]) -> i64 {
    let total = iov.iter().fold(0u64, |sum, v| sum.saturating_add(v[1]));
    if dir == Dir::Send && total <= PIPE_BUF && iov.len() > 1 {
        // A short vector is queued whole: gather it first.
        let mut whole = [0u8; PIPE_BUF as usize];
        let mut at = 0usize;
        for v in iov {
            // SAFETY: the application's buffer (a fault is its own).
            unsafe {
                core::ptr::copy_nonoverlapping(
                    v[0] as *const u8,
                    whole.as_mut_ptr().add(at),
                    v[1] as usize,
                );
            }
            at += v[1] as usize;
        }
        return transfer(fd, dir, &[[whole.as_ptr() as u64, total]]);
    }
    let mut done = 0u64;
    for v in iov {
        if v[1] == 0 {
            continue;
        }
        let mut part = 0u64;
        while part < v[1] {
            let (buffer, length) = (v[0] + part, v[1] - part);
            let ret = once(fd, dir, buffer, length, total <= PIPE_BUF, done + part);
            match ret {
                n if n > 0 => {
                    part += n as u64;
                    // A receive returns what it found; a send goes on.
                    if dir == Dir::Recv {
                        return (done + part) as i64;
                    }
                }
                // End of file (or nothing asked).
                0 => return (done + part) as i64,
                errno if done + part != 0 => {
                    // A part went: the call answers it, and a send that then
                    // found no reader still raises SIGPIPE (the dispatch
                    // raises it only for an EPIPE answer).
                    if errno == -EPIPE {
                        blocking::sigpipe();
                    }
                    return (done + part) as i64;
                }
                errno => return errno,
            }
        }
        done += part;
    }
    done as i64
}

/// One operation, waited for while it would block (interruptibly).
fn once(fd: u64, dir: Dir, buffer: u64, length: u64, whole: bool, moved: u64) -> i64 {
    let (op, flag, events) = match dir {
        Dir::Recv => (wire::OP_RECV_V1, 0, POLLIN),
        Dir::Send => (
            wire::OP_SEND_V1,
            u64::from(whole) * wire::SEND_ALL_OR_NOTHING_V1,
            POLLOUT,
        ),
    };
    // One waiter for the whole operation: room that is there but too little
    // for a write queued whole keeps the end writable, and the waiter then
    // sleeps between attempts instead of spinning (`Waiter::wait`).
    let mut waiter = blocking::Waiter::new(fd as i32, events, true);
    loop {
        let ret = svc6_raw(NR_CHANNEL, op, fd, buffer, length, flag, 0);
        match dir {
            Dir::Send => super::epoll::sent(fd, length, whole, ret),
            Dir::Recv if ret > 0 => super::epoll::received(fd, ret as u64),
            Dir::Recv if ret == blocking::WOULD_BLOCK => super::epoll::drained(fd),
            Dir::Recv => {}
        }
        if ret != blocking::WOULD_BLOCK {
            return ret;
        }
        match query(fd) {
            Ok(info) if info.flags & O_NONBLOCK != 0 => return -EAGAIN,
            Ok(_) => {}
            Err(errno) => return errno,
        }
        if let Err(errno) = waiter.wait() {
            return if errno == -rules::EINTR {
                rules::after_signal(moved)
            } else {
                errno
            };
        }
    }
}

/// A single small, checked channel transfer. Avoid the vector gather
/// buffer on the interrupted application's stack.
#[cfg(recovery_diagnostic)]
pub(super) fn observe(fd: u64, send: bool, buf: &mut [u8]) -> i64 {
    let dir = if send { Dir::Send } else { Dir::Recv };
    once(fd, dir, buf.as_mut_ptr() as u64, buf.len() as u64, send, 0)
}
