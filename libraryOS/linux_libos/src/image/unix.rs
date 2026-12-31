//! AF_UNIX socket pairs over the Kernel's channels (stage U-2).
//!
//! socketpair makes a two-way channel (`abi::channel`): both ends send and
//! receive, a 256 KiB queue each way and a queue of records each way. The
//! Kernel keeps the bytes, the records, the holders of each end, the
//! threads armed on them and each end's creator; fork, dup, SCM_RIGHTS and
//! exec carry the ends as any descriptor. Per number this image keeps only
//! the end's kind and SO_PASSCRED (`pipe::CHANNEL`); the kind is also in the
//! end's descriptor flags word, which the Kernel keeps unread, so an end
//! this image did not make is known from a query.
//!
//! Linux's meaning is here. SOCK_STREAM moves bytes; a send with rights or
//! credentials is a record whose first receive takes them, and a receive
//! never runs past it. SOCK_SEQPACKET and SOCK_DGRAM send each message as
//! one record queued whole (EMSGSIZE beyond the capacity); a receive takes
//! one and drops what does not fit (MSG_TRUNC). The control messages
//! (SCM_RIGHTS, SCM_CREDENTIALS), the msghdr and iovec handling, MSG_*
//! flags, socket options, SO_PEERCRED's ucred (the peer end's creator),
//! shutdown (a narrowing of the end's rights), EPIPE and SIGPIPE (raised by
//! the dispatch), O_NONBLOCK and the waits (an arming between attempts) are
//! the libOS's. One send or receive is one Kernel call when it does not
//! wait: an iovec of several parts is gathered on the stack, or in a
//! mapping of its own when larger, and a stream may take one call per part.
//! A credential the application names must be its own; the stamp the
//! receiver sees is the Kernel's.
//!
//! A datagram socket bound to a name (stage U-4, `named.rs`) receives on
//! its own channel's receiving end: each record is its sender's framed
//! name, then the message (recvfrom and recvmsg report the name). A send to
//! a name opens the receiving socket's sending end by the name's key,
//! queues one record and closes it; a datagram socket's send without a
//! name goes to the peer connect named.
//!
//! Under a Linux syscall filter the Kernel admits a channel operation only
//! on its judgment of the application's call (F1): only sendmsg and
//! sendmmsg pass rights, only recvmsg takes them. A call from a rewritten
//! site is issued again through the filter first (`patch::judged_call`).
use abi::channel as wire;
use linux_libos::cmsg::{self, HEADER};
use linux_libos::transfer as rules;

use super::pipe::{self, BOUND, DGRAM, PASSCRED, SEQPACKET, STREAM, UNCONNECTED};
use super::rights::{self, MsgHdr};
use super::{blocking, svc6, svc6_raw};

pub(super) const NR_SOCKETPAIR: u64 = 199;
pub(super) const NR_SENDTO: u64 = 206;
pub(super) const NR_RECVFROM: u64 = 207;
pub(super) const NR_GETSOCKOPT: u64 = 209;
const NR_IOCTL: u64 = 29;
const NR_FCNTL: u64 = 25;
const NR_LSEEK: u64 = 62;
const NR_READ: u64 = 63;
const NR_WRITE: u64 = 64;
const NR_READV: u64 = 65;
const NR_WRITEV: u64 = 66;
const NR_FSTAT: u64 = 80;
const NR_GETPID: u64 = 172;
const NR_GETUID: u64 = 174;
const NR_GETEUID: u64 = 175;
const NR_GETGID: u64 = 176;
const NR_GETEGID: u64 = 177;
const NR_GETSOCKNAME: u64 = 204;
pub(super) const NR_GETPEERNAME: u64 = 205;
const NR_SETSOCKOPT: u64 = 208;
pub(super) const NR_SHUTDOWN: u64 = 210;
const NR_SENDMSG: u64 = 211;
const NR_RECVMSG: u64 = 212;
pub(super) const NR_RECVMMSG: u64 = 243;
const NR_SENDMMSG: u64 = 269;
const NR_CHANNEL: u64 = abi::syscall::SYS_EXO_CHANNEL_V1 as u64;

const AF_UNIX: u64 = 1;
const SOCK_STREAM: u64 = 1;
const SOCK_DGRAM: u64 = 2;
const SOCK_SEQPACKET: u64 = 5;
const SOCK_TYPE_MASK: u64 = 0xf;
const SOCK_NONBLOCK: u64 = 0x800;
const SOCK_CLOEXEC: u64 = 0x8_0000;
const O_RDWR: u64 = 2;
const O_NONBLOCK: u64 = 0x800;
const F_GETFL: u64 = 3;
const FIONREAD: u64 = 0x541b;
const SOL_SOCKET: u64 = 1;
const SO_TYPE: u64 = 3;
const SO_ERROR: u64 = 4;
const SO_SNDBUF: u64 = 7;
const SO_RCVBUF: u64 = 8;
const SO_PASSCRED: u64 = 16;
const SO_PEERCRED: u64 = 17;
const SO_RCVTIMEO: u64 = 20;
const SO_SNDTIMEO: u64 = 21;
const SO_ACCEPTCONN: u64 = 30;
const SO_SNDBUFFORCE: u64 = 32;
const SO_RCVBUFFORCE: u64 = 33;
const SO_PASSSEC: u64 = 34;
const SO_PROTOCOL: u64 = 38;
const SO_DOMAIN: u64 = 39;
const SCM_RIGHTS: i32 = 1;
const SCM_CREDENTIALS: i32 = 2;
const MSG_OOB: u64 = 1;
const MSG_PEEK: u64 = 2;
const MSG_CTRUNC: i32 = 8;
const MSG_TRUNC: u64 = 0x20;
const MSG_DONTWAIT: u64 = 0x40;
const MSG_WAITALL: u64 = 0x100;
const MSG_WAITFORONE: u64 = 0x1_0000;
const MSG_CMSG_CLOEXEC: u64 = 0x4000_0000;
const EPERM: i64 = 1;
const ENOENT: i64 = 2;
const EBADF: i64 = 9;
const EAGAIN: i64 = 11;
const ENOMEM: i64 = 12;
const EFAULT: i64 = 14;
const EINVAL: i64 = 22;
const ESPIPE: i64 = 29;
const EPIPE: i64 = 32;
const EMSGSIZE: i64 = 90;
const ENOPROTOOPT: i64 = 92;
const EPROTONOSUPPORT: i64 = 93;
const EOPNOTSUPP: i64 = 95;
const EISCONN: i64 = 106;
const ECONNREFUSED: i64 = 111;
const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;

/// Bytes queued each way (what SO_SNDBUF and SO_RCVBUF report).
const CAPACITY: u64 = 256 * 1024;
/// Records queued each way: a stream's are its sends with rights or
/// credentials; a datagram socket's are all its messages.
const STREAM_RECORDS: u64 = 64;
const PACKET_RECORDS: u64 = 256;
/// A gather or scatter of several parts up to this size uses the stack.
const STACK: usize = 4096;
/// iovec entries one call takes (a call naming more is cut to these).
const IOV_MAX: usize = 64;
const MAX_OBJECTS: usize = wire::MAX_OBJECTS_V1 as usize;
/// Bytes of a `struct ucred` and its control message's room.
const UCRED: usize = 12;
const CRED_SPACE: usize = 32;

/// The receive output: the Kernel's facts and the numbers it installed;
/// after them (the Kernel writes no further) the sender's name a bound
/// datagram socket's record carried.
#[repr(C)]
struct Info {
    head: wire::RecvInfoV1,
    numbers: [i32; MAX_OBJECTS],
    name: [u8; wire::MAX_NAME_V1],
    name_len: usize,
}

impl Info {
    const fn new() -> Self {
        Self {
            head: wire::RecvInfoV1 {
                record: 0,
                flags: 0,
                objects: 0,
                pid: 0,
                uid: 0,
                gid: 0,
                pad: 0,
            },
            numbers: [-1; MAX_OBJECTS],
            name: [0; wire::MAX_NAME_V1],
            name_len: 0,
        }
    }
}

/// One end as a call sees it.
#[derive(Clone, Copy)]
struct Sock {
    fd: u64,
    kind: u8,
    passcred: bool,
}

impl Sock {
    fn packet(self) -> bool {
        self.kind != STREAM
    }

    fn linux_type(self) -> u64 {
        match self.kind {
            SEQPACKET => SOCK_SEQPACKET,
            DGRAM | BOUND | UNCONNECTED => SOCK_DGRAM,
            _ => SOCK_STREAM,
        }
    }
}

const fn is_socket(kind: u8) -> bool {
    matches!(kind, STREAM | SEQPACKET | DGRAM | BOUND)
}

/// A datagram socket whose sends go by name (bound, or not connected).
const fn by_name(kind: u8) -> bool {
    matches!(kind, BOUND | UNCONNECTED)
}

/// Whether this module answers call `nr` on number `a` now.
pub(super) fn owns(nr: u64, a: u64, b: u64, _c: u64) -> bool {
    if nr == NR_SOCKETPAIR {
        return a as u32 as u64 == AF_UNIX;
    }
    let mut kind = pipe::kind(a);
    // A socket call on a number not known yet is learned now, once, from its
    // Kernel class.
    if kind == 0 && socket_call(nr) {
        kind = pipe::learn(a);
    }
    if !is_socket(kind) {
        return false;
    }
    match nr {
        NR_READ | NR_WRITE | NR_READV | NR_WRITEV | NR_SENDTO | NR_RECVFROM | NR_SENDMSG
        | NR_RECVMSG | NR_SENDMMSG | NR_RECVMMSG | NR_GETSOCKOPT | NR_SETSOCKOPT
        | NR_GETSOCKNAME | NR_GETPEERNAME | NR_SHUTDOWN | NR_LSEEK | NR_FSTAT => true,
        NR_IOCTL => b == FIONREAD,
        NR_FCNTL => b == F_GETFL,
        _ => false,
    }
}

/// The calls only a socket answers.
fn socket_call(nr: u64) -> bool {
    matches!(
        nr,
        NR_SENDTO
            | NR_RECVFROM
            | NR_SENDMSG
            | NR_RECVMSG
            | NR_SENDMMSG
            | NR_RECVMMSG
            | NR_GETSOCKOPT
            | NR_SETSOCKOPT
            | NR_GETSOCKNAME
            | NR_GETPEERNAME
            | NR_SHUTDOWN
    )
}

/// The calls a rewritten site may serve here (`super::fast_mask`).
fn moves(nr: u64) -> bool {
    matches!(
        nr,
        NR_READ
            | NR_WRITE
            | NR_READV
            | NR_WRITEV
            | NR_SENDTO
            | NR_RECVFROM
            | NR_SENDMSG
            | NR_RECVMSG
            | NR_IOCTL
            | NR_FCNTL
            | NR_LSEEK
            | NR_FSTAT
    )
}

/// A call `owns` took.
#[allow(clippy::too_many_arguments)]
pub(super) fn call(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, judged: bool) -> i64 {
    if !judged && moves(nr) && super::arm::rejudges() {
        return super::patch::judged_call(nr, a, b, c, d, e, f);
    }
    if nr == NR_SOCKETPAIR {
        return pair(a, b, c, d, true);
    }
    let s = Sock {
        fd: a,
        kind: pipe::kind(a),
        passcred: pipe::passcred(a),
    };
    serve(s, nr, b, c, d, e, f)
}

/// A vfork child probes its own socket ends. The shared sendmsg and
/// recvmsg paths, including vector calls, resolve and install rights
/// through the calling child's view in rights.rs.
#[allow(clippy::too_many_arguments)]
pub(super) fn child(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> Option<i64> {
    if nr == NR_SOCKETPAIR {
        return (a as u32 as u64 == AF_UNIX).then(|| pair(a, b, c, d, false));
    }
    if !(198..=212).contains(&nr) && !matches!(nr, NR_SENDMMSG | NR_RECVMMSG) {
        return None;
    }
    let kind = pipe::kind_of_word(pipe::query(a).ok()?.flags);
    is_socket(kind).then(|| {
        let s = Sock {
            fd: a,
            kind,
            passcred: false,
        };
        serve(s, nr, b, c, d, e, f)
    })
}

/// The PTY publishes the ends itself, after setup and after moving the
/// slave to a hidden number. No temporary number belongs in the table.
pub(super) fn terminal_pair(ends: &mut [i32; 2]) -> i64 {
    pair(
        AF_UNIX,
        SOCK_STREAM | SOCK_CLOEXEC,
        0,
        ends.as_mut_ptr() as u64,
        false,
    )
}

/// socketpair(AF_UNIX, type, protocol, sv). `mark`: publish the ends in
/// this image's table (never for a vfork child).
fn pair(_domain: u64, ty: u64, protocol: u64, sv: u64, mark: bool) -> i64 {
    let ty = ty as u32 as u64;
    if ty & !(SOCK_TYPE_MASK | SOCK_NONBLOCK | SOCK_CLOEXEC) != 0 {
        return -EINVAL;
    }
    if !matches!(protocol as u32, 0 | 1) {
        return -EPROTONOSUPPORT;
    }
    let (kind, records) = match ty & SOCK_TYPE_MASK {
        SOCK_STREAM => (STREAM, STREAM_RECORDS),
        SOCK_SEQPACKET => (SEQPACKET, PACKET_RECORDS),
        SOCK_DGRAM => (DGRAM, PACKET_RECORDS),
        _ => return -EPROTONOSUPPORT,
    };
    let mut word = wire::RIGHTS_V1 | wire::RIGHTS_V1 << 2 | records << wire::RECORDS_SHIFT_V1;
    if ty & SOCK_CLOEXEC != 0 {
        word |= wire::CREATE_CLOEXEC_V1;
    }
    let status = (O_RDWR | ty & SOCK_NONBLOCK | type_word(kind)) as u32;
    let rc = svc6_raw(
        NR_CHANNEL,
        wire::OP_CREATE_V1,
        CAPACITY,
        CAPACITY,
        word,
        sv,
        wire::create_words_v1(status, status),
    );
    if rc != 0 {
        return if rc == -(abi::errno::ENOBUFS as i64) {
            -(abi::errno::EMFILE as i64)
        } else {
            rc
        };
    }
    if mark {
        // SAFETY: the two numbers the Kernel has just written there.
        let ends = unsafe { (sv as *const [i32; 2]).read_unaligned() };
        for fd in ends {
            pipe::set(fd as u64, kind);
        }
    }
    0
}

const fn type_word(kind: u8) -> u64 {
    (match kind {
        STREAM => wire::WORD_STREAM_V1,
        SEQPACKET => wire::WORD_SEQPACKET_V1,
        _ => wire::WORD_DGRAM_V1,
    }) as u64
}

fn serve(s: Sock, nr: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
    match nr {
        NR_READ => recv_io(s, &[[b, c]], 0, 0, &mut Info::new()),
        NR_WRITE => send_io(s, &[[b, c]], 0, &[], false),
        NR_READV | NR_WRITEV => {
            let mut iov = [[0u64; 2]; IOV_MAX];
            let n = match vector(b, c, &mut iov) {
                Ok(n) => n,
                Err(errno) => return errno,
            };
            if nr == NR_READV {
                recv_io(s, &iov[..n], 0, 0, &mut Info::new())
            } else {
                send_io(s, &iov[..n], 0, &[], false)
            }
        }
        NR_SENDTO => {
            if d & MSG_OOB != 0 {
                return -EOPNOTSUPP;
            }
            if e != 0 && f != 0 {
                match s.kind {
                    SEQPACKET => {}
                    STREAM => return -EISCONN,
                    _ => return send_named(s, &[[b, c]], d, &[], e, f),
                }
            }
            send_io(s, &[[b, c]], d, &[], false)
        }
        NR_RECVFROM => {
            let mut info = Info::new();
            let ret = recv_flags(s, &[[b, c]], d, 0, &mut info).0;
            if ret >= 0 && e != 0 && f != 0 {
                // An unnamed peer: no address.
                let put = if s.kind == BOUND {
                    super::named::write_name(e, f, &info.name[..info.name_len])
                } else {
                    pipe::copy_out(f, &0u32.to_ne_bytes())
                };
                if put < 0 {
                    return put;
                }
            }
            ret
        }
        NR_SENDMSG => sendmsg(s, b, c),
        NR_RECVMSG => recvmsg(s, b, c),
        NR_SENDMMSG => many(s, b, c, d, true),
        NR_RECVMMSG => many(s, b, c, d, false),
        NR_GETSOCKOPT => getsockopt(s, b, c, d, e),
        NR_SETSOCKOPT => setsockopt(s, b, c, d, e),
        NR_GETSOCKNAME | NR_GETPEERNAME => name(b, c),
        NR_SHUTDOWN => {
            let keep = match b as u32 {
                0 => wire::RIGHT_SEND_V1,
                1 => wire::RIGHT_RECV_V1,
                2 => 0,
                _ => return -EINVAL,
            };
            svc6_raw(NR_CHANNEL, wire::OP_NARROW_V1, s.fd, keep, 0, 0, 0)
        }
        NR_LSEEK => -ESPIPE,
        NR_FSTAT => {
            let ret = super::descriptor::fstat(s.fd, b);
            // A terminal's end keeps its own type.
            if ret != 0 || super::pty::visible(s.fd).is_some() {
                return ret;
            }
            // SAFETY: the stat the Kernel just wrote there (st_mode at 16).
            let mode = unsafe { ((b + 16) as *const u32).read_unaligned() };
            pipe::copy_out(b + 16, &(mode & !0o170000 | pipe::S_IFSOCK).to_ne_bytes())
        }
        NR_IOCTL => match pipe::query(s.fd) {
            Ok(info) => {
                let n = if s.packet() {
                    if info.next_flags & wire::RECV_RECORD_V1 != 0 {
                        info.next
                    } else {
                        0
                    }
                } else {
                    info.queued
                };
                pipe::copy_out(c, &(n.min(i32::MAX as u64) as i32).to_ne_bytes())
            }
            Err(errno) => errno,
        },
        NR_FCNTL => {
            let ret = svc6(NR_FCNTL, s.fd, b, c, 0, 0, 0);
            if ret < 0 {
                ret
            } else {
                ret & !(pipe::WORD_TYPE_MASK as i64)
            }
        }
        _ => -EINVAL,
    }
}

/// The application's iovec array `at` of `count` entries (at most
/// `IOV_MAX` taken).
fn vector(at: u64, count: u64, iov: &mut [[u64; 2]; IOV_MAX]) -> Result<usize, i64> {
    if count > linux_libos::direct_read::IOV_MAX {
        return Err(-EINVAL);
    }
    let n = (count as usize).min(IOV_MAX);
    for (i, slot) in iov[..n].iter_mut().enumerate() {
        // SAFETY: the application's iovec array (a fault is its own).
        *slot = unsafe { ((at + 16 * i as u64) as *const [u64; 2]).read_unaligned() };
    }
    Ok(n)
}

/// Whether the end's description is O_NONBLOCK.
fn nonblocking(fd: u64) -> Result<bool, i64> {
    pipe::query(fd).map(|info| info.flags & O_NONBLOCK != 0)
}

/// `op` until it does not answer "would block": waited for on an arming
/// (interruptibly) unless `nonblock` or the description is non-blocking.
fn waited(fd: u64, events: i16, nonblock: bool, moved: u64, mut op: impl FnMut() -> i64) -> i64 {
    let mut waiter = None;
    loop {
        let ret = op();
        if ret != blocking::WOULD_BLOCK {
            return ret;
        }
        match nonblocking(fd) {
            Ok(false) if !nonblock => {}
            Ok(_) => return -EAGAIN,
            Err(errno) => return errno,
        }
        let w = waiter.get_or_insert_with(|| blocking::Waiter::new(fd as i32, events, true));
        if let Err(errno) = w.wait() {
            return if errno == -rules::EINTR {
                rules::after_signal(moved)
            } else {
                errno
            };
        }
    }
}

/// A scratch mapping for a message larger than the stack takes.
struct Scratch {
    at: u64,
    len: u64,
}

impl Scratch {
    fn new(len: u64) -> Result<Self, i64> {
        const PROT_RW: u64 = 3;
        const MAP_PRIVATE_ANONYMOUS: u64 = 0x22;
        // Through the libOS's own address table (stage B3): the Kernel takes
        // only a fixed-form mmap, and the table must know the range.
        let at = super::memory::own_map(len, PROT_RW, MAP_PRIVATE_ANONYMOUS, u64::MAX, 0);
        if at < 0 {
            return Err(-ENOMEM);
        }
        Ok(Self { at: at as u64, len })
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        super::memory::own_unmap(self.at, self.len);
    }
}

/// Copy the parts `iov` into `dst` (at most `len` bytes).
fn gather(iov: &[[u64; 2]], dst: u64, len: u64) {
    let mut at = 0u64;
    for v in iov {
        let n = v[1].min(len - at);
        // SAFETY: the application's buffer (a fault is its own) and ours.
        unsafe {
            core::ptr::copy_nonoverlapping(v[0] as *const u8, (dst + at) as *mut u8, n as usize)
        };
        at += n;
    }
}

/// Copy `len` bytes at `src` into the parts `iov`.
fn scatter(iov: &[[u64; 2]], src: u64, len: u64) {
    let mut at = 0u64;
    for v in iov {
        if at >= len {
            return;
        }
        let n = v[1].min(len - at);
        // SAFETY: ours and the application's buffer (a fault is its own).
        unsafe {
            core::ptr::copy_nonoverlapping((src + at) as *const u8, v[0] as *mut u8, n as usize)
        };
        at += n;
    }
}

/// One send operation.
fn send_once(fd: u64, buffer: u64, length: u64, flags: u64, objects: &[i32]) -> i64 {
    let at = if objects.is_empty() {
        0
    } else {
        objects.as_ptr() as u64
    };
    let ret = svc6_raw(
        NR_CHANNEL,
        wire::OP_SEND_V1,
        fd,
        buffer,
        length,
        flags
            | if objects.iter().any(|n| *n < 0) {
                wire::SEND_GROUPS_V1
            } else {
                0
            }
            | (objects.len() as u64) << wire::COUNT_SHIFT_V1,
        at,
    );
    super::epoll::sent(fd, length, flags & wire::SEND_ALL_OR_NOTHING_V1 != 0, ret);
    ret
}

/// Linux's answer for a refused send of `s`: an end shut for sending (the
/// Kernel's "no right") is EPIPE; a datagram socket without its peer is
/// ECONNREFUSED.
fn sent(s: Sock, ret: i64) -> i64 {
    match ret {
        r if r == -EBADF && pipe::query(s.fd).is_ok() => -EPIPE,
        r if r == -EPIPE && s.kind == DGRAM => -ECONNREFUSED,
        r if r == -(abi::errno::ENOBUFS as i64) => -ENOMEM,
        r => r,
    }
}

/// One application send over `iov`, with `objects` (Kernel numbers) and a
/// stamp when asked (or when the end passes credentials).
fn send_io(s: Sock, iov: &[[u64; 2]], flags: u64, objects: &[i32], stamp: bool) -> i64 {
    if by_name(s.kind) {
        return send_named(s, iov, flags, objects, 0, 0);
    }
    let total = iov.iter().fold(0u64, |sum, v| sum.saturating_add(v[1]));
    let nonblock = flags & MSG_DONTWAIT != 0;
    // A message of a datagram socket always carries its sender (Linux
    // attaches it whenever the receiver has SO_PASSCRED, which a sender
    // cannot see; Chromium's zygote learns its children's pids this way).
    let mut op = if stamp || s.passcred || s.packet() {
        wire::SEND_STAMP_V1
    } else {
        0
    };
    if s.packet() {
        // One message, queued whole as one record.
        if total > CAPACITY {
            return -EMSGSIZE;
        }
        op |= wire::SEND_ALL_OR_NOTHING_V1 | wire::SEND_RECORD_V1;
        let mut stack = [0u8; STACK];
        let scratch;
        let buffer = match iov {
            [] => 0,
            [one] => one[0],
            _ if total as usize <= STACK => {
                gather(iov, stack.as_mut_ptr() as u64, total);
                stack.as_ptr() as u64
            }
            _ => {
                scratch = match Scratch::new(total) {
                    Ok(scratch) => scratch,
                    Err(errno) => return errno,
                };
                gather(iov, scratch.at, total);
                scratch.at
            }
        };
        let ret = waited(s.fd, POLLOUT, nonblock, 0, || {
            send_once(s.fd, buffer, total, op, objects)
        });
        return sent(s, ret);
    }
    // A stream: no bytes, nothing sent (rights need a byte).
    if total == 0 {
        return 0;
    }
    let mut stack = [0u8; STACK];
    let gathered;
    let iov = if iov.len() > 1 && total as usize <= STACK {
        gather(iov, stack.as_mut_ptr() as u64, total);
        gathered = [[stack.as_ptr() as u64, total]];
        &gathered[..]
    } else {
        iov
    };
    let mut done = 0u64;
    let mut objects = objects;
    for v in iov {
        let mut part = 0u64;
        while part < v[1] {
            let moved = done + part;
            let ret = waited(s.fd, POLLOUT, nonblock, moved, || {
                send_once(s.fd, v[0] + part, v[1] - part, op, objects)
            });
            if ret > 0 {
                part += ret as u64;
                // Rights and credentials go with the first part only.
                objects = &[];
                op &= !wire::SEND_STAMP_V1;
                continue;
            }
            if moved != 0 {
                // A part went: the call answers it; a send that then found
                // no reader still raises SIGPIPE.
                if ret == -EPIPE {
                    blocking::sigpipe();
                }
                return moved as i64;
            }
            return sent(s, ret);
        }
        done += part;
    }
    done as i64
}

/// One receive operation into `buffer`.
fn recv_once(fd: u64, buffer: u64, length: u64, flags: u64, room: usize, info: &mut Info) -> i64 {
    let ret = svc6_raw(
        NR_CHANNEL,
        wire::OP_RECV_V1,
        fd,
        buffer,
        length,
        flags
            | if room > 0 { wire::RECV_GROUPS_V1 } else { 0 }
            | (room as u64) << wire::COUNT_SHIFT_V1,
        (info as *mut Info) as u64,
    );
    if ret == blocking::WOULD_BLOCK {
        super::epoll::drained(fd);
    } else if ret >= 0 && flags & wire::RECV_PEEK_V1 == 0 {
        let record = info.head.flags & wire::RECV_RECORD_V1 != 0;
        if record && flags & wire::RECV_TRUNCATE_V1 != 0 {
            // A message goes with what did not fit.
            super::epoll::received(fd, info.head.record);
        } else if record || ret > 0 {
            super::epoll::received(fd, ret as u64);
        }
    }
    ret
}

/// Linux's answer for a refused receive: an end shut for receiving reads
/// end of file.
fn got(s: Sock, ret: i64) -> i64 {
    if ret == -EBADF && pipe::query(s.fd).is_ok() {
        0
    } else {
        ret
    }
}

/// One application receive over `iov`, with room for `room` objects; the
/// Kernel's facts in `info`. The count (with MSG_TRUNC on a datagram socket,
/// the message's whole length) and whether the message was cut.
fn recv_flags(s: Sock, iov: &[[u64; 2]], flags: u64, room: usize, info: &mut Info) -> (i64, bool) {
    if s.kind == BOUND {
        return recv_named(s, iov, flags, room, info);
    }
    let total = iov.iter().fold(0u64, |sum, v| sum.saturating_add(v[1]));
    let nonblock = flags & MSG_DONTWAIT != 0;
    let peek = flags & MSG_PEEK != 0;
    let mut op = 0;
    if peek {
        op |= wire::RECV_PEEK_V1;
    }
    if flags & MSG_CMSG_CLOEXEC != 0 {
        op |= wire::RECV_CLOEXEC_V1;
    }
    if s.packet() && !peek {
        op |= wire::RECV_TRUNCATE_V1;
    }
    let mut stack = [0u8; STACK];
    let scratch;
    let (buffer, length, spread) = match iov {
        [] => (0, 0, false),
        [one] => (one[0], one[1], false),
        _ if total as usize <= STACK => (stack.as_mut_ptr() as u64, total, true),
        _ if s.packet() => {
            scratch = match Scratch::new(total) {
                Ok(scratch) => scratch,
                Err(errno) => return (errno, false),
            };
            (scratch.at, total, true)
        }
        // A large stream receive takes the first part, then whatever is
        // queued for the next ones without waiting.
        _ => return (recv_parts(s, iov, flags, room, info), false),
    };
    let mut done = 0u64;
    loop {
        let ret = waited(s.fd, POLLIN, nonblock, done, || {
            recv_once(s.fd, buffer + done, length - done, op, room, info)
        });
        let ret = got(s, ret);
        if ret < 0 {
            if done != 0 {
                break;
            }
            return (ret, false);
        }
        done += ret as u64;
        // MSG_WAITALL: a stream receive goes on to the whole length (not
        // past a record with rights, nor at end of file).
        if ret == 0
            || s.packet()
            || flags & MSG_WAITALL == 0
            || done >= length
            || peek
            || info.head.objects != 0
        {
            break;
        }
    }
    if spread {
        scatter(iov, buffer, done);
    }
    let whole = info.head.record;
    let cut = s.packet() && info.head.flags & wire::RECV_RECORD_V1 != 0 && whole > done;
    let count = if cut && flags & MSG_TRUNC != 0 {
        whole
    } else {
        done
    };
    (count as i64, cut)
}

fn recv_io(s: Sock, iov: &[[u64; 2]], flags: u64, room: usize, info: &mut Info) -> i64 {
    recv_flags(s, iov, flags, room, info).0
}

/// A stream receive into several parts larger than the stack.
fn recv_parts(s: Sock, iov: &[[u64; 2]], flags: u64, room: usize, info: &mut Info) -> i64 {
    let mut done = 0u64;
    for (i, v) in iov.iter().enumerate() {
        if v[1] == 0 {
            continue;
        }
        let first = done == 0;
        let part = Sock { ..s };
        let mut more = Info::new();
        let target = if first { &mut *info } else { &mut more };
        let ret = recv_flags(
            part,
            &[*v],
            if first { flags } else { flags | MSG_DONTWAIT },
            if first { room } else { 0 },
            target,
        )
        .0;
        if ret < 0 {
            return if first { ret } else { done as i64 };
        }
        done += ret as u64;
        if (ret as u64) < v[1] || ret == 0 || info.head.objects != 0 || i + 1 == iov.len() {
            break;
        }
    }
    done as i64
}

/// The application's sendmsg.
fn sendmsg(s: Sock, msg: u64, flags: u64) -> i64 {
    if flags & MSG_OOB != 0 {
        return -EOPNOTSUPP;
    }
    // SAFETY: the caller's msghdr (a fault is the caller's, as in Linux).
    let hdr = unsafe { (msg as *const MsgHdr).read_unaligned() };
    let named = hdr.name != 0 && hdr.namelen != 0;
    if named && s.kind == STREAM {
        return -EISCONN;
    }
    let mut iov = [[0u64; 2]; IOV_MAX];
    let n = match vector(hdr.iov, hdr.iovlen, &mut iov) {
        Ok(n) => n,
        Err(errno) => return errno,
    };
    let mut app = [0i32; MAX_OBJECTS];
    let mut count = 0usize;
    let mut stamp = false;
    let mut bad = 0i64;
    if hdr.control != 0 && hdr.controllen != 0 {
        if hdr.controllen > 64 * 1024 {
            return -(abi::errno::ENOBUFS as i64);
        }
        // SAFETY: the caller's control buffer (a fault is its own).
        let control = unsafe {
            core::slice::from_raw_parts(hdr.control as *const u8, hdr.controllen as usize)
        };
        cmsg::each(control, |level, kind, data| {
            if bad != 0 {
                return;
            }
            match (level as u64, kind) {
                (SOL_SOCKET, SCM_RIGHTS) => {
                    for i in 0..data.len() / 4 {
                        if count == MAX_OBJECTS {
                            bad = -EINVAL;
                            return;
                        }
                        app[count] = cmsg::fd_at(data, i);
                        count += 1;
                    }
                }
                (SOL_SOCKET, SCM_CREDENTIALS) if data.len() == UCRED => {
                    if !own_credentials(data) {
                        bad = -EPERM;
                    }
                    stamp = true;
                }
                _ => bad = -EINVAL,
            }
        });
    }
    if bad != 0 {
        return bad;
    }
    let mut objects = [0i32; MAX_OBJECTS];
    let mut markers = [-1i32; MAX_OBJECTS];
    let mut marked = 0;
    let sent_objects = match rights::expand(&app[..count], &mut objects, &mut markers, &mut marked)
    {
        Ok(count) => count,
        Err(errno) => {
            for &m in &markers[..marked] {
                svc6(super::eventfd::NR_CLOSE, m as u64, 0, 0, 0, 0, 0);
            }
            return errno;
        }
    };
    let ret = if named && s.kind != SEQPACKET {
        send_named(
            s,
            &iov[..n],
            flags,
            &objects[..sent_objects],
            hdr.name,
            u64::from(hdr.namelen),
        )
    } else {
        send_io(s, &iov[..n], flags, &objects[..sent_objects], stamp)
    };
    for &m in &markers[..marked] {
        svc6(super::eventfd::NR_CLOSE, m as u64, 0, 0, 0, 0, 0);
    }
    ret
}

/// A credential the application names must be its own: its process and one
/// of its uids and gids (the receiver sees the Kernel's stamp).
fn own_credentials(data: &[u8]) -> bool {
    let word = |at: usize| u32::from_ne_bytes([data[at], data[at + 1], data[at + 2], data[at + 3]]);
    let (pid, uid, gid) = (word(0) as i64, word(4) as i64, word(8) as i64);
    // The ids as this process sees them are the libOS's (`ids.rs`).
    let id = |nr| super::ids::call(nr, 0, 0, 0);
    pid == svc6_raw(NR_GETPID, 0, 0, 0, 0, 0, 0)
        && (uid == id(NR_GETUID) || uid == id(NR_GETEUID))
        && (gid == id(NR_GETGID) || gid == id(NR_GETEGID))
}

/// The application's recvmsg.
fn recvmsg(s: Sock, msg: u64, flags: u64) -> i64 {
    if flags & MSG_OOB != 0 {
        return -EOPNOTSUPP;
    }
    // SAFETY: the caller's msghdr.
    let mut hdr = unsafe { (msg as *const MsgHdr).read_unaligned() };
    let mut iov = [[0u64; 2]; IOV_MAX];
    let n = match vector(hdr.iov, hdr.iovlen, &mut iov) {
        Ok(n) => n,
        Err(errno) => return errno,
    };
    let control_len = if hdr.control == 0 {
        0
    } else {
        hdr.controllen as usize
    };
    // Room for the rights the control buffer takes, each with its hidden
    // members.
    let rights_room = control_len
        .saturating_sub(if s.passcred { CRED_SPACE } else { 0 })
        .saturating_sub(HEADER)
        / 4;
    let room = rights_room.saturating_mul(3).min(MAX_OBJECTS);
    let mut info = Info::new();
    let (ret, cut) = recv_flags(s, &iov[..n], flags, room, &mut info);
    if ret < 0 {
        return ret;
    }
    let mut out_flags = 0i32;
    if cut {
        out_flags |= MSG_TRUNC as i32;
    }
    if info.head.flags & wire::RECV_DROPPED_V1 != 0 {
        out_flags |= MSG_CTRUNC;
    }
    let mut used = 0usize;
    if control_len != 0 {
        // SAFETY: the caller's control buffer (a fault is its own).
        let out = unsafe { core::slice::from_raw_parts_mut(hdr.control as *mut u8, control_len) };
        if s.passcred {
            let cred = if info.head.flags & wire::RECV_STAMPED_V1 != 0 {
                Some([info.head.pid, info.head.uid, info.head.gid])
            } else {
                pipe::query(s.fd)
                    .ok()
                    .map(|q| [q.peer_pid, q.peer_uid, q.peer_gid])
            };
            if let Some(cred) = cred {
                let mut data = [0u8; UCRED];
                for (i, word) in cred.iter().enumerate() {
                    data[4 * i..4 * i + 4].copy_from_slice(&word.to_ne_bytes());
                }
                if !cmsg::push(out, &mut used, SOL_SOCKET as i32, SCM_CREDENTIALS, &data) {
                    out_flags |= MSG_CTRUNC;
                }
            }
        }
        let got = info.head.objects as usize;
        if got != 0 {
            let fit = out.len().saturating_sub(used + HEADER) / 4;
            let mut seen = [0i32; MAX_OBJECTS];
            let (k, closed) = rights::adopt(
                &info.numbers[..got.min(MAX_OBJECTS)],
                &mut seen[..fit.min(MAX_OBJECTS)],
            );
            if closed {
                out_flags |= MSG_CTRUNC;
            }
            let mut data = [0u8; 4 * MAX_OBJECTS];
            for (i, fd) in seen[..k].iter().enumerate() {
                data[4 * i..4 * i + 4].copy_from_slice(&fd.to_ne_bytes());
            }
            if k != 0
                && !cmsg::push(
                    out,
                    &mut used,
                    SOL_SOCKET as i32,
                    SCM_RIGHTS,
                    &data[..4 * k],
                )
            {
                out_flags |= MSG_CTRUNC;
            }
        }
    } else if info.head.objects != 0 {
        out_flags |= MSG_CTRUNC;
    }
    hdr.controllen = used as u64;
    hdr.flags = out_flags;
    hdr.namelen = if s.kind == BOUND && hdr.name != 0 {
        match put_address(hdr.name, hdr.namelen, &info.name[..info.name_len]) {
            Ok(whole) => whole,
            Err(errno) => return errno,
        }
    } else {
        0
    };
    // SAFETY: the caller's msghdr.
    unsafe { (msg as *mut MsgHdr).write_unaligned(hdr) };
    ret
}

/// sendmmsg and recvmmsg: one call per message (a datagram vector is rare
/// on a pair). The count done, or the first error.
fn many(s: Sock, vec: u64, count: u64, flags: u64, send: bool) -> i64 {
    const MMSGHDR: u64 = 64;
    let count = count.min(1024);
    let mut done = 0u64;
    while done < count {
        let entry = vec + done * MMSGHDR;
        let mut f = flags & !MSG_WAITFORONE;
        if !send && done != 0 && flags & MSG_WAITFORONE != 0 {
            f |= MSG_DONTWAIT;
        }
        let ret = if send {
            sendmsg(s, entry, f)
        } else {
            recvmsg(s, entry, f)
        };
        if ret < 0 {
            return if done != 0 { done as i64 } else { ret };
        }
        // SAFETY: the caller's mmsghdr's msg_len (a fault is its own).
        unsafe { ((entry + 56) as *mut u32).write_unaligned(ret as u32) };
        done += 1;
    }
    done as i64
}

/// The integer or ucred value of an option, written as Linux does.
fn put_option(value: &[u8], at: u64, lenp: u64, len: u32) -> i64 {
    let n = (len as usize).min(value.len());
    let put = pipe::copy_out(at, &value[..n]);
    if put < 0 {
        return put;
    }
    pipe::copy_out(lenp, &(n as u32).to_ne_bytes())
}

fn getsockopt(s: Sock, level: u64, name: u64, at: u64, lenp: u64) -> i64 {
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
    let int = |v: u64| put_option(&(v as i32).to_ne_bytes(), at, lenp, len);
    match name as u32 as u64 {
        SO_TYPE => int(s.linux_type()),
        SO_ERROR | SO_ACCEPTCONN | SO_PROTOCOL => int(0),
        SO_DOMAIN => int(AF_UNIX),
        SO_SNDBUF | SO_RCVBUF => int(CAPACITY),
        SO_PASSCRED => int(u64::from(s.passcred)),
        SO_PEERCRED => {
            if (len as usize) < UCRED {
                return -EINVAL;
            }
            match pipe::query(s.fd) {
                Ok(q) => {
                    let mut data = [0u8; UCRED];
                    for (i, word) in [q.peer_pid, q.peer_uid, q.peer_gid].iter().enumerate() {
                        data[4 * i..4 * i + 4].copy_from_slice(&word.to_ne_bytes());
                    }
                    put_option(&data, at, lenp, len)
                }
                Err(errno) => errno,
            }
        }
        _ => -ENOPROTOOPT,
    }
}

fn setsockopt(s: Sock, level: u64, name: u64, at: u64, len: u64) -> i64 {
    if level as u32 as u64 != SOL_SOCKET {
        return -ENOPROTOOPT;
    }
    match name as u32 as u64 {
        SO_PASSCRED => {
            if (len as u32) < 4 || at == 0 {
                return -EINVAL;
            }
            // SAFETY: the caller's option (a fault is its own).
            let on = unsafe { (at as *const i32).read_unaligned() } != 0;
            let word = s.kind | if on { PASSCRED } else { 0 };
            pipe::set(s.fd, word);
            0
        }
        // Capacities are fixed at creation; timeouts and security labels
        // are accepted and have no effect.
        SO_SNDBUF | SO_RCVBUF | SO_SNDBUFFORCE | SO_RCVBUFFORCE | SO_SNDTIMEO | SO_RCVTIMEO
        | SO_PASSSEC => 0,
        _ => -ENOPROTOOPT,
    }
}

/// getsockname and getpeername: an unnamed AF_UNIX address.
fn name(at: u64, lenp: u64) -> i64 {
    if at == 0 || lenp == 0 {
        return -EFAULT;
    }
    // SAFETY: the caller's address length (a fault is its own).
    let len = unsafe { (lenp as *const u32).read_unaligned() };
    if (len as i32) < 0 {
        return -EINVAL;
    }
    let family = (AF_UNIX as u16).to_ne_bytes();
    let n = (len as usize).min(family.len());
    let put = pipe::copy_out(at, &family[..n]);
    if put < 0 {
        return put;
    }
    pipe::copy_out(lenp, &2u32.to_ne_bytes())
}

/// A datagram send of a socket that is not a connected pair's end (stage
/// U-4, `named.rs`'s idle socket): write, writev, sendto, sendmsg and
/// sendmmsg go by name.
pub(super) fn datagram(nr: u64, fd: u64, b: u64, c: u64, d: u64, e: u64, f: u64) -> i64 {
    let s = Sock {
        fd,
        kind: UNCONNECTED,
        passcred: pipe::passcred(fd),
    };
    match nr {
        NR_WRITE => send_named(s, &[[b, c]], 0, &[], 0, 0),
        NR_WRITEV => {
            let mut iov = [[0u64; 2]; IOV_MAX];
            match vector(b, c, &mut iov) {
                Ok(n) => send_named(s, &iov[..n], 0, &[], 0, 0),
                Err(errno) => errno,
            }
        }
        NR_SENDTO if d & MSG_OOB != 0 => -EOPNOTSUPP,
        NR_SENDTO => send_named(s, &[[b, c]], d, &[], e, f),
        NR_SENDMSG => sendmsg(s, b, c),
        _ => many(s, b, c, d, true),
    }
}

/// One datagram to the socket named `addr` (`len` bytes of sockaddr_un),
/// or with `addr` 0 to the peer connect named: the receiver's sending end
/// opened by the name's key, one record of the sender's framed bound name
/// and the message (with `objects` and the sender's stamp), and the end
/// closed again. The count is the message's.
fn send_named(s: Sock, iov: &[[u64; 2]], flags: u64, objects: &[i32], addr: u64, len: u64) -> i64 {
    const O_WRONLY: u64 = 1;
    let mut key = [0u8; wire::MAX_KEY_V1];
    let found = if addr == 0 {
        super::named::peer_key(s.fd, &mut key)
    } else {
        super::named::dest_key(addr, len, &mut key)
    };
    let (key_len, missing_is_enoent) = match found {
        Ok(k) => k,
        Err(errno) => return errno,
    };
    let total = iov.iter().fold(0u64, |sum, v| sum.saturating_add(v[1]));
    let mut frame = [0u8; 1 + wire::MAX_NAME_V1];
    let framed = super::named::local_frame(s.fd, &mut frame) as u64;
    let whole = framed + total;
    if whole > CAPACITY {
        return -EMSGSIZE;
    }
    let mut stack = [0u8; STACK];
    let scratch;
    let buffer = if whole as usize <= STACK {
        stack.as_mut_ptr() as u64
    } else {
        scratch = match Scratch::new(whole) {
            Ok(scratch) => scratch,
            Err(errno) => return errno,
        };
        scratch.at
    };
    // SAFETY: our buffer of `whole` bytes.
    unsafe { core::ptr::copy_nonoverlapping(frame.as_ptr(), buffer as *mut u8, framed as usize) };
    gather(iov, buffer + framed, total);
    let nonblock = flags & MSG_DONTWAIT != 0 || matches!(nonblocking(s.fd), Ok(true));
    let opened = svc6_raw(
        NR_CHANNEL,
        wire::OP_OPEN_V1,
        key.as_ptr() as u64,
        key_len as u64,
        wire::OPEN_CLOEXEC_V1,
        O_WRONLY | type_word(DGRAM),
        0,
    );
    if opened < 0 {
        return match opened {
            r if r == -ENOENT && !missing_is_enoent => -ECONNREFUSED,
            r => r,
        };
    }
    let end = opened as u64;
    let op = wire::SEND_STAMP_V1 | wire::SEND_ALL_OR_NOTHING_V1 | wire::SEND_RECORD_V1;
    let ret = waited(end, POLLOUT, nonblock, 0, || {
        send_once(end, buffer, whole, op, objects)
    });
    svc6(super::eventfd::NR_CLOSE, end, 0, 0, 0, 0, 0);
    match ret {
        n if n >= 0 => total as i64,
        // The receiver closed meanwhile.
        r if r == -EPIPE => -ECONNREFUSED,
        r if r == -(abi::errno::ENOBUFS as i64) => -ENOMEM,
        r => r,
    }
}

/// One receive of a bound datagram socket into `iov`: the record whole (its
/// sender's framed name, then the message), the name kept in `info`, the
/// message scattered; the count (with MSG_TRUNC, the message's whole
/// length) and whether it was cut.
fn recv_named(s: Sock, iov: &[[u64; 2]], flags: u64, room: usize, info: &mut Info) -> (i64, bool) {
    let total = iov.iter().fold(0u64, |sum, v| sum.saturating_add(v[1]));
    let nonblock = flags & MSG_DONTWAIT != 0;
    let peek = flags & MSG_PEEK != 0;
    let mut op = if peek {
        wire::RECV_PEEK_V1
    } else {
        wire::RECV_TRUNCATE_V1
    };
    if flags & MSG_CMSG_CLOEXEC != 0 {
        op |= wire::RECV_CLOEXEC_V1;
    }
    let length =
        (total + 1 + wire::MAX_NAME_V1 as u64).min(CAPACITY + 1 + wire::MAX_NAME_V1 as u64);
    let mut stack = [0u8; STACK];
    let scratch;
    let buffer = if length as usize <= STACK {
        stack.as_mut_ptr() as u64
    } else {
        scratch = match Scratch::new(length) {
            Ok(scratch) => scratch,
            Err(errno) => return (errno, false),
        };
        scratch.at
    };
    let ret = waited(s.fd, POLLIN, nonblock, 0, || {
        recv_once(s.fd, buffer, length, op, room, info)
    });
    let ret = got(s, ret);
    if ret <= 0 {
        info.name_len = 0;
        return (ret, false);
    }
    // SAFETY: the `ret` bytes the Kernel has just written to our buffer.
    let record = unsafe { core::slice::from_raw_parts(buffer as *const u8, ret as usize) };
    let (name, message) = wire::name_unframe_v1(record).unwrap_or((&[], record));
    info.name[..name.len()].copy_from_slice(name);
    info.name_len = name.len();
    let framed = (record.len() - message.len()) as u64;
    let done = (message.len() as u64).min(total);
    scatter(iov, message.as_ptr() as u64, done);
    let whole = info.head.record.saturating_sub(framed);
    let cut = whole > done;
    let count = if cut && flags & MSG_TRUNC != 0 {
        whole
    } else {
        done
    };
    (count as i64, cut)
}

/// A `struct sockaddr_un` of `name` in the caller's `addr` of `len` bytes
/// (cut to them); its whole length.
fn put_address(addr: u64, len: u32, name: &[u8]) -> Result<u32, i64> {
    let mut raw = [0u8; 2 + wire::MAX_NAME_V1 + 1];
    raw[..2].copy_from_slice(&(AF_UNIX as u16).to_ne_bytes());
    raw[2..2 + name.len()].copy_from_slice(name);
    // A path is given with its NUL; an abstract name without.
    let whole = 2 + name.len() + usize::from(!name.is_empty() && name[0] != 0);
    let n = (len as usize).min(whole);
    if n != 0 {
        let put = pipe::copy_out(addr, &raw[..n]);
        if put < 0 {
            return Err(put);
        }
    }
    Ok(whole as u32)
}
