//! Named AF_UNIX sockets over the Kernel's channels and its table of names
//! (stage U-3, `abi::channel`).
//!
//! socket(AF_UNIX) makes a channel end with no right whose descriptor flags
//! word (kept by the Kernel unread) says "not connected" and the socket
//! type. bind puts that end under the name's key with no right
//! (`OP_PUBLISH_V1`): the name is taken, and a connect to it is refused.
//! listen makes the listener, a one-way channel whose receiving end keeps
//! records (the backlog), puts it on the socket's number and publishes its
//! sending end under the key, held by the entry. connect offers a new
//! two-way channel to the key (`OP_OFFER_V1`): its end replaces the socket's
//! number and the other end is queued to the listener with the connecting
//! socket's bound name. accept takes one record and its end. The Kernel
//! only compares keys; its creators' stamps make SO_PEERCRED Linux's on both
//! sides (the listener's publisher, the connecting process).
//!
//! The key of a name (`abi::channel::key_v1`): an abstract name's bytes; a
//! path of the files mount, the secret of its socket node (the server makes
//! the node at bind: EADDRINUSE while it exists, unlink removes it; a connect
//! resolves the path, links included, to the node, and only one that may
//! write it is told the secret); any other path, its absolute form. A name below `/run` or `/var/run` has no node: its stat and access
//! answer from the table, and the directories above a name in it exist.
//!
//! A datagram socket's bind (stage U-4) makes its receiving channel: a
//! one-way channel whose receiving end takes the socket's number and whose
//! sending end is published under the name's key, held by the entry. A
//! sender opens that end, queues one record (its own bound name framed,
//! then the message) and closes it (`unix.rs`). connect of a datagram
//! socket only names the peer its sends go to.
//!
//! Linux's meaning is here: sockaddr_un, the errno a refusal maps to
//! (EADDRINUSE, ECONNREFUSED, ENOENT, EAGAIN, EINVAL, ENOTCONN, EISCONN),
//! the wait of a blocking connect and accept, SO_ACCEPTCONN, getsockname and
//! getpeername (kept per number while this image knows them).
use core::sync::atomic::{AtomicBool, Ordering};

use abi::channel as wire;
use linux_libos::files_name;
use linux_libos::transfer as rules;

use super::{Global, blocking, files, pipe, svc6, svc6_raw};

pub(super) const NR_SOCKET: u64 = 198;
pub(super) const NR_BIND: u64 = 200;
pub(super) const NR_LISTEN: u64 = 201;
pub(super) const NR_ACCEPT: u64 = 202;
pub(super) const NR_CONNECT: u64 = 203;
pub(super) const NR_GETSOCKNAME: u64 = 204;
pub(super) const NR_GETPEERNAME: u64 = 205;
pub(super) const NR_ACCEPT4: u64 = 242;
const NR_SENDTO: u64 = 206;
const NR_RECVFROM: u64 = 207;
const NR_SETSOCKOPT: u64 = 208;
const NR_GETSOCKOPT: u64 = 209;
const NR_SHUTDOWN: u64 = 210;
const NR_SENDMSG: u64 = 211;
const NR_RECVMSG: u64 = 212;
const NR_RECVMMSG: u64 = 243;
const NR_SENDMMSG: u64 = 269;
const NR_READ: u64 = 63;
const NR_WRITE: u64 = 64;
const NR_READV: u64 = 65;
const NR_WRITEV: u64 = 66;
const NR_LSEEK: u64 = 62;
const NR_FSTAT: u64 = 80;
const NR_IOCTL: u64 = 29;
const NR_FCNTL: u64 = 25;
const NR_DUP3: u64 = 24;
const NR_CLOSE: u64 = 57;
const NR_GETCWD: u64 = 17;
const NR_CHANNEL: u64 = abi::syscall::SYS_EXO_CHANNEL_V1 as u64;
const NR_FACCESSAT: u64 = 48;
const NR_NEWFSTATAT: u64 = 79;
const NR_STATX: u64 = 291;
const NR_FACCESSAT2: u64 = 439;
const S_IFDIR: u32 = 0o040000;

const AF_UNIX: u64 = 1;
const SOCK_STREAM: u64 = 1;
const SOCK_DGRAM: u64 = 2;
const SOCK_SEQPACKET: u64 = 5;
const SOCK_TYPE_MASK: u64 = 0xf;
const SOCK_NONBLOCK: u64 = 0x800;
const SOCK_CLOEXEC: u64 = 0x8_0000;
const O_RDWR: u32 = 2;
const O_NONBLOCK: u32 = 0x800;
const F_GETFL: u64 = 3;
const F_SETFL: u64 = 4;
const O_CLOEXEC: u64 = 0x8_0000;
const FIONREAD: u64 = 0x541b;
const SOL_SOCKET: u64 = 1;
const SO_TYPE: u64 = 3;
const SO_ERROR: u64 = 4;
const SO_SNDBUF: u64 = 7;
const SO_RCVBUF: u64 = 8;
const SO_PASSCRED: u64 = 16;
const SO_PEERCRED: u64 = 17;
const SO_ACCEPTCONN: u64 = 30;
const SO_PROTOCOL: u64 = 38;
const SO_DOMAIN: u64 = 39;
const POLLIN: i16 = 1;

const ENOENT: i64 = 2;
const EPERM: i64 = 1;
const EAGAIN: i64 = 11;
const ENOMEM: i64 = 12;
const EACCES: i64 = 13;
const EFAULT: i64 = 14;
const EEXIST: i64 = 17;
const EINVAL: i64 = 22;
const ESPIPE: i64 = 29;
const EPIPE: i64 = 32;
const ENAMETOOLONG: i64 = 36;
const ENOPROTOOPT: i64 = 92;
const EPROTONOSUPPORT: i64 = 93;
const EOPNOTSUPP: i64 = 95;
const EROFS: i64 = 30;
const EADDRINUSE: i64 = 98;
const ENOBUFS: i64 = 105;
const EISCONN: i64 = 106;
const ENOTCONN: i64 = 107;
const ECONNREFUSED: i64 = 111;
const ESTALE: i64 = 116;

/// Bytes queued each way of a connection (what SO_SNDBUF reports).
const CAPACITY: u64 = 256 * 1024;
const STREAM_RECORDS: u64 = 64;
const PACKET_RECORDS: u64 = 256;
/// `struct sockaddr_un`'s path bytes.
const SUN_PATH: usize = 108;
/// The longest absolute name taken.
const PATH: usize = 1024;

/// What this image knows of a named socket number: its bound name, its
/// peer's name and the key it is bound under.
#[derive(Clone, Copy)]
struct Slot {
    fd: i32,
    local: [u8; SUN_PATH],
    local_len: u8,
    peer: [u8; SUN_PATH],
    peer_len: u8,
    key: [u8; wire::MAX_KEY_V1],
    key_len: u8,
}

impl Slot {
    const UNSET: Self = Self {
        fd: 0,
        ..Self::EMPTY
    };
    const EMPTY: Self = Self {
        fd: -1,
        local: [0; SUN_PATH],
        local_len: 0,
        peer: [0; SUN_PATH],
        peer_len: 0,
        key: [0; wire::MAX_KEY_V1],
        key_len: 0,
    };
}

const SLOTS: usize = 64;
/// Zero until `start_tables` (the image's statics start zeroed, see `mod.rs`).
static TABLE: Global<[Slot; SLOTS]> = Global::new([Slot::UNSET; SLOTS]);
static LOCK: AtomicBool = AtomicBool::new(false);

fn with_table<R>(f: impl FnOnce(&mut [Slot; SLOTS]) -> R) -> R {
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

/// Every slot free, at the image's entry.
pub(super) fn start_tables() {
    // SAFETY: the single thread at the image's entry.
    unsafe {
        (*TABLE.get())
            .iter_mut()
            .for_each(|slot| *slot = Slot::EMPTY)
    };
}

/// After a fork the child is alone: a lock another thread held is free.
pub(super) fn after_fork() {
    LOCK.store(false, Ordering::Release);
}

fn slot_of(fd: u64) -> Option<Slot> {
    with_table(|t| t.iter().find(|s| s.fd == fd as i32).copied())
}

fn put(slot: Slot) -> bool {
    with_table(|t| {
        if let Some(s) = t.iter_mut().find(|s| s.fd == slot.fd) {
            *s = slot;
            return true;
        }
        if let Some(s) = t.iter_mut().find(|s| s.fd < 0) {
            *s = slot;
            return true;
        }
        false
    })
}

/// The number was closed or replaced.
pub(super) fn forget(fd: u64) {
    with_table(|t| {
        for s in t.iter_mut().filter(|s| s.fd == fd as i32) {
            s.fd = -1;
        }
    });
}

pub(super) fn forget_range(first: u64, last: u64) {
    with_table(|t| {
        for s in t.iter_mut() {
            if s.fd >= 0 && (first..=last).contains(&(s.fd as u64)) {
                s.fd = -1;
            }
        }
    });
}

/// After dup, dup3 or F_DUPFD* of `a` answered `ret`: the copy has the
/// same names.
pub(super) fn duplicated(a: u64, ret: i64) {
    if ret < 0 || ret == a as i64 {
        return;
    }
    if let Some(mut slot) = slot_of(a) {
        slot.fd = ret as i32;
        put(slot);
    }
}

/// The socket's type and its word's state, from the Kernel's query.
fn word_of(fd: u64) -> Result<u32, i64> {
    pipe::query(fd).map(|q| q.flags as u32)
}

fn linux_type(word: u32) -> u64 {
    match word & wire::WORD_TYPE_MASK_V1 {
        wire::WORD_SEQPACKET_V1 => SOCK_SEQPACKET,
        wire::WORD_DGRAM_V1 => SOCK_DGRAM,
        _ => SOCK_STREAM,
    }
}

/// Whether this module answers call `nr` on number `a` now: socket of
/// AF_UNIX; bind, listen, connect, accept and accept4 of an AF_UNIX socket;
/// the names of a socket whose names it knows; every socket call on a socket
/// not connected yet or a listener.
pub(super) fn owns(nr: u64, a: u64, b: u64) -> bool {
    if nr == NR_SOCKET {
        return a as u32 as u64 == AF_UNIX;
    }
    let naming = matches!(
        nr,
        NR_BIND | NR_LISTEN | NR_ACCEPT | NR_ACCEPT4 | NR_CONNECT | NR_GETSOCKNAME | NR_GETPEERNAME
    );
    let mut kind = pipe::kind(a);
    if kind == 0 && naming {
        // A socket this image did not make (inherited, received): learned.
        kind = pipe::learn(a);
    }
    match kind {
        pipe::UNCONNECTED | pipe::LISTENER => {
            naming
                || matches!(
                    nr,
                    NR_READ
                        | NR_WRITE
                        | NR_READV
                        | NR_WRITEV
                        | NR_SENDTO
                        | NR_RECVFROM
                        | NR_SENDMSG
                        | NR_RECVMSG
                        | NR_SENDMMSG
                        | NR_RECVMMSG
                        | NR_SETSOCKOPT
                        | NR_GETSOCKOPT
                        | NR_SHUTDOWN
                        | NR_LSEEK
                        | NR_FSTAT
                )
                || (nr == NR_IOCTL && b == FIONREAD)
                || (nr == NR_FCNTL && b == F_GETFL)
        }
        pipe::STREAM | pipe::SEQPACKET | pipe::DGRAM | pipe::BOUND => match nr {
            NR_GETSOCKNAME | NR_GETPEERNAME => slot_of(a).is_some(),
            _ => naming,
        },
        _ => false,
    }
}

/// A call `owns` took. A filtered caller's call from a rewritten site is
/// issued again through the filter first (F1).
#[allow(clippy::too_many_arguments)]
pub(super) fn call(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, judged: bool) -> i64 {
    if !judged && super::arm::rejudges() {
        return super::patch::judged_call(nr, a, b, c, d, e, f);
    }
    match nr {
        NR_SOCKET => socket(b, c),
        NR_BIND => bind(a, b, c),
        NR_LISTEN => listen(a, b),
        NR_CONNECT => connect(a, b, c),
        NR_ACCEPT => accept(a, b, c, 0),
        NR_ACCEPT4 => accept(a, b, c, d),
        NR_GETSOCKNAME => name_of(a, b, c, true),
        NR_GETPEERNAME => name_of(a, b, c, false),
        _ => idle(nr, a, b, c, d, e, f),
    }
}

/// socket(AF_UNIX, type, protocol): an end with no right, not connected.
fn socket(ty: u64, protocol: u64) -> i64 {
    let ty = ty as u32 as u64;
    if ty & !(SOCK_TYPE_MASK | SOCK_NONBLOCK | SOCK_CLOEXEC) != 0 {
        return -EINVAL;
    }
    if !matches!(protocol as u32, 0 | 1) {
        return -EPROTONOSUPPORT;
    }
    let type_word = match ty & SOCK_TYPE_MASK {
        SOCK_STREAM => wire::WORD_STREAM_V1,
        SOCK_SEQPACKET => wire::WORD_SEQPACKET_V1,
        SOCK_DGRAM => wire::WORD_DGRAM_V1,
        _ => return -EPROTONOSUPPORT,
    };
    let word = O_RDWR | (ty & SOCK_NONBLOCK) as u32 | type_word | wire::WORD_UNCONNECTED_V1;
    let mut x3 = 0;
    if ty & SOCK_CLOEXEC != 0 {
        x3 |= wire::CREATE_CLOEXEC_V1;
    }
    let mut ends = [-1i32; 2];
    let rc = svc6_raw(
        NR_CHANNEL,
        wire::OP_CREATE_V1,
        0,
        0,
        x3,
        ends.as_mut_ptr() as u64,
        wire::create_words_v1(word, word),
    );
    if rc != 0 {
        return if rc == -ENOBUFS {
            -(abi::errno::EMFILE as i64)
        } else {
            rc
        };
    }
    svc6_raw(NR_CLOSE, ends[1] as u64, 0, 0, 0, 0, 0);
    pipe::set(ends[0] as u64, pipe::UNCONNECTED);
    forget(ends[0] as u64);
    i64::from(ends[0])
}

/// The caller's `struct sockaddr_un` at `addr` of `len` bytes: its
/// `sun_path` bytes (an abstract name with its leading NUL).
fn sockaddr(addr: u64, len: u64, out: &mut [u8; SUN_PATH]) -> Result<usize, i64> {
    if addr == 0 {
        return Err(-EFAULT);
    }
    if !(2..=2 + SUN_PATH as u64).contains(&len) {
        return Err(-EINVAL);
    }
    // SAFETY: the caller's address (a fault is its own, as in Linux).
    let family = unsafe { (addr as *const u16).read_unaligned() };
    if u64::from(family) != AF_UNIX {
        return Err(-EINVAL);
    }
    let n = len as usize - 2;
    for (i, byte) in out[..n].iter_mut().enumerate() {
        // SAFETY: as above.
        *byte = unsafe { ((addr + 2 + i as u64) as *const u8).read_volatile() };
    }
    if n == 0 || out[0] == 0 {
        return Ok(n);
    }
    // A path ends at its first NUL.
    Ok(out[..n].iter().position(|b| *b == 0).unwrap_or(n))
}

/// A name's key: an abstract name's bytes, for a path of the files mount the
/// secret of its node (made at a bind), another path its absolute form.
fn key_of(name: &[u8], bind: bool, key: &mut [u8; wire::MAX_KEY_V1]) -> Result<(usize, bool), i64> {
    if name.is_empty() {
        return Err(-EINVAL);
    }
    if name[0] == 0 {
        let n = wire::key_v1(wire::KEY_ABSTRACT_V1, &name[1..], key).ok_or(-EINVAL)?;
        return Ok((n, false));
    }
    let mut path = [0u8; PATH];
    let length = absolute(name, &mut path)?;
    let path = &path[..length];
    if let Some(node) = files::socket_node(bind, path) {
        let n = wire::key_v1(wire::KEY_NODE_V1, &node?, key).ok_or(-EINVAL)?;
        return Ok((n, true));
    }
    let n = wire::key_v1(wire::KEY_PATH_V1, path, key).ok_or(-ENAMETOOLONG)?;
    Ok((n, false))
}

/// The lexical absolute form of `name` (a relative one from the current
/// directory).
fn absolute(name: &[u8], out: &mut [u8; PATH]) -> Result<usize, i64> {
    let normalized = if name[0] == b'/' {
        files_name::normalize(b"/", name, out)
    } else {
        let mut cwd = [0u8; PATH];
        let got = svc6(NR_GETCWD, cwd.as_mut_ptr() as u64, PATH as u64, 0, 0, 0, 0);
        if got <= 1 {
            return Err(if got < 0 { got } else { -ENOENT });
        }
        files_name::normalize(&cwd[..got as usize - 1], name, out)
    };
    normalized.ok_or(-ENAMETOOLONG)
}

fn bind(fd: u64, addr: u64, len: u64) -> i64 {
    if pipe::kind(fd) != pipe::UNCONNECTED {
        return -EINVAL;
    }
    if slot_of(fd).is_some_and(|s| s.key_len != 0) {
        return -EINVAL;
    }
    let mut name = [0u8; SUN_PATH];
    let n = match sockaddr(addr, len, &mut name) {
        Ok(0) => return -EINVAL,
        Ok(n) => n,
        Err(errno) => return errno,
    };
    let word = match word_of(fd) {
        Ok(word) => word,
        Err(errno) => return errno,
    };
    let mut key = [0u8; wire::MAX_KEY_V1];
    let (key_len, node) = match key_of(&name[..n], true, &mut key) {
        Ok(k) => k,
        Err(errno) => return errno,
    };
    let rc = if linux_type(word) == SOCK_DGRAM {
        bind_datagram(fd, word, &key[..key_len])
    } else {
        svc6_raw(
            NR_CHANNEL,
            wire::OP_PUBLISH_V1,
            fd,
            0,
            key.as_ptr() as u64,
            key_len as u64,
            0,
        )
    };
    if rc != 0 {
        if node {
            // The node's name as `key_of` made it: the absolute form.
            let mut path = [0u8; PATH];
            if let Ok(length) = absolute(&name[..n], &mut path) {
                files::socket_unlink(&path[..length]);
            }
        }
        return match rc {
            r if r == -EEXIST => -EADDRINUSE,
            r if r == -ENOBUFS => -ENOMEM,
            r => r,
        };
    }
    // A datagram socket may have named its peer before.
    let mut slot = slot_of(fd).unwrap_or(Slot::EMPTY);
    slot.fd = fd as i32;
    slot.local[..n].copy_from_slice(&name[..n]);
    slot.local_len = n as u8;
    slot.key[..key_len].copy_from_slice(&key[..key_len]);
    slot.key_len = key_len as u8;
    if !put(slot) {
        return -ENOBUFS;
    }
    0
}

/// A datagram socket's receiving channel under `key` (stage U-4): its
/// receiving end takes the socket's number, its sending end (which only
/// sends) is published under the key and held by the entry, so the socket
/// has a sender while it is bound and the name lives while it is open.
/// Under a Linux syscall filter the bind's ticket (F1) names the socket's
/// number: the publication is made from that number, and the extra ends
/// are closed only after it (a close is a ticketed call that would replace
/// the ticket).
fn bind_datagram(fd: u64, word: u32, key: &[u8]) -> i64 {
    let ours = (word & !wire::WORD_STATE_MASK_V1) | wire::WORD_BOUND_V1;
    let theirs = 1 | (word & wire::WORD_TYPE_MASK_V1);
    let mut ends = [-1i32; 2];
    let rc = svc6_raw(
        NR_CHANNEL,
        wire::OP_CREATE_V1,
        CAPACITY,
        0,
        wire::RIGHT_RECV_V1 | wire::RIGHT_SEND_V1 << 2 | PACKET_RECORDS << wire::RECORDS_SHIFT_V1,
        ends.as_mut_ptr() as u64,
        wire::create_words_v1(ours, theirs),
    );
    if rc != 0 {
        return rc;
    }
    let close = |n: i32| {
        svc6_raw(NR_CLOSE, n as u64, 0, 0, 0, 0, 0);
    };
    // The receiving end takes the socket's number (the old end goes).
    let flags = if cloexec(word) { O_CLOEXEC } else { 0 };
    let rc = svc6_raw(NR_DUP3, ends[0] as u64, fd, flags, 0, 0, 0);
    if rc < 0 {
        close(ends[0]);
        close(ends[1]);
        return rc;
    }
    let rc = svc6_raw(
        NR_CHANNEL,
        wire::OP_PUBLISH_V1,
        fd,
        wire::RIGHT_SEND_V1 | wire::PUBLISH_PEER_V1 | wire::PUBLISH_HOLD_V1,
        key.as_ptr() as u64,
        key.len() as u64,
        0,
    );
    let passcred = if pipe::passcred(fd) {
        pipe::PASSCRED
    } else {
        0
    };
    if rc != 0 {
        // The name is not taken: the socket is an unbound end again.
        let mut fresh = [-1i32; 2];
        let made = svc6_raw(
            NR_CHANNEL,
            wire::OP_CREATE_V1,
            0,
            0,
            0,
            fresh.as_mut_ptr() as u64,
            wire::create_words_v1(word, word),
        );
        if made == 0 {
            svc6_raw(NR_DUP3, fresh[0] as u64, fd, flags, 0, 0, 0);
            close(fresh[0]);
            close(fresh[1]);
        }
        pipe::set(fd, pipe::UNCONNECTED | passcred);
    } else {
        pipe::set(fd, pipe::BOUND | passcred);
    }
    close(ends[0]);
    close(ends[1]);
    rc
}

/// The key of the datagram destination `addr` (`len` bytes of
/// sockaddr_un): its length and whether a missing entry is ENOENT (a path
/// outside the files mount) rather than ECONNREFUSED.
pub(super) fn dest_key(
    addr: u64,
    len: u64,
    key: &mut [u8; wire::MAX_KEY_V1],
) -> Result<(usize, bool), i64> {
    let mut name = [0u8; SUN_PATH];
    let n = match sockaddr(addr, len, &mut name) {
        Ok(0) => return Err(-EINVAL),
        Ok(n) => n,
        Err(errno) => return Err(errno),
    };
    let (k, node) = key_of(&name[..n], false, key)?;
    Ok((k, key[0] == wire::KEY_PATH_V1 && !node))
}

/// The key of the peer connect named for datagram socket `fd`.
pub(super) fn peer_key(fd: u64, key: &mut [u8; wire::MAX_KEY_V1]) -> Result<(usize, bool), i64> {
    let slot = slot_of(fd).filter(|s| s.peer_len != 0).ok_or(-ENOTCONN)?;
    let (k, node) = key_of(&slot.peer[..usize::from(slot.peer_len)], false, key)?;
    Ok((k, key[0] == wire::KEY_PATH_V1 && !node))
}

/// `fd`'s bound name framed in `out` (`abi::channel::name_frame_v1`; an
/// unbound socket's is empty); the framed length.
pub(super) fn local_frame(fd: u64, out: &mut [u8; 1 + SUN_PATH]) -> usize {
    let slot = slot_of(fd).unwrap_or(Slot::EMPTY);
    wire::name_frame_v1(&slot.local[..usize::from(slot.local_len)], out).unwrap_or(0)
}

/// connect of a datagram socket: the peer its sends go to (AF_UNSPEC
/// forgets it). The name must be bound now.
fn connect_datagram(fd: u64, addr: u64, len: u64) -> i64 {
    // SAFETY: the caller's address (a fault is its own, as in Linux).
    if addr != 0 && len >= 2 && unsafe { (addr as *const u16).read_unaligned() } == 0 {
        if let Some(mut slot) = slot_of(fd) {
            slot.peer_len = 0;
            put(slot);
        }
        return 0;
    }
    let mut name = [0u8; SUN_PATH];
    let n = match sockaddr(addr, len, &mut name) {
        Ok(0) => return -EINVAL,
        Ok(n) => n,
        Err(errno) => return errno,
    };
    let mut key = [0u8; wire::MAX_KEY_V1];
    let (key_len, node) = match key_of(&name[..n], false, &mut key) {
        Ok(k) => k,
        Err(errno) => return errno,
    };
    if !probe(&key[..key_len], false) {
        return if key[0] == wire::KEY_PATH_V1 && !node {
            -ENOENT
        } else {
            -ECONNREFUSED
        };
    }
    let mut slot = slot_of(fd).unwrap_or(Slot::EMPTY);
    slot.fd = fd as i32;
    slot.peer[..n].copy_from_slice(&name[..n]);
    slot.peer_len = n as u8;
    if !put(slot) {
        return -ENOBUFS;
    }
    0
}

/// Whether number `fd` closes on exec.
/// Whether the socket's number is close-on-exec, from its word (QUERY
/// reports the table's flags). Not F_GETFD: under a Linux syscall filter a
/// call of the libOS's own is judged too, and fcntl's judgment would replace
/// the thread's ticket for the listen or connect being served (F1).
fn cloexec(word: u32) -> bool {
    u64::from(word) & O_CLOEXEC != 0
}

fn listen(fd: u64, backlog: u64) -> i64 {
    match pipe::kind(fd) {
        pipe::LISTENER => return 0,
        pipe::UNCONNECTED => {}
        _ => return -EINVAL,
    }
    let Some(slot) = slot_of(fd).filter(|s| s.key_len != 0) else {
        return -EINVAL;
    };
    let word = match word_of(fd) {
        Ok(word) => word,
        Err(errno) => return errno,
    };
    if linux_type(word) == SOCK_DGRAM {
        return -EOPNOTSUPP;
    }
    // Linux queues one more connection than the backlog.
    let records = ((backlog as i32).max(0) as u64 + 1).min(wire::MAX_RECORDS_V1);
    let room = (records * (1 + SUN_PATH as u64)).max(512);
    let ours = (word & !wire::WORD_UNCONNECTED_V1) | wire::WORD_LISTENING_V1;
    let theirs = O_RDWR | (word & wire::WORD_TYPE_MASK_V1);
    let mut ends = [-1i32; 2];
    let rc = svc6_raw(
        NR_CHANNEL,
        wire::OP_CREATE_V1,
        room,
        0,
        wire::RIGHT_RECV_V1 | wire::RIGHT_SEND_V1 << 2 | records << wire::RECORDS_SHIFT_V1,
        ends.as_mut_ptr() as u64,
        wire::create_words_v1(ours, theirs),
    );
    if rc != 0 {
        return if rc == -ENOBUFS { -ENOMEM } else { rc };
    }
    let close = |n: i32| {
        svc6_raw(NR_CLOSE, n as u64, 0, 0, 0, 0, 0);
    };
    // The listener takes the socket's number: the name it held is free.
    let flags = if cloexec(word) { O_CLOEXEC } else { 0 };
    let rc = svc6_raw(NR_DUP3, ends[0] as u64, fd, flags, 0, 0, 0);
    if rc < 0 {
        close(ends[0]);
        close(ends[1]);
        return rc;
    }
    let rc = svc6_raw(
        NR_CHANNEL,
        wire::OP_PUBLISH_V1,
        fd,
        wire::RIGHT_SEND_V1 | wire::PUBLISH_PEER_V1 | wire::PUBLISH_HOLD_V1,
        slot.key.as_ptr() as u64,
        u64::from(slot.key_len),
        0,
    );
    // Only after the publication: close (57) is a call a network RPC stands
    // for (`abi::compat_connection::NETWORK_LINUX_CALLS_V1`), so under a
    // filter its judgment would replace the listen's ticket (F1) before the
    // publication used it (12-10, after stage F1's network table met U-3).
    close(ends[0]);
    close(ends[1]);
    if rc != 0 {
        return if rc == -EEXIST { -EADDRINUSE } else { rc };
    }
    let passcred = pipe::passcred(fd);
    pipe::set(
        fd,
        pipe::LISTENER | if passcred { pipe::PASSCRED } else { 0 },
    );
    0
}

/// A blocking call's wait between two tries: `ticks` so far. The libOS's
/// own sleep (the Kernel has no nanosleep, stage B2-3): a signal ends it.
fn pause(ticks: &mut u32) -> Result<(), i64> {
    let ms = 1i64 << (*ticks).min(5);
    *ticks += 1;
    let ts = [0i64, ms * 1_000_000];
    let rc = super::signal::sleep(super::signal::NR_NANOSLEEP, ts.as_ptr() as u64, 0, 0, 0);
    if rc == 0 { Ok(()) } else { Err(rc) }
}

fn connect(fd: u64, addr: u64, len: u64) -> i64 {
    let kind = pipe::kind(fd);
    if kind == pipe::BOUND
        || (kind == pipe::UNCONNECTED && word_of(fd).is_ok_and(|w| linux_type(w) == SOCK_DGRAM))
    {
        return connect_datagram(fd, addr, len);
    }
    match kind {
        pipe::UNCONNECTED => {}
        pipe::LISTENER => return -EINVAL,
        _ => return -EISCONN,
    }
    let word = match word_of(fd) {
        Ok(word) => word,
        Err(errno) => return errno,
    };
    let ty = linux_type(word);
    let mut name = [0u8; SUN_PATH];
    let n = match sockaddr(addr, len, &mut name) {
        Ok(0) => return -EINVAL,
        Ok(n) => n,
        Err(errno) => return errno,
    };
    let mut key = [0u8; wire::MAX_KEY_V1];
    let (key_len, node) = match key_of(&name[..n], false, &mut key) {
        Ok(k) => k,
        Err(errno) => return errno,
    };
    let own = slot_of(fd);
    let mut frame = [0u8; 1 + SUN_PATH];
    let framed = wire::name_frame_v1(
        own.as_ref()
            .map_or(&[][..], |s| &s.local[..usize::from(s.local_len)]),
        &mut frame,
    )
    .unwrap_or(0);
    let type_word = word & wire::WORD_TYPE_MASK_V1;
    let request = wire::OfferV1 {
        capacity: [CAPACITY, CAPACITY],
        records: if ty == SOCK_STREAM {
            STREAM_RECORDS
        } else {
            PACKET_RECORDS
        },
        flags: if cloexec(word) {
            wire::CREATE_CLOEXEC_V1
        } else {
            0
        },
        words: wire::create_words_v1(O_RDWR | (word & O_NONBLOCK) | type_word, O_RDWR | type_word),
        number: fd + 1,
        bytes: frame.as_ptr() as u64,
        length: framed as u64,
    };
    let mut ticks = 0;
    loop {
        let rc = svc6_raw(
            NR_CHANNEL,
            wire::OP_OFFER_V1,
            key.as_ptr() as u64,
            key_len as u64,
            (&raw const request) as u64,
            wire::OFFER_BYTES_V1 as u64,
            0,
        );
        match rc {
            r if r >= 0 => break,
            r if r == blocking::WOULD_BLOCK => {
                if word & O_NONBLOCK != 0 {
                    return -EAGAIN;
                }
                if let Err(errno) = pause(&mut ticks) {
                    return errno;
                }
            }
            // No entry: a path outside the files mount names nothing; a
            // node or an abstract name is a socket no one listens on.
            r if r == -ENOENT => {
                return if key[0] == wire::KEY_PATH_V1 && !node {
                    -ENOENT
                } else {
                    -ECONNREFUSED
                };
            }
            r if r == -EPIPE || r == -ESTALE => return -ECONNREFUSED,
            r if r == -ENOBUFS => return -EAGAIN,
            r => return r,
        }
    }
    let passcred = pipe::passcred(fd);
    let kind = if ty == SOCK_STREAM {
        pipe::STREAM
    } else {
        pipe::SEQPACKET
    };
    pipe::set(fd, kind | if passcred { pipe::PASSCRED } else { 0 });
    let mut slot = own.unwrap_or(Slot::EMPTY);
    slot.fd = fd as i32;
    slot.peer[..n].copy_from_slice(&name[..n]);
    slot.peer_len = n as u8;
    put(slot);
    0
}

/// accept and accept4: one queued connection's end.
fn accept(fd: u64, addr: u64, lenp: u64, flags: u64) -> i64 {
    if flags & !(SOCK_NONBLOCK | SOCK_CLOEXEC) != 0 {
        return -EINVAL;
    }
    if pipe::kind(fd) != pipe::LISTENER {
        return -EINVAL;
    }
    #[repr(C)]
    struct Info {
        head: wire::RecvInfoV1,
        number: i32,
    }
    let mut info = Info {
        head: wire::RecvInfoV1::default(),
        number: -1,
    };
    let mut frame = [0u8; 1 + SUN_PATH];
    let mut x4 = wire::RECV_TRUNCATE_V1 | 1 << wire::COUNT_SHIFT_V1;
    if flags & SOCK_CLOEXEC != 0 {
        x4 |= wire::RECV_CLOEXEC_V1;
    }
    let mut waiter = None;
    let number = loop {
        let rc = svc6_raw(
            NR_CHANNEL,
            wire::OP_RECV_V1,
            fd,
            frame.as_mut_ptr() as u64,
            frame.len() as u64,
            x4,
            (&raw mut info) as u64,
        );
        if rc == blocking::WOULD_BLOCK {
            super::epoll::drained(fd);
            match word_of(fd) {
                Ok(word) if word & O_NONBLOCK != 0 => return -EAGAIN,
                Ok(_) => {}
                Err(errno) => return errno,
            }
            let w = waiter.get_or_insert_with(|| blocking::Waiter::new(fd as i32, POLLIN, true));
            if let Err(errno) = w.wait() {
                return if errno == -rules::EINTR {
                    rules::after_signal(0)
                } else {
                    errno
                };
            }
            continue;
        }
        if rc < 0 {
            return rc;
        }
        super::epoll::received(fd, info.head.record);
        if info.head.objects == 1 && info.number >= 0 {
            break info.number;
        }
        // A record without a connection is no connection.
        if info.head.flags & wire::RECV_RECORD_V1 == 0 {
            return -EINVAL;
        }
    };
    let number = number as u64;
    let word = word_of(number).unwrap_or(0);
    if flags & SOCK_NONBLOCK != 0 {
        svc6_raw(NR_FCNTL, number, F_SETFL, u64::from(O_NONBLOCK), 0, 0, 0);
    }
    let kind = match linux_type(word) {
        SOCK_SEQPACKET => pipe::SEQPACKET,
        SOCK_DGRAM => pipe::DGRAM,
        _ => pipe::STREAM,
    };
    let passcred = pipe::passcred(fd);
    pipe::set(number, kind | if passcred { pipe::PASSCRED } else { 0 });
    let mut slot = Slot::EMPTY;
    slot.fd = number as i32;
    if let Some(own) = slot_of(fd) {
        slot.local = own.local;
        slot.local_len = own.local_len;
    }
    let got = info.head.record.min(frame.len() as u64) as usize;
    if let Some((peer, _)) = wire::name_unframe_v1(&frame[..got]) {
        slot.peer[..peer.len()].copy_from_slice(peer);
        slot.peer_len = peer.len() as u8;
    }
    put(slot);
    if addr != 0 {
        let put = write_name(addr, lenp, &slot.peer[..usize::from(slot.peer_len)]);
        if put < 0 {
            return put;
        }
    }
    number as i64
}

/// A `struct sockaddr_un` of `name` at `addr`, cut to `*lenp`; `*lenp` is
/// its whole length.
pub(super) fn write_name(addr: u64, lenp: u64, name: &[u8]) -> i64 {
    if lenp == 0 {
        return -EFAULT;
    }
    // SAFETY: the caller's length (a fault is its own).
    let len = unsafe { (lenp as *const u32).read_unaligned() };
    if (len as i32) < 0 {
        return -EINVAL;
    }
    let mut raw = [0u8; 2 + SUN_PATH + 1];
    raw[..2].copy_from_slice(&(AF_UNIX as u16).to_ne_bytes());
    raw[2..2 + name.len()].copy_from_slice(name);
    // A path is given with its NUL; an abstract name without.
    let whole = 2 + name.len() + usize::from(!name.is_empty() && name[0] != 0);
    let n = (len as usize).min(whole);
    if n != 0 {
        let put = pipe::copy_out(addr, &raw[..n]);
        if put < 0 {
            return put;
        }
    }
    pipe::copy_out(lenp, &(whole as u32).to_ne_bytes())
}

fn name_of(fd: u64, addr: u64, lenp: u64, own: bool) -> i64 {
    if addr == 0 {
        return -EFAULT;
    }
    let kind = pipe::kind(fd);
    let connected_datagram = slot_of(fd).is_some_and(|s| s.peer_len != 0);
    if !own
        && !connected_datagram
        && kind != pipe::STREAM
        && kind != pipe::SEQPACKET
        && kind != pipe::DGRAM
    {
        return -ENOTCONN;
    }
    let slot = slot_of(fd).unwrap_or(Slot::EMPTY);
    let name = if own {
        &slot.local[..usize::from(slot.local_len)]
    } else {
        &slot.peer[..usize::from(slot.peer_len)]
    };
    write_name(addr, lenp, name)
}

/// A call on a socket that is not connected, or a listener. A datagram
/// socket's send goes by name (`unix.rs`, stage U-4).
fn idle(nr: u64, fd: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
    let listener = pipe::kind(fd) == pipe::LISTENER;
    if !listener
        && matches!(
            nr,
            NR_WRITE | NR_WRITEV | NR_SENDTO | NR_SENDMSG | NR_SENDMMSG
        )
        && word_of(fd).is_ok_and(|w| linux_type(w) == SOCK_DGRAM)
    {
        return super::unix::datagram(nr, fd, b, c, d, e, f);
    }
    match nr {
        NR_READ | NR_READV | NR_RECVFROM | NR_RECVMSG | NR_RECVMMSG => {
            if listener {
                -EINVAL
            } else {
                -ENOTCONN
            }
        }
        NR_WRITE | NR_WRITEV | NR_SENDTO | NR_SENDMSG | NR_SENDMMSG => -ENOTCONN,
        NR_SHUTDOWN => {
            if listener {
                0
            } else {
                -ENOTCONN
            }
        }
        NR_LSEEK => -ESPIPE,
        NR_FSTAT => {
            let ret = super::descriptor::fstat(fd, b);
            if ret != 0 {
                return ret;
            }
            // SAFETY: the stat the Kernel just wrote there (st_mode at 16).
            let mode = unsafe { ((b + 16) as *const u32).read_unaligned() };
            pipe::copy_out(b + 16, &(mode & !0o170000 | pipe::S_IFSOCK).to_ne_bytes())
        }
        NR_IOCTL if b == FIONREAD => pipe::copy_out(c, &0i32.to_ne_bytes()),
        NR_FCNTL => {
            let ret = svc6(NR_FCNTL, fd, b, c, 0, 0, 0);
            if b == F_GETFL && ret >= 0 {
                ret & !i64::from(wire::WORD_TYPE_MASK_V1 | wire::WORD_STATE_MASK_V1)
            } else {
                ret
            }
        }
        NR_GETSOCKOPT => getsockopt(fd, b, c, d, e, listener),
        NR_SETSOCKOPT => {
            if b as u32 as u64 != SOL_SOCKET {
                return -ENOPROTOOPT;
            }
            if c as u32 as u64 == SO_PASSCRED && e >= 4 && d != 0 {
                // SAFETY: the caller's option (a fault is its own).
                let on = unsafe { (d as *const i32).read_unaligned() } != 0;
                let kind = pipe::kind(fd);
                pipe::set(fd, kind | if on { pipe::PASSCRED } else { 0 });
            }
            0
        }
        _ => svc6(nr, fd, b, c, d, e, 0),
    }
}

fn getsockopt(fd: u64, level: u64, name: u64, at: u64, lenp: u64, listener: bool) -> i64 {
    if level as u32 as u64 != SOL_SOCKET {
        return -ENOPROTOOPT;
    }
    if lenp == 0 || at == 0 {
        return -EFAULT;
    }
    // SAFETY: the caller's option length (a fault is its own).
    let len = unsafe { (lenp as *const u32).read_unaligned() };
    if (len as i32) < 0 {
        return -EINVAL;
    }
    let word = match word_of(fd) {
        Ok(word) => word,
        Err(errno) => return errno,
    };
    let put = |value: &[u8]| {
        let n = (len as usize).min(value.len());
        let rc = pipe::copy_out(at, &value[..n]);
        if rc < 0 {
            return rc;
        }
        pipe::copy_out(lenp, &(n as u32).to_ne_bytes())
    };
    let int = |v: u64| put(&(v as i32).to_ne_bytes());
    match name as u32 as u64 {
        SO_TYPE => int(linux_type(word)),
        SO_ACCEPTCONN => int(u64::from(listener)),
        SO_ERROR | SO_PROTOCOL => int(0),
        SO_DOMAIN => int(AF_UNIX),
        SO_SNDBUF | SO_RCVBUF => int(CAPACITY),
        SO_PASSCRED => int(u64::from(pipe::passcred(fd))),
        // Linux: a connected socket's peer at connect, a listener's own
        // creator at listen (its channel's other end is its own), nobody
        // (0, -1, -1) for a socket that is neither.
        SO_PEERCRED => {
            let ids = if word & wire::WORD_UNCONNECTED_V1 != 0 && !listener {
                [0, u32::MAX, u32::MAX]
            } else {
                match pipe::query(fd) {
                    Ok(q) => [q.peer_pid, q.peer_uid, q.peer_gid],
                    Err(errno) => return errno,
                }
            };
            let mut data = [0u8; 12];
            for (i, w) in ids.iter().enumerate() {
                data[4 * i..4 * i + 4].copy_from_slice(&w.to_ne_bytes());
            }
            put(&data)
        }
        _ => -ENOPROTOOPT,
    }
}

/// Whether the table of names has `key` (or with `prefix`, a key that
/// starts with it), as the Kernel shows it to this process.
fn probe(key: &[u8], prefix: bool) -> bool {
    let mut flags = wire::OPEN_PROBE_V1;
    if prefix {
        flags |= wire::OPEN_PREFIX_V1;
    }
    svc6_raw(
        NR_CHANNEL,
        wire::OP_OPEN_V1,
        key.as_ptr() as u64,
        key.len() as u64,
        flags,
        0,
        0,
    ) == 0
}

/// The roots whose names have no node: a name below them is in the table.
fn below_run(path: &[u8]) -> bool {
    linux_libos::run_names::below_run(path)
}

/// A directory `/run/user/<n>` is its user's alone, as the Kernel made it.
fn private_dir(path: &[u8]) -> bool {
    path.strip_prefix(b"/run/user/")
        .is_some_and(|rest| !rest.is_empty() && rest.iter().all(u8::is_ascii_digit))
}

/// The stat (`newfstatat`, `statx`) or access (`faccessat`, `faccessat2`)
/// of a name below `/run` or `/var/run` the Kernel's files do not have
/// (stage U-3): a socket when the table of names has it, a directory when
/// it has a name below. `None`: the Kernel's answer stands.
pub(super) fn run_name(nr: u64, dirfd: u64, at: u64, c: u64, e: u64) -> Option<i64> {
    if !matches!(nr, NR_NEWFSTATAT | NR_STATX | NR_FACCESSAT | NR_FACCESSAT2) {
        return None;
    }
    let mut path = [0u8; PATH];
    let length = run_path(dirfd, at, &mut path)?;
    let path = &path[..length];
    let mut key = [0u8; wire::MAX_KEY_V1];
    let k = wire::key_v1(wire::KEY_PATH_V1, path, &mut key)?;
    let mode = if probe(&key[..k], false) {
        pipe::S_IFSOCK | 0o777
    } else {
        // A directory holds a name: the key of its path and a slash.
        let mut below = [0u8; wire::MAX_KEY_V1];
        below[..k].copy_from_slice(&key[..k]);
        *below.get_mut(k)? = b'/';
        if !probe(&below[..k + 1], true) {
            return None;
        }
        S_IFDIR | if private_dir(path) { 0o700 } else { 0o755 }
    };
    Some(match nr {
        NR_NEWFSTATAT => {
            let mut st = [0u8; 128];
            st[16..20].copy_from_slice(&mode.to_ne_bytes());
            st[20..24].copy_from_slice(&1u32.to_ne_bytes());
            st[56..60].copy_from_slice(&4096u32.to_ne_bytes());
            pipe::copy_out(c, &st)
        }
        NR_STATX => {
            const STATX_BASIC: u32 = 0x1 | 0x2 | 0x4 | 0x8 | 0x10;
            let mut stx = [0u8; 256];
            stx[0..4].copy_from_slice(&STATX_BASIC.to_ne_bytes());
            stx[4..8].copy_from_slice(&4096u32.to_ne_bytes());
            stx[16..20].copy_from_slice(&1u32.to_ne_bytes());
            stx[28..30].copy_from_slice(&(mode as u16).to_ne_bytes());
            pipe::copy_out(e, &stx)
        }
        _ => 0,
    })
}

/// mkdirat of a directory below `/run` or `/var/run` the Kernel's files
/// refused: such directories hold only names of the table, so making one
/// (`mkdir -p`) succeeds.
pub(super) fn run_dir(dirfd: u64, at: u64, ret: i64) -> i64 {
    if ret == 0 || !matches!(-ret, ENOENT | EROFS | EACCES | EPERM) {
        return ret;
    }
    let mut path = [0u8; PATH];
    if run_path(dirfd, at, &mut path).is_some() {
        0
    } else {
        ret
    }
}

/// The caller's name `at` of a call with directory `dirfd`, in its lexical
/// absolute form, when it is below `/run` or `/var/run`.
fn run_path(dirfd: u64, at: u64, path: &mut [u8; PATH]) -> Option<usize> {
    const AT_FDCWD: u64 = -100i64 as u64;
    if at < 0x1000 {
        return None;
    }
    let mut raw = [0u8; PATH];
    let mut n = 0;
    while n < PATH {
        // SAFETY: the caller's name, up to its NUL (a fault is its own).
        let byte = unsafe { ((at + n as u64) as *const u8).read_volatile() };
        if byte == 0 {
            break;
        }
        raw[n] = byte;
        n += 1;
    }
    if n == 0 || n == PATH || (raw[0] != b'/' && dirfd != AT_FDCWD) {
        return None;
    }
    let length = absolute(&raw[..n], path).ok()?;
    below_run(&path[..length]).then_some(length)
}
