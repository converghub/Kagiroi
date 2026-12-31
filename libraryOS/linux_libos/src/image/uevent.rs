//! `NETLINK_KOBJECT_UEVENT` monitors answered by the libOS (stage B7-4;
//! which bytes they carry is `linux_libos::uevent`'s, tested on the host).
//!
//! socket(AF_NETLINK, ..., NETLINK_KOBJECT_UEVENT) gives a number whose
//! Kernel descriptor rings when the forwarded FIDO device changes, once
//! subscribed (`abi::fido_device`): poll, epoll and close are the
//! descriptor's. bind, getsockname, setsockopt, getsockopt, the receive
//! calls and FIONREAD are answered here from the monitor's state (group,
//! port, cursor, SO_PASSCRED, SO_RCVBUF, the attached filter). A bind to the
//! udev group subscribes the descriptor: the Kernel admits only a process
//! holding the FIDO grant (EACCES otherwise, as before). A receive reads the
//! change after the cursor from the Kernel (the same grant), builds the
//! libudev packet and runs the filter; with nothing to read it acknowledges
//! the ring and looks once more before answering EAGAIN, so a change that
//! comes later rings again. Writes are EPERM. dup and fcntl's F_DUPFD share
//! the monitor; fork copies it; exec ends it (a monitor kept across an exec
//! is a bare descriptor there).
use core::sync::atomic::{AtomicU8, AtomicU32, Ordering};

use abi::fido_device as wire;
use linux_libos::uevent::{self as rules, Filter};

use super::{Global, eventfd, svc6};

const NR_FIDO: u64 = abi::syscall::SYS_EXO_FIDO_DEVICE_V1 as u64;
const NR_POLL_ARM: u64 = abi::syscall::SYS_EXO_POLL_ARM_V1 as u64;
pub(super) const NR_SOCKET: u64 = 198;
pub(super) const NR_BIND: u64 = 200;
pub(super) const NR_CONNECT: u64 = 203;
pub(super) const NR_GETSOCKNAME: u64 = 204;
const NR_SENDTO: u64 = 206;
const NR_RECVFROM: u64 = 207;
pub(super) const NR_SETSOCKOPT: u64 = 208;
const NR_GETSOCKOPT: u64 = 209;
const NR_SENDMSG: u64 = 211;
const NR_RECVMSG: u64 = 212;
const NR_IOCTL: u64 = 29;
const NR_FSTAT: u64 = 80;
const NR_NEWFSTATAT: u64 = 79;
const NR_STATX: u64 = 291;
const AT_EMPTY_PATH: u64 = 0x1000;
const NR_GETPID: u64 = 172;
const FIONREAD: u64 = 0x541b;
const F_SETFL: u64 = 4;
const F_DUPFD: u64 = 0;
const F_DUPFD_CLOEXEC: u64 = 1030;
const S_IFSOCK_RW: u32 = 0o140666;

const ENOENT: i64 = 2;
const EAGAIN: i64 = 11;
const ENOMEM: i64 = 12;
const EPERM: i64 = 1;
const EMFILE: i64 = 24;
const ENOTTY: i64 = 25;
const ENOBUFS: i64 = 105;

const SLOTS: usize = 4;

struct Monitor {
    holders: u32,
    port: u32,
    groups: u32,
    cursor: u64,
    passcred: bool,
    kind: i32,
    rcvbuf: i32,
    filter: Filter,
}

impl Monitor {
    const UNSET: Self = Self {
        holders: 0,
        port: 0,
        groups: 0,
        cursor: 0,
        passcred: false,
        kind: 0,
        rcvbuf: 0,
        filter: Filter::empty(),
    };

    /// Free, as a new one starts. Field by field: a whole one as a constant
    /// is 2 KiB of the image, for the filter's empty operations.
    fn free(&mut self) {
        (self.holders, self.port, self.groups, self.cursor) = (0, 0, 0, 0);
        (self.passcred, self.kind, self.rcvbuf) = (false, 0, rules::MAX_BUFFER);
        self.filter.detach();
    }
}

/// Zero until `start_tables` (the image's statics start zeroed, see `mod.rs`).
static MONITORS: Global<[Monitor; SLOTS]> = Global::new([Monitor::UNSET; SLOTS]);
/// Per number: 0, or the monitor's slot + 1.
static SLOT_OF: [AtomicU8; eventfd::MAX_NUMBER] = [const { AtomicU8::new(0) }; eventfd::MAX_NUMBER];
static COUNT: AtomicU32 = AtomicU32::new(0);
static LOCK: AtomicU32 = AtomicU32::new(0);
/// Zero until `start_tables`.
static NEXT_PORT: AtomicU32 = AtomicU32::new(0);
const FIRST_PORT: u32 = 0x8000_0000;

/// Every monitor free and the first port, at the image's entry.
pub(super) fn start_tables() {
    // SAFETY: the single thread at the image's entry.
    unsafe { (*MONITORS.get()).iter_mut().for_each(Monitor::free) };
    NEXT_PORT.store(FIRST_PORT, Ordering::Relaxed);
}

fn is_error(ret: i64) -> bool {
    (-4095..0).contains(&ret)
}

/// The monitors, under the lock.
fn with<R>(f: impl FnOnce(&mut [Monitor; SLOTS]) -> R) -> R {
    while LOCK.swap(1, Ordering::Acquire) != 0 {
        super::yield_hint();
    }
    // SAFETY: only under LOCK.
    let r = f(unsafe { &mut *MONITORS.get() });
    LOCK.store(0, Ordering::Release);
    r
}

fn slot_of(fd: u64) -> Option<usize> {
    if COUNT.load(Ordering::Acquire) == 0 || fd as usize >= eventfd::MAX_NUMBER {
        return None;
    }
    match SLOT_OF[fd as usize].load(Ordering::Acquire) {
        0 => None,
        n => Some(usize::from(n) - 1),
    }
}

/// `fd` names monitor `slot` too.
fn adopt(fd: i64, slot: usize) {
    if fd < 0 || fd as usize >= eventfd::MAX_NUMBER {
        return;
    }
    with(|m| m[slot].holders += 1);
    if SLOT_OF[fd as usize].swap(slot as u8 + 1, Ordering::AcqRel) == 0 {
        COUNT.fetch_add(1, Ordering::AcqRel);
    }
}

/// `fd` no longer names a monitor (closed or replaced).
fn forget(fd: u64) {
    if fd as usize >= eventfd::MAX_NUMBER {
        return;
    }
    let old = SLOT_OF[fd as usize].swap(0, Ordering::AcqRel);
    if old != 0 {
        COUNT.fetch_sub(1, Ordering::AcqRel);
        with(|m| {
            let monitor = &mut m[usize::from(old) - 1];
            monitor.holders = monitor.holders.saturating_sub(1);
        });
    }
}

/// close_range: the numbers in the range stop being monitors.
pub(super) fn forget_range(first: u64, last: u64) {
    if COUNT.load(Ordering::Acquire) == 0 {
        return;
    }
    for n in first..=last.min(eventfd::MAX_NUMBER as u64 - 1) {
        forget(n);
    }
}

/// The target was replaced. It now shares any monitor the source held.
pub(super) fn replaced(old: u64, new: u64) {
    let source = slot_of(old);
    forget(new);
    if let Some(slot) = source {
        adopt(new as i64, slot);
    }
}

/// Whether the call is a monitor's (or makes one).
pub(super) fn owns(nr: u64, a: u64, b: u64, c: u64) -> bool {
    if nr == NR_SOCKET {
        return a == rules::AF_NETLINK && c == rules::NETLINK_KOBJECT_UEVENT;
    }
    match nr {
        NR_IOCTL
        | eventfd::NR_READ
        | eventfd::NR_WRITE
        | NR_BIND..=NR_RECVMSG
        | NR_FSTAT
        | eventfd::NR_CLOSE
        | eventfd::NR_DUP => slot_of(a).is_some(),
        eventfd::NR_FCNTL => matches!(b, F_DUPFD | F_DUPFD_CLOEXEC) && slot_of(a).is_some(),
        // fstat as glibc issues it: the descriptor's empty name.
        NR_NEWFSTATAT | NR_STATX => slot_of(a).is_some() && empty_name(b),
        _ => false,
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn call(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, judged: bool) -> i64 {
    // The descriptor-table calls are the Kernel's, then the number follows.
    match nr {
        eventfd::NR_CLOSE => {
            forget(a);
            return svc6(nr, a, 0, 0, 0, 0, 0);
        }
        eventfd::NR_DUP | eventfd::NR_FCNTL => {
            let new = svc6(nr, a, b, c, 0, 0, 0);
            if let Some(slot) = slot_of(a).filter(|_| !is_error(new)) {
                adopt(new, slot);
            }
            return new;
        }
        NR_FSTAT => {
            let ret = super::descriptor::kernel(nr, a, b, 0, 0, 0, 0, judged);
            return if ret == 0 {
                super::procself::copy_out(b + 16, &S_IFSOCK_RW.to_ne_bytes())
            } else {
                ret
            };
        }
        NR_NEWFSTATAT | NR_STATX => {
            let ret = super::descriptor::kernel(nr, a, b, c, d, e, 0, judged);
            let flags = if nr == NR_STATX { c } else { d };
            return match ret {
                0 if flags & AT_EMPTY_PATH == 0 => ret,
                0 if nr == NR_STATX => {
                    super::procself::copy_out(e + 0x1c, &(S_IFSOCK_RW as u16).to_ne_bytes())
                }
                0 => super::procself::copy_out(c + 16, &S_IFSOCK_RW.to_ne_bytes()),
                _ => ret,
            };
        }
        _ => {}
    }
    // The rest is answered here: a call from a rewritten site is judged first.
    if !judged && super::arm::rejudges() {
        return super::patch::judged_call(nr, a, b, c, d, e, f);
    }
    if nr == NR_SOCKET {
        return create(b);
    }
    let Some(slot) = slot_of(a) else {
        return -(abi::errno::EBADF as i64);
    };
    match nr {
        NR_BIND => bind(a, slot, b, c),
        NR_GETSOCKNAME => {
            let (port, groups) = with(|m| (m[slot].port, m[slot].groups));
            out_value(b, c, &rules::address(port, groups))
        }
        NR_SETSOCKOPT => set_option(slot, b, c, d, e),
        NR_GETSOCKOPT => get_option(slot, b, c, d, e),
        eventfd::NR_READ => receive(a, slot, Receive::Read { buf: b, len: c }, 0),
        NR_RECVFROM => receive(
            a,
            slot,
            Receive::From {
                buf: b,
                len: c,
                addr: e,
                addrlen: f,
            },
            d,
        ),
        NR_RECVMSG => receive(a, slot, Receive::Msg { msg: b }, c),
        NR_IOCTL if b == FIONREAD => match pending(a, slot) {
            Ok(len) => super::procself::copy_out(c, &(len as u32).to_ne_bytes()),
            Err(errno) => errno,
        },
        NR_IOCTL => -ENOTTY,
        eventfd::NR_WRITE | NR_SENDTO | NR_SENDMSG => -EPERM,
        _ => -rules::EOPNOTSUPP,
    }
}

/// The name at `at` is empty (or none, as Linux takes it with
/// AT_EMPTY_PATH).
fn empty_name(at: u64) -> bool {
    // SAFETY: the caller's name, its first byte only (a fault is the caller's).
    at == 0 || at >= 0x1000 && unsafe { (at as *const u8).read_volatile() } == 0
}

fn create(ty: u64) -> i64 {
    let kind = match rules::socket_type(ty) {
        Ok(kind) => kind,
        Err(errno) => return errno,
    };
    let cloexec = if ty & rules::O_CLOEXEC != 0 {
        wire::EVENTS_CLOEXEC_V1
    } else {
        0
    };
    let fd = svc6(NR_FIDO, wire::OP_OPEN_EVENTS_V1, cloexec, 0, 0, 0, 0);
    if is_error(fd) {
        return fd;
    }
    let free = with(|m| {
        let slot = m.iter().position(|monitor| monitor.holders == 0)?;
        m[slot].free();
        m[slot].kind = kind;
        Some(slot)
    });
    let Some(slot) = free.filter(|_| (fd as usize) < eventfd::MAX_NUMBER) else {
        svc6(eventfd::NR_CLOSE, fd as u64, 0, 0, 0, 0, 0);
        return -EMFILE;
    };
    svc6(
        eventfd::NR_FCNTL,
        fd as u64,
        F_SETFL,
        rules::O_NONBLOCK,
        0,
        0,
        0,
    );
    adopt(fd, slot);
    fd
}

fn read_bytes<const N: usize>(at: u64) -> [u8; N] {
    let mut out = [0u8; N];
    for (i, byte) in out.iter_mut().enumerate() {
        // SAFETY: the caller's argument bytes (a fault is the caller's).
        *byte = unsafe { ((at + i as u64) as *const u8).read_volatile() };
    }
    out
}

fn read_u64(at: u64) -> u64 {
    u64::from_ne_bytes(read_bytes::<8>(at))
}

/// getsockname's and getsockopt's output: `value` cut to `*lenptr`, then its
/// whole length there.
fn out_value(ptr: u64, lenptr: u64, value: &[u8]) -> i64 {
    let len = u32::from_ne_bytes(read_bytes::<4>(lenptr)) as usize;
    let take = len.min(value.len());
    if take != 0 {
        let ret = super::procself::copy_out(ptr, &value[..take]);
        if ret != 0 {
            return ret;
        }
    }
    super::procself::copy_out(lenptr, &(value.len() as u32).to_ne_bytes())
}

fn bind(fd: u64, slot: usize, addr: u64, len: u64) -> i64 {
    if len < rules::ADDRESS_BYTES as u64 {
        return -rules::EINVAL;
    }
    let (port, groups) = match rules::bind_address(&read_bytes::<{ rules::ADDRESS_BYTES }>(addr)) {
        Ok(v) => v,
        Err(errno) => return errno,
    };
    let cursor = if groups == rules::UDEV_GROUP {
        let ret = svc6(NR_FIDO, wire::OP_SUBSCRIBE_V1, fd, 0, 0, 0, 0);
        if is_error(ret) {
            return ret;
        }
        ret as u64
    } else {
        0
    };
    let automatic = if port == 0 {
        let first = with(|m| m.iter().all(|monitor| monitor.port == 0));
        if first {
            svc6(NR_GETPID, 0, 0, 0, 0, 0, 0) as u32
        } else {
            NEXT_PORT.fetch_add(1, Ordering::Relaxed)
        }
    } else {
        port
    };
    with(|m| {
        let monitor = &mut m[slot];
        if monitor.port == 0 {
            monitor.port = automatic;
        } else if port != 0 && port != monitor.port {
            return -rules::EINVAL;
        }
        if monitor.groups != groups {
            monitor.groups = groups;
            monitor.cursor = cursor;
        }
        0
    })
}

fn set_option(slot: usize, level: u64, opt: u64, ptr: u64, len: u64) -> i64 {
    if level != rules::SOL_SOCKET {
        return -rules::ENOPROTOOPT;
    }
    match opt {
        rules::SO_ATTACH_FILTER => {
            if len != 16 {
                return -rules::EINVAL;
            }
            let program = read_bytes::<16>(ptr);
            let n = usize::from(u16::from_ne_bytes([program[0], program[1]]));
            if !(1..=4096).contains(&n) {
                return -rules::EINVAL;
            }
            if n > rules::MAX_FILTER_OPS {
                return -ENOMEM;
            }
            let code = u64::from_ne_bytes(program[8..16].try_into().unwrap_or([0; 8]));
            let mut raw = [0u8; rules::MAX_FILTER_OPS * 8];
            for (i, byte) in raw[..n * 8].iter_mut().enumerate() {
                // SAFETY: the caller's filter program (a fault is the caller's).
                *byte = unsafe { ((code + i as u64) as *const u8).read_volatile() };
            }
            if with(|m| m[slot].filter.attach(&raw[..n * 8])) {
                0
            } else {
                -rules::EINVAL
            }
        }
        rules::SO_DETACH_FILTER => with(|m| {
            let filter = &mut m[slot].filter;
            if filter.attached() {
                filter.detach();
                0
            } else {
                -ENOENT
            }
        }),
        rules::SO_RCVBUF | rules::SO_PASSCRED | rules::SO_RCVBUFFORCE => {
            if len < 4 {
                return -rules::EINVAL;
            }
            if opt == rules::SO_RCVBUFFORCE {
                return -EPERM;
            }
            let x = i32::from_ne_bytes(read_bytes::<4>(ptr));
            with(|m| {
                if opt == rules::SO_RCVBUF {
                    m[slot].rcvbuf = rules::receive_buffer(x);
                } else {
                    m[slot].passcred = x != 0;
                }
            });
            0
        }
        _ => -rules::ENOPROTOOPT,
    }
}

fn get_option(slot: usize, level: u64, opt: u64, ptr: u64, lenptr: u64) -> i64 {
    if level != rules::SOL_SOCKET {
        return -rules::ENOPROTOOPT;
    }
    let value = with(|m| match opt {
        rules::SO_TYPE => Some(m[slot].kind),
        rules::SO_RCVBUF => Some(m[slot].rcvbuf),
        rules::SO_PASSCRED => Some(i32::from(m[slot].passcred)),
        _ => None,
    });
    match value {
        Some(v) => out_value(ptr, lenptr, &v.to_ne_bytes()),
        None => -rules::ENOPROTOOPT,
    }
}

/// The next change after the monitor's cursor the filter keeps: its packet
/// in `out` and its sequence number. Changes the filter drops move the
/// cursor. `Ok(None)`: none now.
fn next_packet(
    slot: usize,
    out: &mut [u8; rules::MAX_PACKET],
) -> Result<Option<(usize, u64)>, i64> {
    loop {
        let (groups, cursor) = with(|m| (m[slot].groups, m[slot].cursor));
        if groups == 0 {
            return Ok(None);
        }
        let mut raw = [0u8; wire::EVENT_RECORD_BYTES_V1];
        let ret = svc6(
            NR_FIDO,
            wire::OP_NEXT_EVENT_V1,
            cursor,
            raw.as_mut_ptr() as u64,
            raw.len() as u64,
            0,
            0,
        );
        if is_error(ret) {
            return Err(ret);
        }
        if ret == 0 {
            return Ok(None);
        }
        let record = wire::EventRecordV1::from_bytes(&raw).ok_or(-rules::EINVAL)?;
        if ret == wire::NEXT_LOST_V1 {
            with(|m| m[slot].cursor = record.seq);
            return Err(-ENOBUFS);
        }
        let len = rules::packet(&record, out).ok_or(-ENOMEM)?;
        let kept = with(|m| {
            let kept = m[slot].filter.length(&out[..len]);
            if kept == 0 {
                m[slot].cursor = m[slot].cursor.max(record.seq);
            }
            kept
        });
        if kept != 0 {
            return Ok(Some((kept, record.seq)));
        }
    }
}

/// The next packet, acknowledging the ring when there is none (and looking
/// once more, so a change between the look and the acknowledgement is read
/// now rather than lost to the ring).
fn next_or_ack(
    fd: u64,
    slot: usize,
    out: &mut [u8; rules::MAX_PACKET],
) -> Result<(usize, u64), i64> {
    if let Some(found) = next_packet(slot, out)? {
        return Ok(found);
    }
    svc6(NR_POLL_ARM, abi::poll_arm::OP_BELL_ACK_V1, fd, 0, 0, 0, 0);
    next_packet(slot, out)?.ok_or(-EAGAIN)
}

fn pending(fd: u64, slot: usize) -> Result<usize, i64> {
    let mut out = [0u8; rules::MAX_PACKET];
    match next_or_ack(fd, slot, &mut out) {
        Ok((len, _)) => Ok(len),
        Err(errno) if errno == -EAGAIN => Ok(0),
        Err(errno) => Err(errno),
    }
}

enum Receive {
    Read {
        buf: u64,
        len: u64,
    },
    From {
        buf: u64,
        len: u64,
        addr: u64,
        addrlen: u64,
    },
    Msg {
        msg: u64,
    },
}

fn receive(fd: u64, slot: usize, how: Receive, flags: u64) -> i64 {
    if flags & !(rules::MSG_DONTWAIT | rules::MSG_PEEK | rules::MSG_TRUNC) != 0 {
        return -rules::EOPNOTSUPP;
    }
    let mut packet = [0u8; rules::MAX_PACKET];
    let (len, seq) = match next_or_ack(fd, slot, &mut packet) {
        Ok(found) => found,
        Err(errno) => return errno,
    };
    let bytes = &packet[..len];
    let passcred = with(|m| m[slot].passcred);
    let copied = match how {
        Receive::Read { buf, len } | Receive::From { buf, len, .. } => {
            let n = bytes.len().min(len as usize);
            let ret = super::procself::copy_out(buf, &bytes[..n]);
            if ret != 0 {
                return ret;
            }
            if let Receive::From { addr, addrlen, .. } = how
                && addr != 0
            {
                let ret = out_value(addr, addrlen, &rules::address(0, rules::UDEV_GROUP));
                if ret != 0 {
                    return ret;
                }
            }
            n
        }
        Receive::Msg { msg } => match message(msg, bytes, passcred) {
            Ok(n) => n,
            Err(errno) => return errno,
        },
    };
    if flags & rules::MSG_PEEK == 0 {
        with(|m| m[slot].cursor = m[slot].cursor.max(seq));
    }
    if flags & rules::MSG_TRUNC != 0 {
        bytes.len() as i64
    } else {
        copied as i64
    }
}

/// recvmsg's message: the packet scattered over the iovecs, the udev group's
/// address, the kernel's credentials when SO_PASSCRED, and the flags.
fn message(msg: u64, bytes: &[u8], passcred: bool) -> Result<usize, i64> {
    let name = read_u64(msg);
    let iov = read_u64(msg + 16);
    let iovlen = read_u64(msg + 24).min(1024);
    let control = read_u64(msg + 32);
    let available = read_u64(msg + 40) as usize;
    let mut copied = 0;
    for i in 0..iovlen {
        if copied == bytes.len() {
            break;
        }
        let (base, len) = (read_u64(iov + i * 16), read_u64(iov + i * 16 + 8) as usize);
        let n = len.min(bytes.len() - copied);
        if n != 0 {
            let ret = super::procself::copy_out(base, &bytes[copied..copied + n]);
            if ret != 0 {
                return Err(ret);
            }
            copied += n;
        }
    }
    let mut flags = if copied < bytes.len() {
        rules::MSG_TRUNC as u32
    } else {
        0
    };
    let namelen = if name != 0 {
        let address = rules::address(0, rules::UDEV_GROUP);
        let room = u32::from_ne_bytes(read_bytes::<4>(msg + 8)) as usize;
        let ret = super::procself::copy_out(name, &address[..address.len().min(room)]);
        if ret != 0 {
            return Err(ret);
        }
        address.len() as u32
    } else {
        0
    };
    let mut controllen = 0u64;
    if passcred {
        if control == 0 || available < 28 {
            flags |= rules::MSG_CTRUNC;
        } else {
            let c = rules::credentials();
            let n = c.len().min(available);
            let ret = super::procself::copy_out(control, &c[..n]);
            if ret != 0 {
                return Err(ret);
            }
            controllen = n as u64;
        }
    }
    for (at, value) in [
        (msg + 8, &namelen.to_ne_bytes()[..]),
        (msg + 40, &controllen.to_ne_bytes()[..]),
        (msg + 48, &flags.to_ne_bytes()[..]),
    ] {
        let ret = super::procself::copy_out(at, value);
        if ret != 0 {
            return Err(ret);
        }
    }
    Ok(copied)
}
