//! The console (stage STD): standard streams connected to nothing.
//!
//! A process whose spawner put no object at 0, 1 or 2 finds those numbers
//! empty in the Kernel's table. At its start the libOS puts a placeholder
//! there, an empty memfd as under its devices (`random.rs`, `MINOR_CONSOLE`),
//! and answers the numbers as the terminal the Kernel's standard streams
//! were: a read is end of file; a write goes through the Kernel's console
//! op (`abi::proc_self::OP_CONSOLE_V1`) to the output the spawner bound to
//! the process, or to the console device with CR before every LF
//! (`linux_libos::standard_terminal::console`); fstat reports a character
//! device; TCGETS, TCSETS*, TIOCGWINSZ, TIOCSWINSZ and FIONREAD are answered
//! with the process's own termios and window size, which a fork child copies
//! and exec hands over in the eventfd note (`CONSOLE_STATE_ENTRY`);
//! TIOCGPGRP and TIOCSPGRP use the caller's own ids (`OP_GROUP_V1`). poll
//! and epoll see the placeholder, which is always ready. A number the
//! process closes or replaces is no console any more. An end the spawner
//! did put there (a channel's, a terminal's) is never a console.
use core::sync::atomic::{AtomicU32, Ordering};

use abi::proc_self as wire;
use linux_libos::standard_terminal::{Values, console as rules};

use super::{Global, random, svc6};

pub(super) const MINOR_CONSOLE: u8 = 0x7f;
/// `Handed::w` of a word of the console's termios and window size in the
/// exec hand-off note: `r` is its index, `m` the word.
pub(super) const CONSOLE_STATE_ENTRY: i32 = -6;
const STATE_WORDS: usize =
    (abi::linux_termios_defaults::TERMIOS_BYTES + abi::linux_termios_defaults::WINSIZE_BYTES) / 4;
const NR_SELF: u64 = abi::syscall::SYS_EXO_PROC_SELF_V1 as u64;
const NR_DUP3: u64 = 24;
const NR_FCNTL: u64 = 25;
const NR_CLOSE: u64 = 57;
const NR_MEMFD_CREATE: u64 = 279;
const F_GETFD: u64 = 1;
const O_RDONLY: u32 = 0;
const O_WRONLY: u32 = 1;
const EFAULT: i64 = 14;
const EINVAL: i64 = 22;
const ENOTTY: i64 = 25;

/// The process's termios and window size, and whether they changed.
/// Zero until `start_tables` (the image's statics start zeroed, see `mod.rs`).
static VALUES: Global<Values> = Global::new(Values::from_wire(
    [0; abi::linux_termios_defaults::TERMIOS_BYTES],
    [0; abi::linux_termios_defaults::WINSIZE_BYTES],
));

/// The standard terminal's defaults, at the image's entry.
pub(super) fn start_tables() {
    // SAFETY: the single thread at the image's entry.
    unsafe { *VALUES.get() = Values::initial() };
}
static CHANGED: AtomicU32 = AtomicU32::new(0);
static LOCK: AtomicU32 = AtomicU32::new(0);

fn is_error(ret: i64) -> bool {
    (-4095..0).contains(&ret)
}

fn values() -> Values {
    lock();
    // SAFETY: under LOCK.
    let v = unsafe { *VALUES.get() };
    unlock();
    v
}

fn set(v: Values) {
    lock();
    // SAFETY: under LOCK.
    unsafe { *VALUES.get() = v };
    CHANGED.store(1, Ordering::Release);
    unlock();
}

fn lock() {
    while LOCK.swap(1, Ordering::Acquire) != 0 {
        super::yield_hint();
    }
}

fn unlock() {
    LOCK.store(0, Ordering::Release);
}

/// An exec that ends the other threads holds the console's values meanwhile.
pub(super) fn hold() {
    lock();
}

pub(super) fn free() {
    unlock();
}

/// The device word of a console number (`random.rs`).
fn word(n: u64) -> u32 {
    random::word(MINOR_CONSOLE, if n == 0 { O_RDONLY } else { O_WRONLY })
}

/// At the image's start: a new execution puts a placeholder at every empty
/// number of 0, 1 and 2; an image entered by exec takes the console numbers
/// its note named (`eventfd::import_handoff`, before this), and a
/// placeholder at 0, 1 or 2 the note could not name (it was not written).
pub(super) fn start(exec: bool) {
    let mut placeholder: i64 = -1;
    for n in 0..3u64 {
        if random::device_of(n).is_some() {
            continue;
        }
        if exec {
            if is_placeholder(n) {
                random::adopt(n as i64, word(n));
            }
            continue;
        }
        if !is_error(svc6(NR_FCNTL, n, F_GETFD, 0, 0, 0, 0)) {
            continue;
        }
        if placeholder < 0 {
            placeholder = svc6(NR_MEMFD_CREATE, NAME_Z.as_ptr() as u64, 0, 0, 0, 0, 0);
            if is_error(placeholder) {
                return;
            }
        }
        if placeholder as u64 == n || svc6(NR_DUP3, placeholder as u64, n, 0, 0, 0, 0) == n as i64 {
            random::adopt(n as i64, word(n));
        }
    }
    if placeholder > 2 {
        svc6(NR_CLOSE, placeholder as u64, 0, 0, 0, 0, 0);
    }
}

static NAME_Z: [u8; 13] = *b"kgos-console\0";

/// Whether number `n` holds a console placeholder (a memfd of that name).
fn is_placeholder(n: u64) -> bool {
    let mut name = [0u8; 16];
    let ret = svc6(
        NR_SELF,
        wire::OP_FD_NAME_V1,
        n,
        name.as_mut_ptr() as u64,
        name.len() as u64,
        0,
        0,
    );
    wire::split_fd_name(ret).is_some_and(|(class, len)| {
        class == wire::CLASS_MEMFD && name.get(..len) == Some(&NAME_Z[..NAME_Z.len() - 1])
    })
}

/// A console op of the caller for descriptor `fd`.
fn op(target: u64, src: u64, len: usize, fd: u64) -> i64 {
    svc6(NR_SELF, wire::OP_CONSOLE_V1, src, len as u64, target, fd, 0)
}

/// write(2) of `len` bytes at `buf` on console number `fd`.
pub(super) fn write(fd: u64, buf: u64, len: usize) -> i64 {
    rules::write(
        len,
        |at, take| op(wire::CONSOLE_ROUTE_V1, buf + at as u64, take, fd),
        |at, take| {
            // The route attempt read these bytes for the same call: they are
            // mapped. Pieces of `PIECE` keep this image's stack small.
            const PIECE: usize = 1024;
            let mut piece = 0;
            while piece < take {
                let n = (take - piece).min(PIECE);
                let mut src = [0u8; PIECE];
                for (i, b) in src[..n].iter_mut().enumerate() {
                    // SAFETY: the caller's buffer, just read by the Kernel.
                    *b = unsafe { ((buf + (at + piece + i) as u64) as *const u8).read_volatile() };
                }
                let mut out = [0u8; 2 * PIECE];
                let len = rules::crlf(&src[..n], &mut out);
                let ret = op(wire::CONSOLE_DEVICE_V1, out.as_ptr() as u64, len, fd);
                if is_error(ret) {
                    return if piece == 0 { ret } else { piece as i64 };
                }
                piece += n;
            }
            take as i64
        },
    )
}

/// writev(2): each vector in turn, as the Kernel's did; a short one ends it.
pub(super) fn writev(fd: u64, iov: u64, count: u64) -> i64 {
    if count > 1024 {
        return -EINVAL;
    }
    let mut total: i64 = 0;
    for i in 0..count {
        // SAFETY: the caller's iovec array (a fault is the caller's).
        let (base, len) = unsafe {
            let at = (iov + i * 16) as *const u64;
            (at.read_unaligned(), at.add(1).read_unaligned() as usize)
        };
        if len == 0 {
            continue;
        }
        let ret = write(fd, base, len);
        if ret < 0 {
            return if total > 0 { total } else { ret };
        }
        total += ret;
        if (ret as usize) < len {
            break;
        }
    }
    total
}

/// Copy `bytes` to the caller's `at` through the Kernel (EFAULT for a bad
/// address, never a fault of this image).
fn out(at: u64, bytes: &[u8]) -> i64 {
    let ret = svc6(
        NR_SELF,
        wire::OP_COPY_V1,
        bytes.as_ptr() as u64,
        at,
        bytes.len() as u64,
        0,
        0,
    );
    if is_error(ret) { ret } else { 0 }
}

/// `N` bytes the caller passed at `at` (a fault is the caller's).
fn input<const N: usize>(at: u64) -> [u8; N] {
    let mut bytes = [0u8; N];
    // SAFETY: the caller's argument of the request's size.
    unsafe { core::ptr::copy_nonoverlapping(at as *const u8, bytes.as_mut_ptr(), N) };
    bytes
}

/// A terminal request on a console number (TIOCGPGRP and TIOCSPGRP with
/// the caller's own ids); any other is ENOTTY, as the Kernel's was.
pub(super) fn ioctl(req: u64, arg: u64) -> i64 {
    use rules::{
        FIONREAD, TCGETS, TCSETS, TCSETSF, TCSETSW, TIOCGPGRP, TIOCGWINSZ, TIOCSPGRP, TIOCSWINSZ,
    };
    if !matches!(
        req,
        TCGETS
            | TCSETS
            | TCSETSW
            | TCSETSF
            | TIOCGWINSZ
            | TIOCSWINSZ
            | TIOCGPGRP
            | TIOCSPGRP
            | FIONREAD
    ) {
        return -ENOTTY;
    }
    if arg == 0 {
        return -EFAULT;
    }
    match req {
        TCGETS => out(arg, &values().termios()),
        TCSETS | TCSETSW | TCSETSF => {
            set(values().with_termios(input(arg)));
            0
        }
        TIOCGWINSZ => out(arg, &values().winsize()),
        TIOCSWINSZ => {
            set(values().with_winsize(input(arg)));
            0
        }
        // Nothing is ever there to read.
        FIONREAD => out(arg, &0i32.to_le_bytes()),
        _ => {
            let mut raw = [0u8; wire::GROUP_RECORD_BYTES_V1];
            let got = svc6(
                NR_SELF,
                wire::OP_GROUP_V1,
                wire::GROUP_QUERY_V1,
                raw.as_mut_ptr() as u64,
                0,
                0,
                0,
            );
            if is_error(got) {
                return got;
            }
            let Some(own) = wire::GroupRecordV1::from_bytes(&raw) else {
                return -EINVAL;
            };
            if req == TIOCGPGRP {
                return out(arg, &(own.pgrp as i32).to_le_bytes());
            }
            match rules::set_group(i32::from_le_bytes(input(arg)), own) {
                Err(errno) => errno,
                Ok(false) => 0,
                Ok(true) => svc6(NR_SELF, wire::OP_GROUP_V1, wire::GROUP_LEAD_V1, 0, 0, 0, 0),
            }
        }
    }
}

/// The console's metadata for fstat (and a stat of the number's empty name).
pub(super) fn stat() -> [u8; abi::linux_stat::BYTES] {
    rules::stat()
}

/// The termios and window size words to hand over across exec, when they
/// were changed: (index, word).
pub(super) fn surviving_state(mut each: impl FnMut(i32, i32)) {
    if CHANGED.load(Ordering::Acquire) == 0 {
        return;
    }
    let v = values();
    let mut raw = [0u8; STATE_WORDS * 4];
    raw[..abi::linux_termios_defaults::TERMIOS_BYTES].copy_from_slice(&v.termios());
    raw[abi::linux_termios_defaults::TERMIOS_BYTES..].copy_from_slice(&v.winsize());
    for (i, w) in raw.chunks_exact(4).enumerate() {
        each(i as i32, i32::from_le_bytes([w[0], w[1], w[2], w[3]]));
    }
}

/// One word of the hand-over (`surviving_state`).
pub(super) fn take_over_state(index: i32, value: i32) {
    let Some(i) = usize::try_from(index).ok().filter(|i| *i < STATE_WORDS) else {
        return;
    };
    let v = values();
    let mut raw = [0u8; STATE_WORDS * 4];
    raw[..abi::linux_termios_defaults::TERMIOS_BYTES].copy_from_slice(&v.termios());
    raw[abi::linux_termios_defaults::TERMIOS_BYTES..].copy_from_slice(&v.winsize());
    raw[i * 4..i * 4 + 4].copy_from_slice(&value.to_le_bytes());
    let mut termios = [0u8; abi::linux_termios_defaults::TERMIOS_BYTES];
    termios.copy_from_slice(&raw[..abi::linux_termios_defaults::TERMIOS_BYTES]);
    let mut winsize = [0u8; abi::linux_termios_defaults::WINSIZE_BYTES];
    winsize.copy_from_slice(&raw[abi::linux_termios_defaults::TERMIOS_BYTES..]);
    set(Values::from_wire(termios, winsize));
}
