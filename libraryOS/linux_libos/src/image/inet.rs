//! AF_INET and AF_INET6 sockets served by the libOS over the process's own
//! network connection to NetworkOS (stage B4-2d, `abi::compat_connection`
//! kind Network). The Kernel keeps no INET socket: it admits the connection
//! (the NetworkOS slot that authenticates the holder, a confined process's
//! browser grant, its net namespace), binds the sockets NetworkOS issued on it
//! to descriptors and keeps their bells. Every Linux meaning is here: the
//! calls' arguments, the socket addresses, blocking and its interruption, the
//! options, the errors (`linux_libos::inet`).
//!
//! An application's socket is a number of its descriptor table. socket()
//! makes it here, holding a placeholder (one end of a bell pair whose other
//! end is closed). The first call that needs a NetworkOS socket (bind,
//! connect, a send) makes one with an RPC on a slot of the connection;
//! NetworkOS issues its id to the Kernel before it answers, the libOS binds
//! the id once (`SELF_OP_BIND_SOCKET_V1`) and puts that bell in place of the
//! placeholder under every number of the socket. From then on NetworkOS
//! publishes the socket's readiness as Linux poll reports it with each ring
//! of the bell, so poll, epoll and select judge the number by the Kernel's
//! readiness. An epoll registration made before is kept here and made in the
//! libOS's set on the bell then. A
//! call that would block waits for the readiness it needs on the number
//! (`blocking::Waiter`; a signal with a handler ends it) and asks again.
//!
//! Streams to an external peer connect without waiting in NetworkOS (the
//! open answers EINPROGRESS, its bell rings when the handshake ends, an open
//! of the socket answers how); loopback streams (127.0.0.0/8) are NetworkOS's
//! local streams: bind, listen and accept, and a connect that answers at
//! once. Datagram sockets bind (explicitly or at the first send or connect)
//! and carry whole datagrams in the RPC's bulk area.
//!
//! A socket lives while a descriptor table holds its bell (stage B4): a
//! close here closes the number only, and NetworkOS closes the socket when
//! the Kernel tells it no table holds the bell any more (a fork child, an
//! exec'd image or a receiver may hold it still). A fork child keeps its
//! parent's numbers and records; a socket NetworkOS made for the parent's
//! connection is adopted on the child's own connection by its first call
//! (`SELF_OP_ADOPT_SOCKET_V1`: the Kernel admits it only for a number of the
//! child's table that holds that socket's bell; NetworkOS decides). A number
//! kept across exec (a bell no eventfd took) or received with SCM_RIGHTS is
//! a candidate: its first call adopts it, and the socket's state is rebuilt
//! from what NetworkOS answers (`SocketFactsV1`) and `O_NONBLOCK` from the
//! Kernel's flags of the number. A vfork child is served by the Kernel
//! (`clone.rs`). A process without network authority (no slot, no grant, a
//! Linux syscall filter) makes sockets, and their first network call answers
//! the Kernel's refusal (EACCES at socket() for a confined process without a
//! grant, as the Kernel's INET path did).
use core::sync::atomic::{AtomicU16, AtomicU32, AtomicU64, Ordering, fence};

use abi::compat_connection as wire;
use abi::net::{NetCfgV2, NetSockOpcode as Op, NetSockRpcEntry};
use linux_libos::inet::{self as rules, Addr, GetOption, Kept, SetOption};
use linux_libos::interfaces::{self, Network};

use super::blocking::Waiter;
use super::eventfd::{self, MAX_NUMBER};
use super::named::{NR_ACCEPT, NR_ACCEPT4, NR_LISTEN};
use super::svc6;
use super::uevent::{NR_BIND, NR_CONNECT, NR_GETSOCKNAME, NR_SETSOCKOPT, NR_SOCKET};
use super::unix::{NR_GETPEERNAME, NR_RECVMMSG, NR_SHUTDOWN};

const NR_SENDTO: u64 = 206;
const NR_RECVFROM: u64 = 207;
const NR_GETSOCKOPT: u64 = 209;
const NR_SENDMSG: u64 = 211;
const NR_RECVMSG: u64 = 212;
const NR_SENDMMSG: u64 = 269;
const NR_EPOLL_CTL: u64 = 21;
const NR_DUP: u64 = 23;
const NR_DUP3: u64 = 24;
const NR_FCNTL: u64 = 25;
const NR_IOCTL: u64 = 29;
const NR_CLOSE: u64 = 57;
const NR_READ: u64 = 63;
const NR_WRITE: u64 = 64;
const NR_READV: u64 = 65;
const NR_WRITEV: u64 = 66;
const NR_NEWFSTATAT: u64 = 79;
const NR_FSTAT: u64 = 80;
const AT_EMPTY_PATH: u64 = 0x1000;
const NR_CONNECTION: u64 = abi::syscall::SYS_EXO_COMPAT_CONNECTION_SELF_V1 as u64;

const F_DUPFD: u64 = 0;
const F_GETFD: u64 = 1;
const F_SETFD: u64 = 2;
const F_GETFL: u64 = 3;
const F_SETFL: u64 = 4;
const F_DUPFD_CLOEXEC: u64 = 1030;
const FD_CLOEXEC: i64 = 1;
const O_RDWR: i64 = 2;
const O_NONBLOCK: u64 = 0x800;
const O_CLOEXEC: u64 = 0x8_0000;
const FIONREAD: u32 = 0x541b;
const FIONBIO: u32 = 0x5421;
const EPOLL_CTL_ADD: u64 = 1;
const EPOLL_CTL_DEL: u64 = 2;
const EPOLL_CTL_MOD: u64 = 3;
const POLLIN: i16 = 1;
const POLLOUT: i16 = 4;
const S_IFSOCK: u32 = 0o140_000;
const EPERM: i64 = 1;
const ENOENT: i64 = 2;
const EIO: i64 = 5;
const EACCES: i64 = 13;
const EEXIST: i64 = 17;
const EMSGSIZE: i64 = 90;
/// The Kernel's answer for a connection that ended (a changed identity).
const ESTALE: i64 = 116;
const NR_PROC_SELF: u64 = abi::syscall::SYS_EXO_PROC_SELF_V1 as u64;
const UIO_MAXIOV: u64 = 1024;

const MAX_SOCKS: usize = 512;
/// Epoll registrations kept for a socket before it has its bell.
const DEFERRED: usize = 2;

/// `Sock::phase`.
const NEW: u32 = 0;
const BOUND: u32 = 1;
const CONNECTING: u32 = 2;
const CONNECTED: u32 = 3;
const LISTENING: u32 = 4;
const FAILED: u32 = 5;

/// `Sock::flags`.
const NONBLOCK: u32 = 1;
const REUSEADDR: u32 = 1 << 1;
const KEEPALIVE: u32 = 1 << 2;
const NODELAY: u32 = 1 << 3;
/// A loopback stream (NetworkOS's local streams).
const LOCAL: u32 = 1 << 4;
const SHUT_RD: u32 = 1 << 5;
const SHUT_WR: u32 = 1 << 6;
/// A datagram socket's peer is set (connect).
const PEER: u32 = 1 << 7;

/// `Sock::kind`.
const V6: u32 = 1;
const DGRAM: u32 = 2;

/// One socket of this process. Process memory: fork copies it.
struct Sock {
    live: AtomicU32,
    /// Numbers that name the socket.
    refs: AtomicU32,
    /// Calls inside the socket; the last one out of a closed socket ends it.
    busy: AtomicU32,
    /// Set when its last number closed.
    closing: AtomicU32,
    /// Serializes bind, connect and the first send of the socket.
    setup: AtomicU32,
    kind: AtomicU32,
    phase: AtomicU32,
    flags: AtomicU32,
    /// NetworkOS's id of the socket (zero: none yet) and the connection it
    /// was issued on.
    sock: AtomicU32,
    conn: AtomicU64,
    /// SO_ERROR's pending error (positive errno).
    error: AtomicU32,
    linger: AtomicU64,
    /// The local and the peer address: ip[0..8], ip[8..16], port | v6 << 16
    /// | set << 17.
    local: [AtomicU64; 3],
    peer: [AtomicU64; 3],
    /// Epoll registrations made before the bell: (epfd + 1) << 32 | number,
    /// events, data.
    deferred: [[AtomicU64; 3]; DEFERRED],
}

#[allow(clippy::declare_interior_mutable_const)]
const SOCK: Sock = Sock {
    live: AtomicU32::new(0),
    refs: AtomicU32::new(0),
    busy: AtomicU32::new(0),
    closing: AtomicU32::new(0),
    setup: AtomicU32::new(0),
    kind: AtomicU32::new(0),
    phase: AtomicU32::new(NEW),
    flags: AtomicU32::new(0),
    sock: AtomicU32::new(0),
    conn: AtomicU64::new(0),
    error: AtomicU32::new(0),
    linger: AtomicU64::new(0),
    local: [const { AtomicU64::new(0) }; 3],
    peer: [const { AtomicU64::new(0) }; 3],
    deferred: [const { [const { AtomicU64::new(0) }; 3] }; DEFERRED],
};

static SOCKS: [Sock; MAX_SOCKS] = [SOCK; MAX_SOCKS];
/// The socket of each number (index + 1, zero for none).
static NUM: [AtomicU16; MAX_NUMBER] = [const { AtomicU16::new(0) }; MAX_NUMBER];
/// Live sockets; zero keeps every other call off this module.
static COUNT: AtomicU32 = AtomicU32::new(0);
/// Numbers that may hold the bell of a socket this image did not bind (kept
/// across exec, received with SCM_RIGHTS), and how many there are: the
/// first call on one asks to adopt it (stage B4).
static CANDIDATE: super::eventfd::Marks = super::eventfd::Marks::new();
static CANDIDATES: AtomicU32 = AtomicU32::new(0);
static LOCK: AtomicU32 = AtomicU32::new(0);

/// Diagnostic counts in the connection's own page
/// (`wire::WORD_CLIENT_COUNTS_V1`); NetworkOS may print them.
mod count {
    pub(super) const RPC: usize = 0;
    pub(super) const RING_BUSY: usize = 1;
    pub(super) const RPC_ERROR: usize = 2;
    pub(super) const REFUSED: usize = 3;
    pub(super) const RECV: usize = 4;
    pub(super) const RECV_EAGAIN: usize = 5;
    pub(super) const RECV_BYTES: usize = 6;
    pub(super) const SEND: usize = 7;
    pub(super) const SEND_EAGAIN: usize = 8;
    pub(super) const SEND_BYTES: usize = 9;
    pub(super) const CONNECT: usize = 10;
    pub(super) const CONNECT_ERROR: usize = 11;
    pub(super) const SETTLE: usize = 12;
    pub(super) const SETTLE_FAILED: usize = 13;
    pub(super) const ATTACH_FAILED: usize = 14;
    pub(super) const DEFERRED: usize = 15;
    pub(super) const WAITS: usize = 16;
    pub(super) const DGRAM_SEND: usize = 17;
    pub(super) const DGRAM_RECV: usize = 18;
    pub(super) const DGRAM_EAGAIN: usize = 19;
    pub(super) const CLOSE: usize = 20;
    pub(super) const LAST_ERRNO: usize = 21;
    pub(super) const LIVE: usize = 22;
    pub(super) const FOREIGN: usize = 23;
    pub(super) const RECV_EOF: usize = 24;
    pub(super) const RECV_ERROR: usize = 25;
    pub(super) const SEND_ERROR: usize = 26;
    pub(super) const CONNECT6: usize = 27;
}

fn count(word: usize, n: u64) {
    let window = WINDOW.load(Ordering::Relaxed);
    if window == 0 || word >= wire::CLIENT_COUNTS_V1 {
        return;
    }
    let at = window + 8 * (wire::WORD_CLIENT_COUNTS_V1 + word) as u64;
    // SAFETY: an aligned word of the connection's own control page.
    let cell = unsafe { &*(at as *const AtomicU64) };
    if word == count::LAST_ERRNO || word == count::LIVE {
        cell.store(n, Ordering::Relaxed);
    } else {
        cell.fetch_add(n, Ordering::Relaxed);
    }
}

/// The process's network connection and its window (zero: not open).
static CONNECTION: AtomicU64 = AtomicU64::new(0);
static WINDOW: AtomicU64 = AtomicU64::new(0);
/// Slots of the connection in use, one bit each.
static SLOTS: AtomicU32 = AtomicU32::new(0);
static SEQ: AtomicU64 = AtomicU64::new(0);

fn lock() {
    let mut spins = 0u32;
    while LOCK
        .compare_exchange_weak(0, 1, Ordering::Acquire, Ordering::Relaxed)
        .is_err()
    {
        spins += 1;
        if spins > 64 {
            super::yield_hint();
        } else {
            core::hint::spin_loop();
        }
    }
}

fn unlock() {
    LOCK.store(0, Ordering::Release);
}

fn is_error(ret: i64) -> bool {
    (-4095..0).contains(&ret)
}

fn index(fd: u64) -> Option<usize> {
    if COUNT.load(Ordering::Acquire) == 0 || fd as usize >= MAX_NUMBER {
        return None;
    }
    match NUM[fd as usize].load(Ordering::Acquire) {
        0 => None,
        n => Some(n as usize - 1),
    }
}

pub(super) fn is_inet(fd: u64) -> bool {
    index(fd).is_some()
}

/// Whether something came to the network socket `fd` (or changed there)
/// since the last call: NetworkOS rings its bell for each arrival, also
/// beside what is unread.
pub(super) fn arrived(fd: u64) -> bool {
    is_inet(fd)
        && svc6(
            abi::syscall::SYS_EXO_POLL_ARM_V1 as u64,
            abi::poll_arm::OP_BELL_ACK_V1,
            fd,
            0,
            0,
            0,
            0,
        ) > 0
}

fn candidate(fd: u64) -> bool {
    CANDIDATES.load(Ordering::Acquire) != 0 && CANDIDATE.has(fd)
}

fn mark(fd: u64) {
    if CANDIDATE.set(fd) {
        CANDIDATES.fetch_add(1, Ordering::AcqRel);
    }
}

fn unmark(fd: u64) {
    if CANDIDATE.clear(fd) {
        CANDIDATES.fetch_sub(1, Ordering::AcqRel);
    }
}

/// The number arrived with SCM_RIGHTS: it may hold a socket's bell.
pub(super) fn received(fd: i32) {
    if fd >= 0 {
        mark(fd as u64);
    }
}

/// Entered by exec: each bell number no eventfd took may hold a socket's.
pub(super) fn import_inherited() {
    let mut raw = [0u8; 16 * abi::proc_self::FD_RECORD_BYTES_V1];
    let mut first = 0u64;
    loop {
        let n = svc6(
            NR_PROC_SELF,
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
            if record.class == abi::proc_self::CLASS_BELL
                && eventfd::index_of(number).is_none()
                && !eventfd::is_hidden(number)
            {
                mark(number);
            }
            first = number + 1;
        }
        if (n as usize) < 16 {
            return;
        }
    }
}

/// A socket held for one call (`busy`); the last call out of a closed socket
/// ends it.
struct Held(usize);

impl Held {
    fn of(fd: u64) -> Option<Self> {
        index(fd)?;
        lock();
        let held = index(fd)
            .filter(|&i| SOCKS[i].live.load(Ordering::Relaxed) != 0)
            .map(|i| {
                SOCKS[i].busy.fetch_add(1, Ordering::Relaxed);
                Held(i)
            });
        unlock();
        held
    }

    fn s(&self) -> &'static Sock {
        &SOCKS[self.0]
    }
}

impl Drop for Held {
    fn drop(&mut self) {
        lock();
        let s = &SOCKS[self.0];
        let last = s.busy.fetch_sub(1, Ordering::Relaxed) == 1
            && s.closing.load(Ordering::Relaxed) != 0
            && s.live.load(Ordering::Relaxed) != 0;
        unlock();
        if last {
            end(self.0);
        }
    }
}

/// A new socket, named by number `fd`.
fn make(fd: u64, kind: u32, flags: u32) -> Option<usize> {
    lock();
    let found = SOCKS
        .iter()
        .position(|s| s.live.load(Ordering::Relaxed) == 0 && s.busy.load(Ordering::Relaxed) == 0);
    if let Some(i) = found {
        let s = &SOCKS[i];
        s.refs.store(1, Ordering::Relaxed);
        s.closing.store(0, Ordering::Relaxed);
        s.setup.store(0, Ordering::Relaxed);
        s.kind.store(kind, Ordering::Relaxed);
        s.phase.store(NEW, Ordering::Relaxed);
        s.flags.store(flags, Ordering::Relaxed);
        s.sock.store(0, Ordering::Relaxed);
        s.conn.store(0, Ordering::Relaxed);
        s.error.store(0, Ordering::Relaxed);
        s.linger.store(0, Ordering::Relaxed);
        for word in s.local.iter().chain(s.peer.iter()) {
            word.store(0, Ordering::Relaxed);
        }
        for entry in &s.deferred {
            entry[0].store(0, Ordering::Relaxed);
        }
        s.live.store(1, Ordering::Relaxed);
        COUNT.fetch_add(1, Ordering::AcqRel);
        NUM[fd as usize].store(i as u16 + 1, Ordering::Release);
    }
    unlock();
    found
}

/// Number `fd` names socket `i` too (dup).
fn add_number(fd: i64, i: usize) {
    if fd < 0 || fd as usize >= MAX_NUMBER {
        return;
    }
    lock();
    if SOCKS[i].live.load(Ordering::Relaxed) != 0 {
        SOCKS[i].refs.fetch_add(1, Ordering::Relaxed);
        NUM[fd as usize].store(i as u16 + 1, Ordering::Release);
    }
    unlock();
}

/// Number `fd` no longer names its socket (close, dup3 over it): its last
/// number ends the socket once no call is inside it.
pub(super) fn forget(fd: u64) {
    unmark(fd);
    if fd as usize >= MAX_NUMBER || index(fd).is_none() {
        return;
    }
    lock();
    let n = NUM[fd as usize].swap(0, Ordering::AcqRel);
    let mut end_now = None;
    if n != 0 {
        let i = n as usize - 1;
        let s = &SOCKS[i];
        // A deferred registration of this number goes with it.
        for entry in &s.deferred {
            let word = entry[0].load(Ordering::Relaxed);
            if word != 0 && word as u32 as u64 == fd {
                entry[0].store(0, Ordering::Relaxed);
            }
        }
        if s.refs.fetch_sub(1, Ordering::Relaxed) == 1 {
            s.closing.store(1, Ordering::Relaxed);
            if s.busy.load(Ordering::Relaxed) == 0 {
                end_now = Some(i);
            }
        }
    }
    unlock();
    if let Some(i) = end_now {
        end(i);
    }
}

pub(super) fn forget_range(first: u64, last: u64) {
    if COUNT.load(Ordering::Acquire) == 0 && CANDIDATES.load(Ordering::Acquire) == 0 {
        return;
    }
    let top = last.min(MAX_NUMBER as u64 - 1);
    let mut n = first;
    while n <= top {
        forget(n);
        n += 1;
    }
}

/// The last number of socket `i` closed and no call is inside it: the
/// record is free. The NetworkOS socket closes when no table holds its bell
/// any more (stage B4: another process may hold it); NetworkOS learns that
/// from the Kernel.
fn end(i: usize) {
    let s = &SOCKS[i];
    if s.sock.load(Ordering::Acquire) != 0 {
        count(count::CLOSE, 1);
    }
    lock();
    if s.live.swap(0, Ordering::Relaxed) != 0 {
        COUNT.fetch_sub(1, Ordering::AcqRel);
    }
    count(count::LIVE, u64::from(COUNT.load(Ordering::Relaxed)));
    s.sock.store(0, Ordering::Relaxed);
    unlock();
}

/// Close a socket NetworkOS made for this process that no number holds (its
/// binding failed): no table holds its bell, so nothing else will.
fn close_socket(s: &Sock, sock: u32) -> Result<Answer, i64> {
    let op = if s.kind.load(Ordering::Relaxed) & DGRAM != 0 {
        Op::Close
    } else {
        Op::TcpClose
    };
    let mut req = request(op);
    req.sock_id = sock;
    rpc(&req, None, 0)
}

/// Whether the socket's NetworkOS socket, if any, is this process's.
fn own(s: &Sock) -> bool {
    let conn = s.conn.load(Ordering::Acquire);
    conn == 0 || conn == CONNECTION.load(Ordering::Acquire)
}

/// A fork child: the connection is its parent's.
pub(super) fn after_fork() {
    CONNECTION.store(0, Ordering::Relaxed);
    WINDOW.store(0, Ordering::Relaxed);
    SLOTS.store(0, Ordering::Relaxed);
    LOCK.store(0, Ordering::Relaxed);
    for s in &SOCKS {
        s.busy.store(0, Ordering::Relaxed);
        s.setup.store(0, Ordering::Relaxed);
    }
}

fn store_addr(words: &[AtomicU64; 3], addr: Addr) {
    let mut lo = [0u8; 8];
    let mut hi = [0u8; 8];
    lo.copy_from_slice(&addr.ip[..8]);
    hi.copy_from_slice(&addr.ip[8..]);
    words[0].store(u64::from_le_bytes(lo), Ordering::Relaxed);
    words[1].store(u64::from_le_bytes(hi), Ordering::Relaxed);
    words[2].store(
        u64::from(addr.port) | u64::from(addr.v6) << 16 | 1 << 17,
        Ordering::Release,
    );
}

fn load_addr(words: &[AtomicU64; 3]) -> Option<Addr> {
    let tail = words[2].load(Ordering::Acquire);
    if tail & 1 << 17 == 0 {
        return None;
    }
    let mut ip = [0u8; 16];
    ip[..8].copy_from_slice(&words[0].load(Ordering::Relaxed).to_le_bytes());
    ip[8..].copy_from_slice(&words[1].load(Ordering::Relaxed).to_le_bytes());
    Some(Addr {
        v6: tail & 1 << 16 != 0,
        ip,
        port: tail as u16,
    })
}

fn clear_addr(words: &[AtomicU64; 3]) {
    words[2].store(0, Ordering::Release);
}

// ---------------------------------------------------------------------------
// The connection's RPCs.

/// The process's network connection, opened on first use.
fn open() -> Result<(u64, u64), i64> {
    let conn = CONNECTION.load(Ordering::Acquire);
    if conn != 0 {
        return Ok((conn, WINDOW.load(Ordering::Acquire)));
    }
    let mut info = wire::NetworkInfoV1::default();
    let ret = svc6(
        NR_CONNECTION,
        wire::SELF_OP_OPEN_NETWORK_V1,
        (&raw mut info) as u64,
        wire::NETWORK_INFO_BYTES_V1 as u64,
        0,
        0,
        0,
    );
    if is_error(ret) {
        return Err(ret);
    }
    if info.connection == 0 || info.client_window == 0 {
        return Err(-rules::ENOTCONN);
    }
    WINDOW.store(info.client_window, Ordering::Release);
    CONNECTION.store(info.connection, Ordering::Release);
    Ok((info.connection, info.client_window))
}

/// A slot of the connection, held for one RPC.
struct Slot(usize);

impl Slot {
    fn claim() -> Self {
        let mut spins = 0u32;
        loop {
            let used = SLOTS.load(Ordering::Acquire);
            let free = (!used).trailing_zeros() as usize;
            if free < wire::RING_SLOTS_V1 {
                if SLOTS
                    .compare_exchange_weak(
                        used,
                        used | 1 << free,
                        Ordering::AcqRel,
                        Ordering::Relaxed,
                    )
                    .is_ok()
                {
                    return Slot(free);
                }
                continue;
            }
            spins += 1;
            if spins > 16 {
                super::yield_hint();
            } else {
                core::hint::spin_loop();
            }
        }
    }
}

impl Drop for Slot {
    fn drop(&mut self) {
        SLOTS.fetch_and(!(1 << self.0), Ordering::AcqRel);
    }
}

/// NetworkOS's answer: the RPC, the bulk bytes it carries in the slot's
/// window, the slot (held until the bytes are copied out).
struct Answer {
    entry: NetSockRpcEntry,
    bulk: usize,
    at: u64,
    _slot: Slot,
}

impl Answer {
    fn errno(&self) -> i64 {
        i64::from(self.entry.errno)
    }

    /// The answer's bulk bytes.
    fn bytes(&self) -> &[u8] {
        // SAFETY: the connection's window, mapped in this process for the
        // connection's life; the bytes are NetworkOS's answer (bounded by the
        // bulk area) and are read before the slot is released.
        unsafe { core::slice::from_raw_parts(self.at as *const u8, self.bulk) }
    }
}

/// What writes a request's bulk bytes (their count is returned).
type Fill<'a> = Option<&'a mut dyn FnMut(&mut [u8]) -> usize>;

/// A request of `op` with an id of its own (NetworkOS matches an open's
/// socket by it; zero names none).
fn request(op: Op) -> NetSockRpcEntry {
    request_of(op as u32)
}

fn request_of(opcode: u32) -> NetSockRpcEntry {
    static REQ: AtomicU64 = AtomicU64::new(0);
    let mut entry = NetSockRpcEntry::zeroed();
    entry.opcode = opcode;
    entry.req_id = REQ.fetch_add(1, Ordering::Relaxed) + 1;
    entry
}

/// One RPC on the connection: `fill` writes the request's bulk bytes (their
/// count is returned), `room` is the bulk room offered for the answer.
fn rpc(req: &NetSockRpcEntry, fill: Fill<'_>, room: usize) -> Result<Answer, i64> {
    exchange(req, fill, room, None)
}

/// Adopt the socket whose bell number `fd` holds on this process's
/// connection (stage B4): NetworkOS answers its id here and its facts.
fn adopt_rpc(fd: u64) -> Result<Answer, i64> {
    let req = request_of(abi::net::NET_SOCK_OPCODE_ADOPT_V1);
    exchange(&req, None, 0, Some(fd))
}

/// One ring of the connection: an RPC, or (`adopt`: the number) an adoption.
fn exchange(
    req: &NetSockRpcEntry,
    fill: Fill<'_>,
    room: usize,
    adopt: Option<u64>,
) -> Result<Answer, i64> {
    let (conn, window) = open()?;
    let slot = Slot::claim();
    let data = window + wire::slot_data_offset_v1(slot.0) as u64;
    let bulk_at = data + wire::NETWORK_BULK_OFFSET_V1 as u64;
    let word = |w: usize| (window + 8 * wire::slot_word_v1(slot.0, w) as u64) as *mut u64;
    // SAFETY: the connection's own window (this process's mapping);
    // NetworkOS reads the slot only after the ring below.
    let sent = unsafe {
        core::ptr::copy_nonoverlapping(
            (req as *const NetSockRpcEntry).cast::<u8>(),
            data as *mut u8,
            wire::NETWORK_RPC_BYTES_V1,
        );
        match fill {
            Some(fill) => fill(core::slice::from_raw_parts_mut(
                bulk_at as *mut u8,
                wire::NETWORK_BULK_BYTES_V1,
            )),
            None => 0,
        }
    };
    let n = sent.max(room).min(wire::NETWORK_BULK_BYTES_V1);
    let length = if n == 0 {
        wire::NETWORK_RPC_BYTES_V1
    } else {
        wire::NETWORK_BULK_OFFSET_V1 + n
    };
    let seq = SEQ.fetch_add(1, Ordering::Relaxed) + 1;
    let (op, self_op, word3) = match adopt {
        Some(fd) => (wire::NETWORK_OP_ADOPT_V1, wire::SELF_OP_ADOPT_SOCKET_V1, fd),
        None => (
            wire::NETWORK_OP_RPC_V1,
            wire::SELF_OP_RING_NETWORK_V1,
            wire::NETWORK_OP_RPC_V1,
        ),
    };
    // SAFETY: as above.
    unsafe {
        word(wire::SLOT_REQUEST_OP_V1).write_volatile(op);
        word(wire::SLOT_REQUEST_LENGTH_V1).write_volatile(length as u64);
        fence(Ordering::Release);
        word(wire::SLOT_REQUEST_SEQ_V1).write_volatile(seq);
    }
    let mut ret;
    let mut tries = 0u32;
    loop {
        ret = super::direct::connection_ring(self_op, conn, slot.0 as u64, word3, 0, 0);
        // The slot's earlier ring still waits (one this process stopped
        // waiting for): ring again.
        if ret != -rules::EAGAIN || tries > 1000 {
            break;
        }
        count(count::RING_BUSY, 1);
        tries += 1;
        super::yield_hint();
    }
    count(count::RPC, 1);
    if ret != 0 {
        count(count::RPC_ERROR, 1);
        count(count::LAST_ERRNO, ret.unsigned_abs());
    }
    if ret == -ESTALE {
        // The connection ended (a changed identity): the next call opens one.
        let _ = CONNECTION.compare_exchange(conn, 0, Ordering::AcqRel, Ordering::Relaxed);
        return Err(-rules::ENOTCONN);
    }
    if is_error(ret) {
        return Err(ret);
    }
    fence(Ordering::Acquire);
    // SAFETY: as above; NetworkOS answered the slot.
    let result = unsafe { word(wire::SLOT_RESPONSE_RESULT_V1).read_volatile() } as i64;
    if result == wire::RESULT_REFUSED_V1 {
        count(count::REFUSED, 1);
        return Err(-rules::EOPNOTSUPP);
    }
    let bulk = wire::network_bulk_v1(result as u64).ok_or(-EIO)?;
    // SAFETY: as above.
    let entry = unsafe { (data as *const NetSockRpcEntry).read_unaligned() };
    Ok(Answer {
        entry,
        bulk,
        at: bulk_at,
        _slot: slot,
    })
}

/// NetworkOS made socket `sock` for this process: bind it, and put its bell
/// under every number of socket `s` (each keeps its close-on-exec flag), then
/// make the epoll registrations made before.
fn attach(s: &Sock, sock: u32) -> Result<(), i64> {
    let conn = CONNECTION.load(Ordering::Acquire);
    let bell = svc6(
        NR_CONNECTION,
        wire::SELF_OP_BIND_SOCKET_V1,
        conn,
        u64::from(sock),
        wire::BIND_CLOEXEC_V1,
        0,
        0,
    );
    if is_error(bell) {
        count(count::ATTACH_FAILED, 1);
        count(count::LAST_ERRNO, bell.unsigned_abs());
        // Never left open in NetworkOS.
        let _ = close_socket(s, sock);
        return Err(bell);
    }
    let me = (s as *const Sock as usize - SOCKS.as_ptr() as usize) / core::mem::size_of::<Sock>();
    let mut left = s.refs.load(Ordering::Acquire);
    let mut n = 0usize;
    while n < MAX_NUMBER && left != 0 {
        if NUM[n].load(Ordering::Acquire) as usize == me + 1 {
            left -= 1;
            let fdflags = svc6(NR_FCNTL, n as u64, F_GETFD, 0, 0, 0, 0);
            let cloexec = !is_error(fdflags) && fdflags & FD_CLOEXEC != 0;
            svc6(
                NR_DUP3,
                bell as u64,
                n as u64,
                if cloexec { O_CLOEXEC } else { 0 },
                0,
                0,
                0,
            );
            if s.flags.load(Ordering::Relaxed) & NONBLOCK != 0 {
                // Kept in the Kernel's flags of the number too: an image
                // after exec or a receiver reads it there.
                svc6(NR_FCNTL, n as u64, F_SETFL, O_NONBLOCK, 0, 0, 0);
            }
        }
        n += 1;
    }
    svc6(NR_CLOSE, bell as u64, 0, 0, 0, 0, 0);
    s.conn.store(conn, Ordering::Release);
    s.sock.store(sock, Ordering::Release);
    for entry in &s.deferred {
        let word = entry[0].swap(0, Ordering::AcqRel);
        if word == 0 {
            continue;
        }
        count(count::DEFERRED, 1);
        let event = [
            entry[1].load(Ordering::Relaxed),
            entry[2].load(Ordering::Relaxed),
        ];
        super::epoll::ctl(
            (word >> 32) - 1,
            EPOLL_CTL_ADD,
            word as u32 as u64,
            event.as_ptr() as u64,
        );
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Application buffers.

/// An application's buffers: one (`buf`, `len`), or an iovec array.
#[derive(Clone, Copy)]
struct Bufs {
    iov: u64,
    count: usize,
    one: [u64; 2],
}

impl Bufs {
    fn one(buf: u64, len: u64) -> Self {
        Self {
            iov: 0,
            count: 1,
            one: [buf, len],
        }
    }

    fn vector(iov: u64, count: u64) -> Result<Self, i64> {
        if count > UIO_MAXIOV {
            return Err(-rules::EINVAL);
        }
        if count != 0 && iov == 0 {
            return Err(-rules::EFAULT);
        }
        Ok(Self {
            iov,
            count: count as usize,
            one: [0, 0],
        })
    }

    fn get(&self, i: usize) -> [u64; 2] {
        if self.iov == 0 {
            return self.one;
        }
        // SAFETY: the application's iovec array (a fault is the caller's).
        unsafe { ((self.iov + 16 * i as u64) as *const [u64; 2]).read_unaligned() }
    }

    fn total(&self) -> u64 {
        (0..self.count).fold(0u64, |sum, i| sum.saturating_add(self.get(i)[1]))
    }

    /// Copy the bytes from offset `skip` into `out`: the count copied.
    fn gather(&self, mut skip: u64, out: &mut [u8]) -> usize {
        let mut done = 0usize;
        for i in 0..self.count {
            if done == out.len() {
                break;
            }
            let [base, len] = self.get(i);
            if skip >= len {
                skip -= len;
                continue;
            }
            let take = ((len - skip) as usize).min(out.len() - done);
            // SAFETY: the application's buffer (a fault is the caller's).
            unsafe {
                core::ptr::copy_nonoverlapping(
                    (base + skip) as *const u8,
                    out.as_mut_ptr().add(done),
                    take,
                );
            }
            done += take;
            skip = 0;
        }
        done
    }

    /// Copy `src` into the buffers from offset `skip`: the count copied.
    fn scatter(&self, mut skip: u64, src: &[u8]) -> usize {
        let mut done = 0usize;
        for i in 0..self.count {
            if done == src.len() {
                break;
            }
            let [base, len] = self.get(i);
            if skip >= len {
                skip -= len;
                continue;
            }
            let take = ((len - skip) as usize).min(src.len() - done);
            // SAFETY: the application's buffer (a fault is the caller's).
            unsafe {
                core::ptr::copy_nonoverlapping(
                    src.as_ptr().add(done),
                    (base + skip) as *mut u8,
                    take,
                );
            }
            done += take;
            skip = 0;
        }
        done
    }
}

/// Linux `struct msghdr` (AArch64).
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct MsgHdr {
    name: u64,
    namelen: u32,
    pad: u32,
    iov: u64,
    iovlen: u64,
    control: u64,
    controllen: u64,
    flags: i32,
    pad2: i32,
}

/// Write `addr` for the caller: at most `*lenp` bytes, then its length.
fn put_addr(addr: Addr, out: u64, lenp: u64) -> i64 {
    if lenp == 0 {
        return -rules::EFAULT;
    }
    let (bytes, len) = addr.to_bytes();
    // SAFETY: the caller's socklen_t (a fault is the caller's).
    let room = unsafe { (lenp as *const u32).read_unaligned() };
    let copy = match rules::address_copy(room, len) {
        Ok(copy) => copy,
        Err(errno) => return errno,
    };
    if copy != 0 {
        if out == 0 {
            return -rules::EFAULT;
        }
        // SAFETY: the caller's sockaddr buffer of at least `room` bytes.
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), out as *mut u8, copy) };
    }
    // SAFETY: as above.
    unsafe { (lenp as *mut u32).write_unaligned(len as u32) };
    0
}

/// The sockaddr at `addr` of `len` bytes.
fn get_addr(addr: u64, len: u64) -> Result<Option<Addr>, i64> {
    if addr == 0 {
        return Err(-rules::EFAULT);
    }
    if (len as u32 as i32) < 0 {
        return Err(-rules::EINVAL);
    }
    let mut bytes = [0u8; rules::SOCKADDR_IN6];
    let take = (len as u32 as usize).min(bytes.len());
    // SAFETY: the caller's sockaddr of `len` bytes (a fault is the caller's).
    unsafe { core::ptr::copy_nonoverlapping(addr as *const u8, bytes.as_mut_ptr(), take) };
    rules::parse_sockaddr(&bytes[..take], len as u32 as usize)
}

// ---------------------------------------------------------------------------
// The calls.

/// Whether the call is this module's (`call` serves it).
pub(super) fn owns(nr: u64, a: u64, b: u64, c: u64) -> bool {
    if nr == NR_SOCKET {
        return rules::socket_request(a, b, c).is_some();
    }
    if COUNT.load(Ordering::Acquire) == 0 && CANDIDATES.load(Ordering::Acquire) == 0 {
        return false;
    }
    match nr {
        NR_EPOLL_CTL => Held::of(c).is_some_and(|h| h.s().sock.load(Ordering::Acquire) == 0),
        NR_CLOSE | NR_DUP | NR_FCNTL => is_inet(a),
        NR_BIND | NR_LISTEN | NR_ACCEPT | NR_ACCEPT4 | NR_CONNECT | NR_GETSOCKNAME
        | NR_GETPEERNAME | NR_SENDTO | NR_RECVFROM | NR_SETSOCKOPT | NR_GETSOCKOPT
        | NR_SHUTDOWN | NR_SENDMSG | NR_RECVMSG | NR_RECVMMSG | NR_SENDMMSG | NR_READ
        | NR_WRITE | NR_READV | NR_WRITEV | NR_IOCTL | NR_FSTAT => is_inet(a) || claim(a),
        // The stat of a socket's empty name is its fstat (glibc's fstat).
        NR_NEWFSTATAT => c & AT_EMPTY_PATH != 0 && empty_name(b) && (is_inet(a) || claim(a)),
        _ => false,
    }
}

/// The first call on a candidate number: adopted (a socket of this module
/// from now on), or no socket of NetworkOS's (forgotten; the rest of the
/// dispatch serves it).
fn claim(fd: u64) -> bool {
    candidate(fd) && adopt_unknown(fd).is_some()
}

/// After the Kernel answered `ret` to dup, dup3 or fcntl(F_DUPFD*) of `a`
/// in the rest of the dispatch: a duplicate of a candidate is one too.
pub(super) fn duplicated(nr: u64, a: u64, b: u64, ret: i64) {
    let duplicate = match nr {
        NR_DUP | NR_DUP3 => true,
        NR_FCNTL => b == F_DUPFD || b == F_DUPFD_CLOEXEC,
        _ => false,
    };
    if duplicate && !is_error(ret) && candidate(a) {
        mark(ret as u64);
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn call(nr: u64, a: u64, b: u64, c: u64, d: u64, e: u64, f: u64, judged: bool) -> i64 {
    if !judged && super::arm::rejudges() {
        // From a rewritten call site: a Linux syscall filter judges the
        // application's call first.
        return super::patch::judged_call(nr, a, b, c, d, e, f);
    }
    match nr {
        NR_SOCKET => return socket(a, b, c),
        NR_CLOSE => {
            super::direct::observe(nr, a, b, c);
            forget(a);
            return svc6(NR_CLOSE, a, 0, 0, 0, 0, 0);
        }
        NR_EPOLL_CTL => return defer_ctl(a, b, c, d),
        _ => {}
    }
    let Some(held) = Held::of(a) else {
        return svc6(nr, a, b, c, d, e, f);
    };
    let s = held.s();
    let duplicate = nr == NR_DUP || (nr == NR_FCNTL && (b == F_DUPFD || b == F_DUPFD_CLOEXEC));
    if duplicate {
        return dup_number(nr, a, b, c, held.0);
    }
    if !own(s) && adopt_inherited(s, a).is_err() {
        // A socket of the parent's connection (a fork child) this process
        // may not use: its number only closes and duplicates here.
        count(count::FOREIGN, 1);
        return -rules::EBADF;
    }
    match nr {
        NR_FCNTL => fcntl(s, a, b, c),
        NR_IOCTL => ioctl(s, a, b, c),
        NR_FSTAT => fstat(a, b),
        NR_NEWFSTATAT => fstat(a, c),
        NR_BIND => bind(s, b, c),
        NR_LISTEN => listen(s, b),
        NR_ACCEPT => accept(s, a, b, c, 0),
        NR_ACCEPT4 => accept(s, a, b, c, d),
        NR_CONNECT => connect(s, a, b, c),
        NR_GETSOCKNAME => getsockname(s, b, c),
        NR_GETPEERNAME => getpeername(s, b, c),
        NR_SETSOCKOPT => setsockopt(s, b, c, d, e),
        NR_GETSOCKOPT => getsockopt(s, b, c, d, e),
        NR_SHUTDOWN => shutdown(s, b),
        NR_READ => recv(s, a, Bufs::one(b, c), 0, None),
        NR_READV => match Bufs::vector(b, c) {
            Ok(bufs) => recv(s, a, bufs, 0, None),
            Err(errno) => errno,
        },
        NR_RECVFROM => recv(s, a, Bufs::one(b, c), d, Some(Name::Pointer(e, f))),
        NR_RECVMSG => recvmsg(s, a, b, c),
        NR_RECVMMSG => recvmmsg(s, a, b, c, d),
        NR_WRITE => send(s, a, Bufs::one(b, c), 0, None),
        NR_WRITEV => match Bufs::vector(b, c) {
            Ok(bufs) => send(s, a, bufs, 0, None),
            Err(errno) => errno,
        },
        NR_SENDTO => {
            let dest = if e != 0 && f != 0 {
                match get_addr(e, f) {
                    Ok(addr) => addr,
                    Err(errno) => return errno,
                }
            } else {
                None
            };
            send(s, a, Bufs::one(b, c), d, dest)
        }
        NR_SENDMSG => sendmsg(s, a, b, c),
        NR_SENDMMSG => sendmmsg(s, a, b, c, d),
        _ => svc6(nr, a, b, c, d, e, f),
    }
}

/// A socket the parent's connection made (a fork child's record): adopt it
/// on this process's connection by number `fd`, once (stage B4).
fn adopt_inherited(s: &Sock, fd: u64) -> Result<(), i64> {
    let _setup = Setup::of(s);
    if own(s) {
        return Ok(());
    }
    let answer = adopt_rpc(fd)?;
    if answer.errno() != 0 || answer.entry.sock_id == 0 {
        return Err(answer.errno().min(-1));
    }
    s.sock.store(answer.entry.sock_id, Ordering::Release);
    s.conn
        .store(CONNECTION.load(Ordering::Acquire), Ordering::Release);
    Ok(())
}

/// The record of a live socket this process names `sock` on connection
/// `conn`, if one does.
fn live_socket(conn: u64, sock: u32) -> Option<usize> {
    SOCKS.iter().position(|s| {
        s.live.load(Ordering::Acquire) != 0
            && s.sock.load(Ordering::Acquire) == sock
            && s.conn.load(Ordering::Acquire) == conn
    })
}

/// The address `facts` name: ip, port (an IPv4 address in its first four
/// bytes).
fn fact_addr(v6: bool, ip: [u8; 16], port: u16) -> Addr {
    if v6 {
        Addr { v6, ip, port }
    } else {
        Addr::v4([ip[0], ip[1], ip[2], ip[3]], port)
    }
}

/// A candidate number `fd` (kept across exec, received with SCM_RIGHTS): if
/// it holds a socket's bell, adopt the socket on this process's connection
/// and rebuild its record from NetworkOS's facts and the Kernel's flags of
/// the number (stage B4). `None`: no socket of NetworkOS's (the ordinary
/// call answers), or refused.
fn adopt_unknown(fd: u64) -> Option<Held> {
    unmark(fd);
    let answer = adopt_rpc(fd).ok()?;
    let sock = answer.entry.sock_id;
    let len = usize::from(answer.entry.payload_len).min(answer.entry.payload.len());
    let facts = SocketFactsV1::from_bytes(&answer.entry.payload[..len]);
    let errno = answer.errno();
    drop(answer);
    let facts = facts.filter(|_| errno == 0 && sock != 0)?;
    let conn = CONNECTION.load(Ordering::Acquire);
    if let Some(i) = live_socket(conn, sock) {
        // Another number of this process names it already.
        add_number(fd as i64, i);
        return Held::of(fd);
    }
    use abi::net::*;
    let fl = svc6(NR_FCNTL, fd, F_GETFL, 0, 0, 0, 0);
    let v6 = facts.kind & SOCKET_FACT_V6_V1 != 0;
    let kind = if v6 { V6 } else { 0 }
        | if facts.kind & SOCKET_FACT_DGRAM_V1 != 0 {
            DGRAM
        } else {
            0
        };
    let mut flags = 0;
    for (fact, flag) in [
        (SOCKET_FACT_LOCAL_V1, LOCAL),
        (SOCKET_FACT_SHUT_RD_V1, SHUT_RD),
        (SOCKET_FACT_SHUT_WR_V1, SHUT_WR),
    ] {
        if facts.kind & fact != 0 {
            flags |= flag;
        }
    }
    if !is_error(fl) && fl as u64 & O_NONBLOCK != 0 {
        flags |= NONBLOCK;
    }
    if kind & DGRAM != 0 && facts.kind & SOCKET_FACT_PEER_SET_V1 != 0 {
        flags |= PEER;
    }
    let i = make(fd, kind, flags)?;
    let s = &SOCKS[i];
    if facts.kind & SOCKET_FACT_LOCAL_SET_V1 != 0 {
        store_addr(&s.local, fact_addr(v6, facts.local_ip, facts.local_port));
    }
    if facts.kind & SOCKET_FACT_PEER_SET_V1 != 0 {
        store_addr(&s.peer, fact_addr(v6, facts.peer_ip, facts.peer_port));
    }
    let phase = match facts.phase {
        SOCKET_PHASE_BOUND_V1 => BOUND,
        SOCKET_PHASE_CONNECTING_V1 => CONNECTING,
        SOCKET_PHASE_CONNECTED_V1 => CONNECTED,
        SOCKET_PHASE_LISTENING_V1 => LISTENING,
        SOCKET_PHASE_FAILED_V1 => FAILED,
        _ => NEW,
    };
    s.phase.store(phase, Ordering::Release);
    s.conn.store(conn, Ordering::Release);
    s.sock.store(sock, Ordering::Release);
    Held::of(fd)
}

fn socket(domain: u64, ty: u64, protocol: u64) -> i64 {
    let kind = match rules::socket_request(domain, ty, protocol) {
        Some(Ok(kind)) => kind,
        Some(Err(errno)) => return errno,
        None => return svc6(NR_SOCKET, domain, ty, protocol, 0, 0, 0),
    };
    // A confined process without a grant cannot make one (as before).
    if let Err(errno) = open()
        && errno == -EACCES
    {
        return errno;
    }
    let pair = match eventfd::bell_pair() {
        Ok(pair) => pair,
        Err(errno) => return errno,
    };
    // The placeholder: an end whose peer is closed (it reports a hang-up,
    // as an unconnected Linux socket does).
    svc6(NR_CLOSE, pair[1] as u64, 0, 0, 0, 0, 0);
    let fd = pair[0] as u64;
    if fd as usize >= MAX_NUMBER {
        svc6(NR_CLOSE, fd, 0, 0, 0, 0, 0);
        return -rules::EMFILE;
    }
    if !kind.cloexec {
        svc6(NR_FCNTL, fd, F_SETFD, 0, 0, 0, 0);
    }
    super::direct::forget(fd);
    let flags = if kind.nonblock { NONBLOCK } else { 0 };
    let k = if kind.v6 { V6 } else { 0 } | if kind.dgram { DGRAM } else { 0 };
    if make(fd, k, flags).is_none() {
        svc6(NR_CLOSE, fd, 0, 0, 0, 0, 0);
        return -rules::EMFILE;
    }
    fd as i64
}

fn dup_number(nr: u64, a: u64, b: u64, c: u64, i: usize) -> i64 {
    let ret = svc6(nr, a, b, c, 0, 0, 0);
    if !is_error(ret) {
        super::direct::forget(ret as u64);
        add_number(ret, i);
    }
    ret
}

/// Install the socket identity only after the target was replaced.
pub(super) fn replaced(old: u64, new: u64) {
    let source = index(old);
    forget(new);
    if let Some(index) = source {
        add_number(new as i64, index);
    } else {
        duplicated(NR_DUP3, old, new, new as i64);
    }
}

/// An epoll registration of a socket that has no bell yet: kept, and made on
/// the bell when the socket gets it.
fn defer_ctl(epfd: u64, op: u64, fd: u64, event: u64) -> i64 {
    let Some(held) = Held::of(fd) else {
        return super::epoll::ctl(epfd, op, fd, event);
    };
    let s = held.s();
    if s.sock.load(Ordering::Acquire) != 0 || epfd >= u64::from(u32::MAX) {
        return super::epoll::ctl(epfd, op, fd, event);
    }
    let key = (epfd + 1) << 32 | fd;
    let found = s
        .deferred
        .iter()
        .position(|e| e[0].load(Ordering::Acquire) == key);
    match op {
        EPOLL_CTL_ADD | EPOLL_CTL_MOD => {
            if event == 0 {
                return -rules::EFAULT;
            }
            // SAFETY: the caller's epoll_event (a fault is the caller's).
            let ev = unsafe { (event as *const [u64; 2]).read_unaligned() };
            let slot = match (op, found) {
                (EPOLL_CTL_ADD, Some(_)) => return -EEXIST,
                (EPOLL_CTL_MOD, None) => return -ENOENT,
                (_, Some(slot)) => slot,
                (_, None) => {
                    match s
                        .deferred
                        .iter()
                        .position(|e| e[0].load(Ordering::Acquire) == 0)
                    {
                        Some(slot) => slot,
                        // No room: the placeholder's registration.
                        None => return super::epoll::ctl(epfd, op, fd, event),
                    }
                }
            };
            let entry = &s.deferred[slot];
            entry[1].store(ev[0], Ordering::Relaxed);
            entry[2].store(ev[1], Ordering::Relaxed);
            entry[0].store(key, Ordering::Release);
            0
        }
        EPOLL_CTL_DEL => match found {
            Some(slot) => {
                s.deferred[slot][0].store(0, Ordering::Release);
                0
            }
            None => super::epoll::ctl(epfd, op, fd, event),
        },
        _ => super::epoll::ctl(epfd, op, fd, event),
    }
}

fn nonblocking(s: &Sock, flags: u64) -> bool {
    s.flags.load(Ordering::Relaxed) & NONBLOCK != 0 || flags & rules::MSG_DONTWAIT != 0
}

fn set_flag(s: &Sock, flag: u32, on: bool) {
    if on {
        s.flags.fetch_or(flag, Ordering::AcqRel);
    } else {
        s.flags.fetch_and(!flag, Ordering::AcqRel);
    }
}

fn fcntl(s: &Sock, fd: u64, cmd: u64, arg: u64) -> i64 {
    match cmd {
        F_GETFL => {
            O_RDWR
                | if s.flags.load(Ordering::Relaxed) & NONBLOCK != 0 {
                    O_NONBLOCK as i64
                } else {
                    0
                }
        }
        F_SETFL => {
            set_flag(s, NONBLOCK, arg & O_NONBLOCK != 0);
            // Best effort: a confined process may not change the flags.
            svc6(NR_FCNTL, fd, F_SETFL, arg & O_NONBLOCK, 0, 0, 0);
            0
        }
        _ => svc6(NR_FCNTL, fd, cmd, arg, 0, 0, 0),
    }
}

fn ioctl(s: &Sock, fd: u64, cmd: u64, arg: u64) -> i64 {
    match cmd as u32 {
        FIONBIO => {
            if arg == 0 {
                return -rules::EFAULT;
            }
            // SAFETY: the caller's int (a fault is the caller's).
            let on = unsafe { (arg as *const i32).read_unaligned() } != 0;
            set_flag(s, NONBLOCK, on);
            let flag = if on { O_NONBLOCK } else { 0 };
            svc6(NR_FCNTL, fd, F_SETFL, flag, 0, 0, 0);
            0
        }
        FIONREAD => {
            if arg == 0 {
                return -rules::EFAULT;
            }
            let n = readable(s);
            // SAFETY: as above.
            unsafe { (arg as *mut i32).write_unaligned(n) };
            0
        }
        interfaces::LIST => interface_list(s, arg),
        command if interfaces::asks(command, s.kind.load(Ordering::Relaxed) & V6 != 0) => {
            let mut request = [0; interfaces::REQUEST_BYTES];
            let copied = super::procself::copy_in(arg, &mut request);
            if copied != 0 {
                return copied;
            }
            let network = match network(s) {
                Ok(network) => network,
                Err(errno) => return errno,
            };
            match interfaces::answer(network, command, &mut request) {
                0 => super::procself::copy_out(arg, &request),
                errno => errno,
            }
        }
        _ => -rules::ENOTTY,
    }
}

/// The addresses of this process's network, as NetworkOS answers them now. A
/// process it gives no connection has no interface; one it does not tell of
/// the uplink (a namespace of its own) sees its loopback alone.
fn network(s: &Sock) -> Result<Network, i64> {
    let mut req = request(Op::NetCfgGetV2);
    // The socket the call names, for a filtered caller's ticket.
    req.sock_id = s.sock.load(Ordering::Acquire);
    // A connection that has ended is opened again by the second question; one
    // that cannot be opened is no network.
    let answer = match rpc(&req, None, 0) {
        Err(errno) if errno == -rules::ENOTCONN => rpc(&req, None, 0),
        answer => answer,
    };
    let answer = match answer {
        Ok(answer) => answer,
        Err(errno) if [EACCES, EPERM, rules::ENOTCONN].contains(&-errno) => {
            return Ok(Network::Absent);
        }
        Err(errno) => return Err(errno),
    };
    match answer.errno() {
        0 => {}
        errno if errno == -EPERM => return Ok(Network::Loopback),
        errno => return Err(errno),
    }
    if usize::from(answer.entry.payload_len) != core::mem::size_of::<NetCfgV2>() {
        return Err(-EIO);
    }
    // SAFETY: the answer holds a whole record of plain words.
    let settings = unsafe {
        answer
            .entry
            .payload
            .as_ptr()
            .cast::<NetCfgV2>()
            .read_unaligned()
    };
    Ok(Network::new(settings.ip4, settings.mask4))
}

/// SIOCGIFCONF: `struct ifconf { int len; struct ifreq *req; }`. Without a
/// buffer, the bytes the list takes; otherwise the records that fit whole.
fn interface_list(s: &Sock, arg: u64) -> i64 {
    let mut asked = [0; 16];
    let copied = super::procself::copy_in(arg, &mut asked);
    if copied != 0 {
        return copied;
    }
    let length = i32::from_ne_bytes(core::array::from_fn(|i| asked[i]));
    let mut at = u64::from_ne_bytes(core::array::from_fn(|i| asked[8 + i]));
    let network = match network(s) {
        Ok(network) => network,
        Err(errno) => return errno,
    };
    let mut total = 0i32;
    if at == 0 {
        total = network.list_bytes();
    } else {
        for record in network.listed(length) {
            let copied = super::procself::copy_out(at, &record);
            if copied != 0 {
                return copied;
            }
            at += record.len() as u64;
            total += record.len() as i32;
        }
    }
    super::procself::copy_out(arg, &total.to_ne_bytes())
}

/// FIONREAD: the bytes a stream holds, or the next datagram's length.
fn readable(s: &Sock) -> i32 {
    let sock = s.sock.load(Ordering::Acquire);
    if sock == 0 {
        return 0;
    }
    if s.kind.load(Ordering::Relaxed) & DGRAM != 0 {
        let mut req = request(Op::RecvAvailable);
        req.sock_id = sock;
        return match rpc(&req, None, 0) {
            Ok(answer) if answer.errno() == 0 => i32::from(answer.entry.payload_len),
            _ => 0,
        };
    }
    if s.phase.load(Ordering::Acquire) != CONNECTED {
        return 0;
    }
    let mut req = request(Op::TcpPeek);
    req.sock_id = sock;
    match rpc(&req, None, wire::NETWORK_BULK_BYTES_V1) {
        Ok(answer) if answer.errno() == 0 => answer.bulk as i32,
        _ => 0,
    }
}

/// Whether `name` is the empty string (a fault is the caller's).
fn empty_name(name: u64) -> bool {
    // SAFETY: the caller's NUL-terminated name.
    name != 0 && unsafe { (name as *const u8).read_volatile() } == 0
}

/// fstat of a socket: the Kernel's stat of the number, a socket's mode. A
/// Kernel refusal (a confined process's bell) answers a socket's stat alone.
fn fstat(fd: u64, out: u64) -> i64 {
    if out == 0 {
        return -rules::EFAULT;
    }
    let ret = super::descriptor::fstat(fd, out);
    if ret != 0 {
        // SAFETY: the caller's 128-byte struct stat (a fault is the caller's).
        unsafe {
            core::ptr::write_bytes(out as *mut u8, 0, 128);
            ((out + 20) as *mut u32).write_unaligned(1);
            ((out + 56) as *mut u32).write_unaligned(4096);
        }
    }
    // SAFETY: as above (st_mode at 16).
    unsafe { ((out + 16) as *mut u32).write_unaligned(S_IFSOCK | 0o777) };
    0
}

/// Socket `s`'s setup (bind, connect, the first send), one at a time.
struct Setup<'a>(&'a Sock);

impl<'a> Setup<'a> {
    fn of(s: &'a Sock) -> Self {
        while s
            .setup
            .compare_exchange_weak(0, 1, Ordering::Acquire, Ordering::Relaxed)
            .is_err()
        {
            super::yield_hint();
        }
        Setup(s)
    }
}

impl Drop for Setup<'_> {
    fn drop(&mut self) {
        self.0.setup.store(0, Ordering::Release);
    }
}

fn family_matches(s: &Sock, addr: &Addr) -> bool {
    (s.kind.load(Ordering::Relaxed) & V6 != 0) == addr.v6
}

fn bind(s: &Sock, addr: u64, len: u64) -> i64 {
    let addr = match get_addr(addr, len) {
        Ok(Some(addr)) if family_matches(s, &addr) => addr,
        Ok(_) => return -rules::EAFNOSUPPORT,
        Err(errno) => return errno,
    };
    let _setup = Setup::of(s);
    if s.sock.load(Ordering::Acquire) != 0 || s.phase.load(Ordering::Acquire) != NEW {
        return -rules::EINVAL;
    }
    if s.kind.load(Ordering::Relaxed) & DGRAM != 0 {
        let mut req = request(if addr.v6 { Op::Bind6 } else { Op::Bind });
        req.local_port = addr.port;
        let answer = match rpc(&req, None, 0) {
            Ok(answer) => answer,
            Err(errno) => return errno,
        };
        if answer.errno() != 0 {
            return answer.errno();
        }
        let (sock, port) = (answer.entry.sock_id, answer.entry.local_port);
        drop(answer);
        if let Err(errno) = attach(s, sock) {
            return errno;
        }
        store_addr(&s.local, Addr { port, ..addr });
        s.phase.store(BOUND, Ordering::Release);
        return 0;
    }
    // A stream binds only the IPv4 loopback address (NetworkOS's local
    // streams), as the Kernel's INET path did.
    if addr.v6 || addr.ip4() != [127, 0, 0, 1] {
        return -rules::EOPNOTSUPP;
    }
    let mut req = request(Op::TcpLocalBind);
    req.src_ip = [127, 0, 0, 1];
    req.local_port = addr.port;
    let answer = match rpc(&req, None, 0) {
        Ok(answer) => answer,
        Err(errno) => return errno,
    };
    if answer.errno() != 0 {
        return answer.errno();
    }
    let (sock, port) = (answer.entry.sock_id, answer.entry.local_port);
    drop(answer);
    if let Err(errno) = attach(s, sock) {
        return errno;
    }
    set_flag(s, LOCAL, true);
    store_addr(&s.local, Addr::v4([127, 0, 0, 1], port));
    s.phase.store(BOUND, Ordering::Release);
    0
}

fn listen(s: &Sock, backlog: u64) -> i64 {
    let _setup = Setup::of(s);
    let phase = s.phase.load(Ordering::Acquire);
    if s.kind.load(Ordering::Relaxed) & DGRAM != 0
        || s.flags.load(Ordering::Relaxed) & LOCAL == 0
        || !matches!(phase, BOUND | LISTENING)
    {
        return -rules::EOPNOTSUPP;
    }
    let mut req = request(Op::TcpLocalListen);
    req.sock_id = s.sock.load(Ordering::Acquire);
    req.dst_port = (backlog as u32 as i32).clamp(0, 65535) as u16;
    match rpc(&req, None, 0) {
        Ok(answer) if answer.errno() == 0 => {
            s.phase.store(LISTENING, Ordering::Release);
            0
        }
        Ok(answer) => answer.errno(),
        Err(errno) => errno,
    }
}

fn accept(s: &Sock, fd: u64, addr: u64, lenp: u64, flags: u64) -> i64 {
    let flags = flags as u32 as u64;
    if flags & !(rules::SOCK_NONBLOCK | rules::SOCK_CLOEXEC) != 0 {
        return -rules::EINVAL;
    }
    if s.phase.load(Ordering::Acquire) != LISTENING {
        return -rules::EINVAL;
    }
    let mut waiter = Waiter::new(fd as i32, POLLIN, true);
    let (sock, port, peer) = loop {
        let mut req = request(Op::TcpLocalAccept);
        req.sock_id = s.sock.load(Ordering::Acquire);
        let answer = match rpc(&req, None, 0) {
            Ok(answer) => answer,
            Err(errno) => return errno,
        };
        match answer.errno() {
            0 => {
                break (
                    answer.entry.sock_id,
                    answer.entry.local_port,
                    answer.entry.dst_port,
                );
            }
            errno => {
                if errno == -rules::EAGAIN {
                    super::epoll::drained(fd);
                }
                if errno != -rules::EAGAIN || nonblocking(s, 0) {
                    return errno;
                }
            }
        }
        drop(answer);
        count(count::WAITS, 1);
        if let Err(errno) = waiter.wait() {
            return interrupted(errno, 0);
        }
    };
    let cloexec = if flags & rules::SOCK_CLOEXEC != 0 {
        wire::BIND_CLOEXEC_V1
    } else {
        0
    };
    let conn = CONNECTION.load(Ordering::Acquire);
    let new = svc6(
        NR_CONNECTION,
        wire::SELF_OP_BIND_SOCKET_V1,
        conn,
        u64::from(sock),
        cloexec,
        0,
        0,
    );
    let close_it = || {
        let mut req = request(Op::TcpClose);
        req.sock_id = sock;
        let _ = rpc(&req, None, 0);
    };
    if is_error(new) {
        close_it();
        return new;
    }
    let made = if (new as usize) < MAX_NUMBER {
        super::direct::forget(new as u64);
        let nonblock = if flags & rules::SOCK_NONBLOCK != 0 {
            NONBLOCK
        } else {
            0
        };
        make(new as u64, 0, nonblock | LOCAL)
    } else {
        None
    };
    let Some(i) = made else {
        svc6(NR_CLOSE, new as u64, 0, 0, 0, 0, 0);
        close_it();
        return -rules::EMFILE;
    };
    let t = &SOCKS[i];
    t.conn.store(conn, Ordering::Release);
    t.sock.store(sock, Ordering::Release);
    store_addr(&t.local, Addr::v4([127, 0, 0, 1], port));
    store_addr(&t.peer, Addr::v4([127, 0, 0, 1], peer));
    t.phase.store(CONNECTED, Ordering::Release);
    if addr != 0 {
        let ret = put_addr(Addr::v4([127, 0, 0, 1], peer), addr, lenp);
        if ret != 0 {
            forget(new as u64);
            svc6(NR_CLOSE, new as u64, 0, 0, 0, 0, 0);
            return ret;
        }
    }
    new
}

/// A wait ended with `errno` in a call that moved `done` bytes: a signal
/// with a handler restarts or interrupts it (`linux_libos::transfer`).
fn interrupted(errno: i64, done: u64) -> i64 {
    if errno == -linux_libos::transfer::EINTR {
        linux_libos::transfer::after_signal(done)
    } else if done != 0 {
        done as i64
    } else {
        errno
    }
}

fn connect(s: &Sock, fd: u64, addr: u64, len: u64) -> i64 {
    let dgram = s.kind.load(Ordering::Relaxed) & DGRAM != 0;
    let addr = match get_addr(addr, len) {
        Ok(Some(addr)) if family_matches(s, &addr) => addr,
        // AF_UNSPEC dissolves a datagram socket's association.
        Ok(None) if dgram => {
            set_flag(s, PEER, false);
            clear_addr(&s.peer);
            return 0;
        }
        Ok(_) => return -rules::EAFNOSUPPORT,
        Err(errno) => return errno,
    };
    if dgram {
        // As the Kernel's INET path: an IPv6 datagram peer is the loopback only.
        if addr.v6 && !addr.is_loopback6() {
            return -rules::EAFNOSUPPORT;
        }
        let _setup = Setup::of(s);
        if s.sock.load(Ordering::Acquire) == 0 {
            let mut req = request(if addr.v6 { Op::Bind6 } else { Op::Bind });
            req.local_port = 0;
            let answer = match rpc(&req, None, 0) {
                Ok(answer) => answer,
                Err(errno) => return errno,
            };
            if answer.errno() != 0 {
                return answer.errno();
            }
            let (sock, port) = (answer.entry.sock_id, answer.entry.local_port);
            drop(answer);
            if let Err(errno) = attach(s, sock) {
                return errno;
            }
            store_addr(
                &s.local,
                Addr {
                    port,
                    ..Addr::any(addr.v6)
                },
            );
            s.phase.store(BOUND, Ordering::Release);
        }
        store_addr(&s.peer, addr);
        set_flag(s, PEER, true);
        return 0;
    }
    {
        let _setup = Setup::of(s);
        match s.phase.load(Ordering::Acquire) {
            CONNECTED | LISTENING => return -rules::EISCONN,
            CONNECTING if nonblocking(s, 0) => return -rules::EALREADY,
            CONNECTING => {}
            BOUND => return -rules::EOPNOTSUPP,
            _ => {
                if let Err(errno) = open_stream(s, addr) {
                    return errno;
                }
                if s.phase.load(Ordering::Acquire) == CONNECTED {
                    return 0;
                }
                if nonblocking(s, 0) {
                    return -rules::EINPROGRESS;
                }
            }
        }
    }
    let mut waiter = Waiter::new(fd as i32, POLLOUT, true);
    loop {
        match settle(s) {
            Ok(true) => return 0,
            Ok(false) => {}
            Err(errno) => return errno,
        }
        if let Err(errno) = waiter.wait() {
            return interrupted(errno, 0);
        }
    }
}

/// Open the stream of socket `s` to `addr`: connected at once (a loopback
/// stream) or connecting.
fn open_stream(s: &Sock, addr: Addr) -> Result<(), i64> {
    let local = addr.is_loopback4();
    count(
        if addr.v6 {
            count::CONNECT6
        } else {
            count::CONNECT
        },
        1,
    );
    let mut req = request(if addr.v6 { Op::TcpOpen6 } else { Op::TcpOpen });
    if addr.v6 {
        req.payload[..16].copy_from_slice(&addr.ip);
        req.payload[16..18].copy_from_slice(&addr.port.to_be_bytes());
        req.payload_len = 18;
    } else {
        req.dst_ip = addr.ip4();
        req.dst_port = addr.port;
    }
    let answer = rpc(&req, None, 0)?;
    let (errno, sock, port) = (
        answer.errno(),
        answer.entry.sock_id,
        answer.entry.local_port,
    );
    drop(answer);
    if sock == 0 || (errno != 0 && errno != -rules::EINPROGRESS) {
        count(count::CONNECT_ERROR, 1);
        count(count::LAST_ERRNO, errno.unsigned_abs());
    }
    if sock == 0 {
        return Err(rules::connect_refused(errno));
    }
    if errno != 0 && errno != -rules::EINPROGRESS {
        return Err(errno);
    }
    attach(s, sock)?;
    store_addr(&s.peer, addr);
    s.error.store(0, Ordering::Relaxed);
    if local {
        set_flag(s, LOCAL, true);
        store_addr(&s.local, Addr::v4([127, 0, 0, 1], port));
        s.phase.store(CONNECTED, Ordering::Release);
    } else {
        clear_addr(&s.local);
        s.phase.store(
            if errno == 0 { CONNECTED } else { CONNECTING },
            Ordering::Release,
        );
    }
    Ok(())
}

/// A connecting stream: how its handshake stands (`Ok(true)` connected,
/// `Ok(false)` still going on, `Err` how it failed). Any other phase answers
/// whether it is connected.
fn settle(s: &Sock) -> Result<bool, i64> {
    match s.phase.load(Ordering::Acquire) {
        CONNECTED => return Ok(true),
        CONNECTING => {}
        _ => return Ok(false),
    }
    let mut req = request(Op::TcpOpen);
    req.sock_id = s.sock.load(Ordering::Acquire);
    count(count::SETTLE, 1);
    let errno = rpc(&req, None, 0)?.errno();
    if errno != 0 && errno != -rules::EINPROGRESS {
        count(count::SETTLE_FAILED, 1);
        count(count::LAST_ERRNO, errno.unsigned_abs());
    }
    match errno {
        0 => {
            s.phase.store(CONNECTED, Ordering::Release);
            Ok(true)
        }
        e if e == -rules::EINPROGRESS => Ok(false),
        e => {
            // NetworkOS retired the socket: its bell reports a hang-up.
            s.phase.store(FAILED, Ordering::Release);
            s.sock.store(0, Ordering::Release);
            s.conn.store(0, Ordering::Release);
            clear_addr(&s.peer);
            Err(e)
        }
    }
}

fn getsockname(s: &Sock, addr: u64, lenp: u64) -> i64 {
    let v6 = s.kind.load(Ordering::Relaxed) & V6 != 0;
    let local = load_addr(&s.local).unwrap_or(Addr::any(v6));
    put_addr(local, addr, lenp)
}

fn getpeername(s: &Sock, addr: u64, lenp: u64) -> i64 {
    let connected = if s.kind.load(Ordering::Relaxed) & DGRAM != 0 {
        s.flags.load(Ordering::Acquire) & PEER != 0
    } else {
        matches!(settle(s), Ok(true))
    };
    match load_addr(&s.peer).filter(|_| connected) {
        Some(peer) => put_addr(peer, addr, lenp),
        None => -rules::ENOTCONN,
    }
}

fn read_int(value: u64, len: u64) -> Result<u32, i64> {
    if (len as u32 as usize) < 4 {
        return Err(-rules::EINVAL);
    }
    if value == 0 {
        return Err(-rules::EFAULT);
    }
    // SAFETY: the caller's option value (a fault is the caller's).
    Ok(unsafe { (value as *const u32).read_unaligned() })
}

fn kept_flag(kept: Kept) -> u32 {
    match kept {
        Kept::ReuseAddr => REUSEADDR,
        Kept::KeepAlive => KEEPALIVE,
        Kept::NoDelay => NODELAY,
    }
}

fn setsockopt(s: &Sock, level: u64, name: u64, value: u64, len: u64) -> i64 {
    let dgram = s.kind.load(Ordering::Relaxed) & DGRAM != 0;
    match rules::set_option(dgram, level, name) {
        SetOption::Keep(kept) => match read_int(value, len) {
            Ok(v) => {
                set_flag(s, kept_flag(kept), v != 0);
                0
            }
            Err(errno) => errno,
        },
        SetOption::Linger => {
            if (len as u32 as usize) < 8 {
                return -rules::EINVAL;
            }
            if value == 0 {
                return -rules::EFAULT;
            }
            // SAFETY: the caller's struct linger (a fault is the caller's).
            let raw = unsafe { (value as *const [u32; 2]).read_unaligned() };
            s.linger.store(
                u64::from(u32::from(raw[0] != 0)) | u64::from(raw[1]) << 32,
                Ordering::Relaxed,
            );
            0
        }
        SetOption::Ignore => 0,
        SetOption::Refuse => -rules::ENOPROTOOPT,
    }
}

fn getsockopt(s: &Sock, level: u64, name: u64, value: u64, lenp: u64) -> i64 {
    let kind = s.kind.load(Ordering::Relaxed);
    let listening = s.phase.load(Ordering::Acquire) == LISTENING;
    let answer = rules::get_option(kind & V6 != 0, kind & DGRAM != 0, listening, level, name);
    let (bytes, len) = match answer {
        GetOption::Fail(errno) => return errno,
        GetOption::Linger => (s.linger.load(Ordering::Relaxed).to_le_bytes(), 8),
        GetOption::Int(v) => (u64::from(v).to_le_bytes(), 4),
        GetOption::Kept(kept) => (
            u64::from(s.flags.load(Ordering::Relaxed) & kept_flag(kept) != 0).to_le_bytes(),
            4,
        ),
        GetOption::Error => (u64::from(so_error(s)).to_le_bytes(), 4),
    };
    if lenp == 0 {
        return -rules::EFAULT;
    }
    // SAFETY: the caller's socklen_t (a fault is the caller's).
    let room = unsafe { (lenp as *const u32).read_unaligned() };
    let copy = match rules::address_copy(room, len) {
        Ok(copy) => copy,
        Err(errno) => return errno,
    };
    if copy != 0 {
        if value == 0 {
            return -rules::EFAULT;
        }
        // SAFETY: the caller's option buffer of `room` bytes.
        unsafe { core::ptr::copy_nonoverlapping(bytes.as_ptr(), value as *mut u8, copy) };
    }
    // SAFETY: as above.
    unsafe { (lenp as *mut u32).write_unaligned(copy as u32) };
    0
}

/// SO_ERROR: a connecting stream's outcome, else the pending error, taken.
fn so_error(s: &Sock) -> u32 {
    if let Err(errno) = settle(s) {
        return (-errno) as u32;
    }
    s.error.swap(0, Ordering::AcqRel)
}

fn shutdown(s: &Sock, how: u64) -> i64 {
    let how = how as u32;
    if how > 2 {
        return -rules::EINVAL;
    }
    let (rd, wr) = (how != 1, how != 0);
    if s.kind.load(Ordering::Relaxed) & DGRAM != 0 {
        if s.flags.load(Ordering::Acquire) & PEER == 0 {
            return -rules::ENOTCONN;
        }
    } else {
        if !matches!(settle(s), Ok(true)) {
            return -rules::ENOTCONN;
        }
        let mut req = request(Op::TcpShutdown);
        req.sock_id = s.sock.load(Ordering::Acquire);
        req.dst_ip = (how as i32).to_le_bytes();
        match rpc(&req, None, 0) {
            Ok(answer) if answer.errno() == 0 => {}
            Ok(answer) => return answer.errno(),
            Err(errno) => return errno,
        }
    }
    if rd {
        set_flag(s, SHUT_RD, true);
    }
    if wr {
        set_flag(s, SHUT_WR, true);
    }
    0
}

/// Where a receive puts the sender's address.
#[derive(Clone, Copy)]
enum Name {
    /// recvfrom: the buffer and its socklen_t.
    Pointer(u64, u64),
    /// recvmsg: the msghdr's name buffer and room; the length is returned.
    Message(u64, u32),
}

/// A receive into `bufs`: the bytes (a datagram's whole length with
/// MSG_TRUNC).
fn recv(s: &Sock, fd: u64, bufs: Bufs, flags: u64, name: Option<Name>) -> i64 {
    match recv_full(s, fd, bufs, flags, name) {
        Ok((n, _, _)) => n,
        Err(errno) => errno,
    }
}

/// (result, the name's length for recvmsg, truncated).
type Received = (i64, u32, bool);

fn recv_full(
    s: &Sock,
    fd: u64,
    bufs: Bufs,
    flags: u64,
    name: Option<Name>,
) -> Result<Received, i64> {
    let flags = flags as u32 as u64;
    if s.kind.load(Ordering::Relaxed) & DGRAM != 0 {
        return recv_datagram(s, fd, bufs, flags, name);
    }
    loop {
        match settle(s) {
            Ok(true) => break,
            Ok(false) if s.phase.load(Ordering::Acquire) == CONNECTING => {
                if nonblocking(s, flags) {
                    return Err(-rules::EAGAIN);
                }
                if let Err(errno) = Waiter::new(fd as i32, POLLOUT, true).wait() {
                    return Err(interrupted(errno, 0));
                }
            }
            Ok(false) => return Err(-rules::ENOTCONN),
            Err(errno) => return Err(errno),
        }
    }
    // A stream names no sender.
    if let Some(Name::Pointer(addr, lenp)) = name
        && addr != 0
        && lenp != 0
    {
        // SAFETY: the caller's socklen_t (a fault is the caller's).
        unsafe { (lenp as *mut u32).write_unaligned(0) };
    }
    if s.flags.load(Ordering::Acquire) & SHUT_RD != 0 {
        return Ok((0, 0, false));
    }
    let want = bufs.total();
    if want == 0 {
        return Ok((0, 0, false));
    }
    let peek = flags & rules::MSG_PEEK != 0;
    let all = flags & rules::MSG_WAITALL != 0 && !peek && !nonblocking(s, flags);
    let mut waiter = Waiter::new(fd as i32, POLLIN, true);
    let mut done = 0u64;
    let part = |done: u64, errno: i64| {
        if done != 0 {
            Ok((done as i64, 0, false))
        } else {
            Err(errno)
        }
    };
    loop {
        let mut req = request(if peek { Op::TcpPeek } else { Op::TcpRecv });
        req.sock_id = s.sock.load(Ordering::Acquire);
        let room = (want - done).min(wire::NETWORK_BULK_BYTES_V1 as u64) as usize;
        count(count::RECV, 1);
        let answer = match rpc(&req, None, room) {
            Ok(answer) => answer,
            Err(errno) => return part(done, errno),
        };
        match answer.errno() {
            0 => {
                let got = answer.bytes();
                if got.is_empty() {
                    // End of the stream.
                    count(count::RECV_EOF, 1);
                    return Ok((done as i64, 0, false));
                }
                count(count::RECV_BYTES, got.len() as u64);
                done += bufs.scatter(done, &got[..got.len().min(room)]) as u64;
                if !all || done >= want {
                    return Ok((done as i64, 0, false));
                }
            }
            e if e == -rules::EAGAIN => {
                count(count::RECV_EAGAIN, 1);
                super::epoll::drained(fd);
                if nonblocking(s, flags) {
                    return part(done, e);
                }
            }
            e => {
                count(count::RECV_ERROR, 1);
                count(count::LAST_ERRNO, e.unsigned_abs());
                return part(done, e);
            }
        }
        drop(answer);
        count(count::WAITS, 1);
        if let Err(errno) = waiter.wait() {
            return match interrupted(errno, done) {
                n if n >= 0 => Ok((n, 0, false)),
                n => Err(n),
            };
        }
    }
}

fn recv_datagram(
    s: &Sock,
    fd: u64,
    bufs: Bufs,
    flags: u64,
    name: Option<Name>,
) -> Result<Received, i64> {
    if flags & rules::MSG_PEEK != 0 {
        // NetworkOS keeps no peek of a datagram (as the Kernel's INET path).
        return Err(-rules::EOPNOTSUPP);
    }
    let v6 = s.kind.load(Ordering::Relaxed) & V6 != 0;
    if s.sock.load(Ordering::Acquire) == 0 {
        return Err(if nonblocking(s, flags) {
            -rules::EAGAIN
        } else {
            -rules::ENOTCONN
        });
    }
    let mut waiter = Waiter::new(fd as i32, POLLIN, true);
    loop {
        let mut req = request(if v6 { Op::Recv6 } else { Op::Recv });
        req.sock_id = s.sock.load(Ordering::Acquire);
        let answer = rpc(&req, None, wire::NETWORK_BULK_BYTES_V1)?;
        count(count::DGRAM_RECV, 1);
        if answer.errno() == -rules::EAGAIN {
            count(count::DGRAM_EAGAIN, 1);
            super::epoll::drained(fd);
        }
        match answer.errno() {
            0 => {
                let e = &answer.entry;
                let from = if v6 {
                    let mut ip = [0u8; 16];
                    ip.copy_from_slice(&e.payload[..16]);
                    Addr::v6(ip, u16::from_be_bytes([e.payload[16], e.payload[17]]))
                } else {
                    Addr::v4(e.src_ip, e.src_port)
                };
                let got = answer.bytes();
                let copied = bufs.scatter(0, got);
                let truncated = copied < got.len();
                let mut name_len = 0u32;
                match name {
                    Some(Name::Pointer(addr, lenp)) if addr != 0 => {
                        let ret = put_addr(from, addr, lenp);
                        if ret != 0 {
                            return Err(ret);
                        }
                    }
                    Some(Name::Message(addr, room)) if addr != 0 => {
                        let (bytes, len) = from.to_bytes();
                        let copy = (room as usize).min(len);
                        // SAFETY: the caller's msg_name of `room` bytes.
                        unsafe {
                            core::ptr::copy_nonoverlapping(bytes.as_ptr(), addr as *mut u8, copy)
                        };
                        name_len = len as u32;
                    }
                    _ => {}
                }
                let n = if flags & rules::MSG_TRUNC != 0 {
                    got.len()
                } else {
                    copied
                };
                return Ok((n as i64, name_len, truncated));
            }
            e if e == -rules::EAGAIN && !nonblocking(s, flags) => {}
            e => return Err(e),
        }
        drop(answer);
        count(count::WAITS, 1);
        if let Err(errno) = waiter.wait() {
            return Err(interrupted(errno, 0));
        }
    }
}

fn read_msg(msg: u64) -> Result<MsgHdr, i64> {
    if msg == 0 {
        return Err(-rules::EFAULT);
    }
    // SAFETY: the caller's msghdr (a fault is the caller's).
    Ok(unsafe { (msg as *const MsgHdr).read_unaligned() })
}

fn recvmsg(s: &Sock, fd: u64, msg: u64, flags: u64) -> i64 {
    let flags = match rules::recv_flags(flags) {
        Ok(flags) => flags,
        Err(errno) => return errno,
    };
    let hdr = match read_msg(msg) {
        Ok(hdr) => hdr,
        Err(errno) => return errno,
    };
    let bufs = match Bufs::vector(hdr.iov, hdr.iovlen) {
        Ok(bufs) => bufs,
        Err(errno) => return errno,
    };
    let name = Name::Message(hdr.name, hdr.namelen);
    match recv_full(s, fd, bufs, flags, Some(name)) {
        Ok((n, name_len, truncated)) => {
            let mut out = hdr;
            out.namelen = name_len;
            out.controllen = 0;
            out.flags = if truncated {
                rules::MSG_TRUNC as i32
            } else {
                0
            };
            // SAFETY: as in `read_msg`.
            unsafe { (msg as *mut MsgHdr).write_unaligned(out) };
            n
        }
        Err(errno) => errno,
    }
}

fn recvmmsg(s: &Sock, fd: u64, vec: u64, vlen: u64, flags: u64) -> i64 {
    let vlen = (vlen as u32 as u64).min(UIO_MAXIOV);
    if vlen == 0 {
        return 0;
    }
    if vec == 0 {
        return -rules::EFAULT;
    }
    let mut flags = flags as u32 as u64 & !rules::MSG_WAITFORONE;
    let mut count = 0u64;
    while count < vlen {
        let msg = vec + 64 * count;
        let ret = recvmsg(s, fd, msg, flags);
        if ret < 0 {
            return if count != 0 { count as i64 } else { ret };
        }
        // SAFETY: the caller's mmsghdr (msg_len after the msghdr).
        unsafe { ((msg + 56) as *mut u32).write_unaligned(ret as u32) };
        count += 1;
        // Only the first waits.
        flags |= rules::MSG_DONTWAIT;
    }
    count as i64
}

/// A send of `bufs`: the bytes taken.
fn send(s: &Sock, fd: u64, bufs: Bufs, flags: u64, dest: Option<Addr>) -> i64 {
    let flags = flags as u32 as u64;
    let len = bufs.total();
    if s.kind.load(Ordering::Relaxed) & DGRAM != 0 {
        return send_datagram(s, bufs, len, dest);
    }
    let mut waiter = Waiter::new(fd as i32, POLLOUT, true);
    loop {
        match settle(s) {
            Ok(true) => break,
            Ok(false) if s.phase.load(Ordering::Acquire) == CONNECTING => {
                if nonblocking(s, flags) {
                    return -rules::EAGAIN;
                }
                if let Err(errno) = waiter.wait() {
                    return interrupted(errno, 0);
                }
            }
            Ok(false) if s.phase.load(Ordering::Acquire) == FAILED => return -rules::EPIPE,
            Ok(false) => return -rules::ENOTCONN,
            Err(errno) => return errno,
        }
    }
    if s.flags.load(Ordering::Acquire) & SHUT_WR != 0 {
        return -rules::EPIPE;
    }
    if len == 0 {
        return 0;
    }
    let mut done = 0u64;
    loop {
        let mut req = request(Op::TcpSend);
        req.sock_id = s.sock.load(Ordering::Acquire);
        let mut n = 0usize;
        let mut fill = |out: &mut [u8]| {
            n = bufs.gather(done, out);
            n
        };
        count(count::SEND, 1);
        let answer = match rpc(&req, Some(&mut fill), 0) {
            Ok(answer) => answer,
            Err(errno) => return if done != 0 { done as i64 } else { errno },
        };
        match answer.errno() {
            0 => {
                let taken = u64::from(answer.entry.payload_len).min(n as u64);
                count(count::SEND_BYTES, taken);
                done += taken;
                if done >= len {
                    return done as i64;
                }
                if taken != 0 {
                    continue;
                }
                super::epoll::full(fd);
                if nonblocking(s, flags) {
                    return if done != 0 {
                        done as i64
                    } else {
                        -rules::EAGAIN
                    };
                }
            }
            e if e == -rules::EAGAIN => {
                count(count::SEND_EAGAIN, 1);
                super::epoll::full(fd);
                if nonblocking(s, flags) {
                    return if done != 0 { done as i64 } else { e };
                }
            }
            e => {
                count(count::SEND_ERROR, 1);
                count(count::LAST_ERRNO, e.unsigned_abs());
                return if done != 0 { done as i64 } else { e };
            }
        }
        drop(answer);
        count(count::WAITS, 1);
        if let Err(errno) = waiter.wait() {
            return interrupted(errno, done);
        }
    }
}

fn send_datagram(s: &Sock, bufs: Bufs, len: u64, dest: Option<Addr>) -> i64 {
    let v6 = s.kind.load(Ordering::Relaxed) & V6 != 0;
    let dest = match dest {
        Some(dest) if dest.v6 != v6 => return -rules::EAFNOSUPPORT,
        Some(dest) => dest,
        None if s.flags.load(Ordering::Acquire) & PEER != 0 => match load_addr(&s.peer) {
            Some(peer) => peer,
            None => return -rules::EDESTADDRREQ,
        },
        None => return -rules::EDESTADDRREQ,
    };
    if len > wire::NETWORK_BULK_BYTES_V1 as u64 {
        return -EMSGSIZE;
    }
    let mut req = request(if v6 { Op::Send6 } else { Op::Send });
    if v6 {
        req.payload[..16].copy_from_slice(&dest.ip);
        req.payload[16..18].copy_from_slice(&dest.port.to_be_bytes());
        req.payload_len = 18;
    } else {
        req.dst_ip = dest.ip4();
        req.dst_port = dest.port;
    }
    // A send of a never-bound socket binds it (NetworkOS issues the socket).
    let unbound = s.sock.load(Ordering::Acquire) == 0;
    let _setup = unbound.then(|| Setup::of(s));
    req.sock_id = s.sock.load(Ordering::Acquire);
    let unbound = req.sock_id == 0;
    let mut fill = |out: &mut [u8]| bufs.gather(0, out);
    let fill: Fill<'_> = if len != 0 { Some(&mut fill) } else { None };
    count(count::DGRAM_SEND, 1);
    let answer = match rpc(&req, fill, 0) {
        Ok(answer) => answer,
        Err(errno) => return errno,
    };
    if answer.errno() != 0 {
        return answer.errno();
    }
    let (sock, port) = (answer.entry.sock_id, answer.entry.local_port);
    drop(answer);
    if unbound && sock != 0 {
        if let Err(errno) = attach(s, sock) {
            return errno;
        }
        store_addr(
            &s.local,
            Addr {
                port,
                ..Addr::any(v6)
            },
        );
        s.phase.store(BOUND, Ordering::Release);
    }
    len as i64
}

fn sendmsg(s: &Sock, fd: u64, msg: u64, flags: u64) -> i64 {
    let flags = match rules::send_flags(flags) {
        Ok(flags) => flags,
        Err(errno) => return errno,
    };
    let hdr = match read_msg(msg) {
        Ok(hdr) => hdr,
        Err(errno) => return errno,
    };
    let bufs = match Bufs::vector(hdr.iov, hdr.iovlen) {
        Ok(bufs) => bufs,
        Err(errno) => return errno,
    };
    let dest = if hdr.name != 0 && hdr.namelen != 0 {
        match get_addr(hdr.name, u64::from(hdr.namelen)) {
            Ok(addr) => addr,
            Err(errno) => return errno,
        }
    } else {
        None
    };
    send(s, fd, bufs, flags, dest)
}

fn sendmmsg(s: &Sock, fd: u64, vec: u64, vlen: u64, flags: u64) -> i64 {
    let vlen = (vlen as u32 as u64).min(UIO_MAXIOV);
    if vlen == 0 {
        return 0;
    }
    if vec == 0 {
        return -rules::EFAULT;
    }
    let mut count = 0u64;
    while count < vlen {
        let msg = vec + 64 * count;
        let ret = sendmsg(s, fd, msg, flags);
        if ret < 0 {
            return if count != 0 { count as i64 } else { ret };
        }
        // SAFETY: the caller's mmsghdr (msg_len after the msghdr).
        unsafe { ((msg + 56) as *mut u32).write_unaligned(ret as u32) };
        count += 1;
    }
    count as i64
}

const _: () = assert!(MAX_SOCKS < u16::MAX as usize);
const _: () = assert!(core::mem::size_of::<MsgHdr>() == 56);
