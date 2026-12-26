//! inotify: the program's side of `linux_libos::watch`.
//!
//! LinuxCompat makes every change of a shared file, so it keeps the watches
//! and sends each event as one record through a channel of the Kernel; the
//! inotify number is this process's end of it. Waiting, poll, epoll, dup,
//! fork, exec and SCM_RIGHTS are the channel's (`pipe.rs`), and this module
//! gives the end inotify's meaning: whole events only, no writing.
//!
//! A watch is asked for with the file opened for reading, which finds the
//! file and tells whether the caller may: ENOENT, EACCES and ENOTDIR are the
//! open's. A process whose names LinuxCompat does not serve as shared files
//! (one with a private workspace, changed credentials or a syscall filter)
//! gets ENOSYS, never an inotify that stays silent.
use abi::channel as wire;
use linux_libos::watch::{self as rules, ADD, INIT, REMOVE};

use super::{blocking, epoll, eventfd, files, patch, pipe, svc6, svc6_raw};

pub(super) const NR_INOTIFY_INIT1: u64 = 26;
pub(super) const NR_INOTIFY_ADD_WATCH: u64 = 27;
pub(super) const NR_INOTIFY_RM_WATCH: u64 = 28;
const NR_CHANNEL: u64 = abi::syscall::SYS_EXO_CHANNEL_V1 as u64;
const NR_IOCTL: u64 = 29;
const NR_OPENAT: u64 = 56;
const NR_LSEEK: u64 = 62;
const NR_READV: u64 = 65;
const NR_WRITEV: u64 = 66;
const AT_FDCWD: u64 = -100i64 as u64;
const F_DUPFD: u64 = 0;
const F_GETFL: u64 = 3;
const F_DUPFD_CLOEXEC: u64 = 1030;
const FIONREAD: u64 = 0x541b;
const O_NONBLOCK: u64 = 0x800;
const O_NOCTTY: u64 = 0o400;
const O_CLOEXEC: u64 = 0x8_0000;
const O_DIRECTORY: u64 = 0o40000;
const O_NOFOLLOW: u64 = 0o100000;
const POLLIN: i16 = 1;
const EBADF: i64 = 9;
const EFAULT: i64 = 14;
const EINVAL: i64 = 22;
const EMFILE: i64 = 24;
const EAGAIN: i64 = 11;
const EIO: i64 = 5;
const ENXIO: i64 = 6;
const ELOOP: i64 = 40;
const ENOSYS: i64 = 38;
const EOPNOTSUPP: i64 = 95;
/// The lowest address a name may start at; below it is EFAULT.
const FIRST_PAGE: u64 = 0x1000;

/// Whether this module answers the call `nr` on number `a` now.
pub(super) fn owns(nr: u64, a: u64, b: u64) -> bool {
    match nr {
        NR_INOTIFY_INIT1 | NR_INOTIFY_ADD_WATCH | NR_INOTIFY_RM_WATCH => true,
        eventfd::NR_READ | eventfd::NR_WRITE | NR_READV | NR_WRITEV | NR_LSEEK => is_inotify(a),
        NR_IOCTL => b == FIONREAD && is_inotify(a),
        eventfd::NR_FCNTL => b == F_GETFL && is_inotify(a),
        _ => false,
    }
}

fn is_inotify(fd: u64) -> bool {
    pipe::kind(fd) == pipe::INOTIFY
}

/// inotify_init1(flags), inotify_add_watch(fd, name, mask),
/// inotify_rm_watch(fd, wd) and the calls on an inotify's number.
pub(super) fn call(nr: u64, a: u64, b: u64, c: u64, d: u64, judged: bool) -> i64 {
    if !judged && super::arm::rejudges() {
        // A filter judges the call first (`pipe::call`).
        return patch::judged_call(nr, a, b, c, d, 0, 0);
    }
    let answer = match nr {
        NR_INOTIFY_INIT1 => init(a),
        NR_INOTIFY_ADD_WATCH => add(a, b, c as u32),
        NR_INOTIFY_RM_WATCH => remove(a, b as u32),
        eventfd::NR_READ => return read(a, b, c),
        NR_READV => return read_vector(a, b, c),
        eventfd::NR_WRITE | NR_WRITEV => Err(-EBADF),
        NR_LSEEK => Ok(0),
        NR_IOCTL => pipe::query(a).map(|info| {
            let queued = info.queued.min(i32::MAX as u64) as i32;
            pipe::copy_out(c, &queued.to_ne_bytes())
        }),
        _ => pipe::query(a).map(|info| (info.flags & !u64::from(rules::WORD_MASK)) as i64),
    };
    answer.unwrap_or_else(|errno| errno)
}

fn close(fd: u64) {
    svc6(eventfd::NR_CLOSE, fd, 0, 0, 0, 0, 0);
}

fn random(bytes: &mut [u8]) -> Result<(), i64> {
    let at = bytes.as_mut_ptr() as u64;
    match super::random::fill(at, bytes.len()) {
        n if n == bytes.len() as i64 => Ok(()),
        n if n < 0 => Err(n),
        _ => Err(-EAGAIN),
    }
}

fn nonce() -> Result<u64, i64> {
    let mut raw = [0; 8];
    random(&mut raw)?;
    Ok(u64::from_ne_bytes(raw))
}

fn init(flags: u64) -> Result<i64, i64> {
    if flags & !(O_NONBLOCK | O_CLOEXEC) != 0 {
        return Err(-EINVAL);
    }
    if !files::shared() {
        return Err(-ENOSYS);
    }
    // LinuxCompat puts the inotify's end into this one, whose name only the
    // two of them know.
    let mut inbox = [-1i32; 2];
    let rc = svc6_raw(
        NR_CHANNEL,
        wire::OP_CREATE_V1,
        512,
        0,
        wire::RIGHT_RECV_V1
            | wire::RIGHT_SEND_V1 << 2
            | wire::CREATE_CLOEXEC_V1
            | 1 << wire::RECORDS_SHIFT_V1,
        inbox.as_mut_ptr() as u64,
        0,
    );
    if rc != 0 {
        return Err(rc);
    }
    let [inbox, sender] = inbox.map(|fd| fd as u64);
    let made = offered(inbox, flags);
    close(inbox);
    close(sender);
    let fd = made?;
    // The lowest free number, as every new descriptor of Linux.
    let copy = if flags & O_CLOEXEC != 0 {
        F_DUPFD_CLOEXEC
    } else {
        F_DUPFD
    };
    let lower = svc6(eventfd::NR_FCNTL, fd, copy, 0, 0, 0, 0);
    let fd = if (0..fd as i64).contains(&lower) {
        close(fd);
        lower as u64
    } else {
        if lower >= 0 {
            close(lower as u64);
        }
        fd
    };
    if fd as usize >= eventfd::MAX_NUMBER {
        close(fd);
        return Err(-EMFILE);
    }
    pipe::set(fd, pipe::INOTIFY);
    Ok(fd as i64)
}

/// The new inotify LinuxCompat offers to `inbox`.
fn offered(inbox: u64, flags: u64) -> Result<u64, i64> {
    let mut key = [0; rules::KEY_BYTES];
    random(&mut key)?;
    // A name of a request holds no NUL.
    key.iter_mut().for_each(|byte| *byte |= 1);
    key[0] = rules::KEY;
    let rc = svc6_raw(
        NR_CHANNEL,
        wire::OP_PUBLISH_V1,
        inbox,
        wire::RIGHT_SEND_V1 | wire::PUBLISH_PEER_V1 | wire::PUBLISH_HOLD_V1,
        key.as_ptr() as u64,
        key.len() as u64,
        0,
    );
    if rc != 0 {
        return Err(rc);
    }
    let check = nonce()?;
    let nonblock = (flags & O_NONBLOCK) as u32;
    files::watch(rules::asked(INIT, 0), nonblock, check, 0, &key)?;
    #[repr(C)]
    struct Got {
        head: wire::RecvInfoV1,
        number: i32,
    }
    let mut got = Got {
        head: wire::RecvInfoV1::default(),
        number: -1,
    };
    let mut raw = [0; 8];
    let cloexec = if flags & O_CLOEXEC != 0 {
        wire::RECV_CLOEXEC_V1
    } else {
        0
    };
    let rc = svc6_raw(
        NR_CHANNEL,
        wire::OP_RECV_V1,
        inbox,
        raw.as_mut_ptr() as u64,
        raw.len() as u64,
        wire::RECV_TRUNCATE_V1 | cloexec | 1 << wire::COUNT_SHIFT_V1,
        (&raw mut got) as u64,
    );
    if rc < 0 || got.head.objects != 1 || got.number < 0 {
        return Err(-EIO);
    }
    let fd = got.number as u64;
    if u64::from_le_bytes(raw) != check {
        close(fd);
        return Err(-EIO);
    }
    Ok(fd)
}

/// The slot LinuxCompat keeps the inotify `fd` in, and the number that shows
/// that the caller holds it.
fn proof(fd: u64) -> Result<(usize, u64), i64> {
    let word = pipe::query(fd)?.flags as u32;
    let slot = rules::slot_of(word).ok_or(-EINVAL)?;
    let proof = nonce()?;
    let rc = svc6_raw(
        NR_CHANNEL,
        wire::OP_SEND_V1,
        fd,
        (&raw const proof) as u64,
        8,
        wire::SEND_RECORD_V1 | wire::SEND_ALL_OR_NOTHING_V1,
        0,
    );
    match rc {
        8 => Ok((slot, proof)),
        blocking::WOULD_BLOCK => Err(-EAGAIN),
        errno => Err(errno.min(-1)),
    }
}

/// Whether `fd` is an inotify: EBADF for a number that is not open, EINVAL
/// for another kind.
fn check(fd: u64) -> Result<(), i64> {
    if is_inotify(fd) {
        return Ok(());
    }
    let open = svc6(eventfd::NR_FCNTL, fd, eventfd::F_GETFD, 0, 0, 0, 0) >= 0;
    if !open {
        return Err(-EBADF);
    }
    // An inotify that came in a way this image did not see.
    if pipe::kind(fd) == pipe::UNKNOWN && pipe::learn(fd) == pipe::INOTIFY {
        return Ok(());
    }
    Err(-EINVAL)
}

fn add(fd: u64, name: u64, mask: u32) -> Result<i64, i64> {
    if !rules::valid(mask) {
        return Err(-EINVAL);
    }
    check(fd)?;
    if name < FIRST_PAGE {
        return Err(-EFAULT);
    }
    if !files::shared() {
        return Err(-ENOSYS);
    }
    let mut flags = O_NONBLOCK | O_NOCTTY | O_CLOEXEC;
    if mask & rules::IN_ONLYDIR != 0 {
        flags |= O_DIRECTORY;
    }
    if mask & rules::IN_DONT_FOLLOW != 0 {
        flags |= O_NOFOLLOW;
    }
    let call = |nr, a, b, c| super::dispatch(nr, a, b, c, 0, 0, 0, true);
    let file = match call(NR_OPENAT, AT_FDCWD, name, flags) {
        file if file >= 0 => file as u64,
        // A socket, or a link itself: nothing here tells of either.
        errno if errno == -ENXIO => return Err(-EOPNOTSUPP),
        errno if errno == -ELOOP && mask & rules::IN_DONT_FOLLOW != 0 => {
            return Err(-EOPNOTSUPP);
        }
        errno => return Err(errno),
    };
    let watch = proof(fd)
        .and_then(|(slot, proof)| files::watch_open(rules::asked(ADD, slot), mask, proof, file));
    call(eventfd::NR_CLOSE, file, 0, 0);
    watch
}

fn remove(fd: u64, wd: u32) -> Result<i64, i64> {
    check(fd)?;
    if !files::shared() {
        return Err(-ENOSYS);
    }
    let (slot, proof) = proof(fd)?;
    files::watch(rules::asked(REMOVE, slot), wd, proof, 0, b"")
}

/// The first part of the vector takes the events: an event is never split.
fn read_vector(fd: u64, iov: u64, count: u64) -> i64 {
    if count > linux_libos::direct_read::IOV_MAX {
        return -EINVAL;
    }
    for i in 0..count {
        // SAFETY: the application's iovec array (a fault is its own).
        let [at, len] = unsafe { ((iov + 16 * i) as *const [u64; 2]).read_unaligned() };
        if len != 0 {
            return read(fd, at, len);
        }
    }
    0
}

/// Whole events, as many as wait and fit.
fn read(fd: u64, buffer: u64, length: u64) -> i64 {
    let mut done = 0;
    let mut waiter = blocking::Waiter::new(fd as i32, POLLIN, true);
    loop {
        let ret = take(fd, buffer + done, length - done);
        if ret > 0 {
            done += ret as u64;
            continue;
        }
        if ret == blocking::WOULD_BLOCK {
            epoll::drained(fd);
        } else if done > 0 {
            epoll::received(fd, done);
        }
        if done > 0 {
            return done as i64;
        }
        if ret != blocking::WOULD_BLOCK {
            return ret;
        }
        match pipe::query(fd) {
            Ok(info) if info.flags & O_NONBLOCK != 0 => return -EAGAIN,
            Ok(_) => {}
            Err(errno) => return errno,
        }
        if let Err(errno) = waiter.wait() {
            return if errno == -linux_libos::transfer::EINTR {
                linux_libos::transfer::after_signal(0)
            } else {
                errno
            };
        }
    }
}

/// One event: its length, EINVAL when it does not fit, or `WOULD_BLOCK`.
fn take(fd: u64, buffer: u64, room: u64) -> i64 {
    if room < rules::EVENT_MAX as u64 {
        // An event may not fit: its length first.
        match pipe::query(fd) {
            Ok(info) if info.next == 0 => return blocking::WOULD_BLOCK,
            Ok(info) if info.next > room => return -EINVAL,
            Ok(_) => {}
            Err(errno) => return errno,
        }
    }
    let flags = wire::RECV_TRUNCATE_V1;
    match svc6_raw(NR_CHANNEL, wire::OP_RECV_V1, fd, buffer, room, flags, 0) {
        // LinuxCompat holds the other end as long as it runs.
        0 => -EIO,
        ret => ret,
    }
}
