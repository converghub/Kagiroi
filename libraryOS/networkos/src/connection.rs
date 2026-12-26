//! Stage B4-1: NetSock requests over the Kernel's network connections
//! (`abi::compat_connection`, kind Network).
//!
//! A Linux thread group opens its own connection to NetworkOS; the Kernel
//! admits it with the authority its INET bridge checks and stamps it. This
//! side keeps one client state (`NetSockState`) per connection, named only by
//! what the Kernel reports with each admitted ring: the group's leader, the
//! slot that authenticated it and that slot's net namespace. Nothing in the
//! connection's pages names the peer. A request is one NetSock RPC in the
//! rung slot's window: it is copied once into this server's memory and
//! checked before any use, served with that connection's state and answered
//! (data, result, sequence) before the Kernel is told (`SERVICE_OP_WAKE_V1`),
//! so no ringing thread waits for the Kernel's deadline. A request this side
//! does not serve is refused. An ended connection's state is dropped. The v1
//! slots and their `client_pid` handoff (native clients) are not touched.
//!
//! Stage B4-1 serves the control requests. Stage B4-2 adds the datagram
//! sockets of the connection's own state, answered as the v1 slots without a
//! NIC answer them (`ipc_only::serve_datagram`): each socket made for the
//! connection is issued to the Kernel before the answer names it, so its
//! group may bind it to a descriptor; a loopback datagram rings the
//! receiving socket; a closed socket is retired. Every answer is immediate:
//! the group waits for a socket on its descriptor, not in a ring. Other
//! socket calls keep the Kernel's INET path until the libOS takes them.
//!
//! Stage B4-2b takes the datagrams out of the NIC and back: a send to an
//! external address goes out through the server's NIC (`Uplink`), and a
//! datagram from the NIC that no v1 slot takes reaches the connection whose
//! socket holds its port (`deliver_from_nic`, the root namespace only, as
//! for the v1 slots) and rings that socket. Ports are one space: a
//! connection's socket never takes a port another connection or a NIC
//! client holds (`Uplink::taken`).
//!
//! Stage B4-2d's diagnostic libOS reports its INET observation on its
//! connection (`inet_observation`): answered, then printed after the wake.
//!
//! Stage B4-2d: the libOS serves the Linux INET calls of its process over the
//! connection, and each socket's descriptor is its bell. Every socket of a
//! connection (datagram, TCP, loopback stream) publishes its readiness as
//! Linux poll reports it with a ring of its bell (`SOCKET_LEVELS_V1`)
//! whenever the readiness or the state behind it changes (`sweep`): after a
//! request is served, a datagram is delivered or the NIC moved a stream, so
//! poll, epoll and select of the descriptor are the Kernel's, from these
//! levels.
//!
//! Stage B4 (passed sockets): a socket lives while a descriptor table holds
//! its bell, not while the connection that made it lives. The Kernel tells
//! this side when no table holds a socket any more (`EVENT_SOCKET_RELEASED_V1`)
//! and only then is it closed; the libOS sends no close of its own (a fork
//! child, an exec'd image or a receiver may hold it still). A group that
//! holds a socket it did not make adopts it (`NETWORK_OP_ADOPT_V1`): the
//! Kernel admits that ring only for a descriptor of the group's own table
//! that holds the socket's bell and records which socket it is; this side
//! decides (the same net namespace and the same authority as the
//! connection that made it) and names it on the adopting connection: a
//! stream by its own id (stream ids are this server's, one space), a
//! datagram socket by an alias, whose requests are served with the making
//! connection's state. A connection's requests reach only what it made or
//! adopted. The facts of the socket (`SocketFactsV1`) let the libOS rebuild
//! its Linux view of it.
use abi::compat_connection as wire;
use abi::net::{NET_SOCK_MAX_PAYLOAD, NetSockOpcode, NetSockRpcEntry, SocketFactsV1};
use alloc::boxed::Box;
use alloc::string::String;
use alloc::vec::Vec;
use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use kagiroi_compat_rt::net_socket::NetSockRpcMsg;

use crate::net::NetNamespacePolicy;
use crate::net::socket::NetSockState;

/// What a connection's datagrams need of the rest of the server.
pub(crate) trait Uplink {
    /// Whether a client other than the connection holds local `port`
    /// (or the server keeps it for itself).
    fn taken(&self, port: u16, ipv6: bool) -> bool;
    /// A datagram out of the NIC: zero, or the negative errno.
    fn send4(&mut self, src_port: u16, dst_ip: [u8; 4], dst_port: u16, payload: &[u8]) -> i32;
    /// The same for IPv6.
    fn send6(&mut self, src_port: u16, dst_ip: [u8; 16], dst_port: u16, payload: &[u8]) -> i32;
}

/// The server a connection's requests are answered by.
pub(crate) trait Server: Uplink {
    /// A control request (`control_request`) of `peer`, or `None`.
    fn control(
        &mut self,
        state: &mut NetSockState,
        peer: Peer,
        req: &NetSockRpcMsg,
    ) -> Option<NetSockRpcMsg>;
    /// A TCP request (`tcp_request`) of connection `id`, whose peer is in
    /// net namespace `namespace` (stage B4-2c), with its bulk bytes; `None`
    /// refuses it. A socket the answer names is issued to the Kernel first,
    /// and a socket that ends is retired. `requester` asked: `id` itself, or
    /// a connection that adopted the socket the request names (stage B4),
    /// which an accepted stream is made for.
    fn tcp(
        &mut self,
        id: u64,
        namespace: u32,
        requester: u64,
        req: &NetSockRpcMsg,
        bulk: &mut Bulk<'_>,
        kernel: &mut dyn Kernel,
    ) -> Option<NetSockRpcMsg>;
    /// No table holds TCP or loopback socket `sock` of connection `id` any
    /// more (stage B4): it closes as a Linux close of its last descriptor
    /// closes it.
    fn release(&mut self, _id: u64, _namespace: u32, _sock: u32) {}
    /// TCP or loopback socket `sock` of connection `id` as an adoption
    /// reports it (stage B4).
    fn facts(&self, _id: u64, _namespace: u32, _sock: u32) -> Option<SocketFactsV1> {
        None
    }
    /// Connection `id` (of net namespace `namespace`) ended: its TCP and
    /// loopback sockets close.
    fn ended(&mut self, id: u64, namespace: u32);
    /// Each TCP and loopback socket of connection `id` with its readiness
    /// (`wire::LEVEL_*_V1`) and a word that changes with its state.
    fn sockets(&self, id: u64, namespace: u32, each: &mut dyn FnMut(u32, u32, u64));
    /// Diagnostic: each TCP socket of connection `id`, appended to `out`.
    fn detail(&self, id: u64, out: &mut String);
}

/// A diagnostic image (feature `inet-summary`) prints every connection's
/// sockets and its client's counts (`wire::WORD_CLIENT_COUNTS_V1`) now and
/// then (stage B4-2d). role=diagnostic_fallback.
pub(crate) const SUMMARY: bool = cfg!(feature = "inet-summary");

/// Diagnostic: whether a step holds the connections, and their counters.
pub(crate) fn state() -> (bool, Counters) {
    let held = HELD.load(Ordering::Relaxed);
    let counters = with(|connections| connections.counters).unwrap_or_default();
    (held, counters)
}

/// The diagnostic summary lines (`SUMMARY`).
pub(crate) fn summary(server: &impl Server) -> Vec<String> {
    with(|connections| connections.summary(server)).unwrap_or_default()
}

/// The bulk bytes of one RPC (`wire::NETWORK_BULK_OFFSET_V1`, stage B4-2c).
pub(crate) struct Bulk<'a> {
    /// The request's bulk bytes, copied into this server's memory.
    pub(crate) input: &'a [u8],
    /// The bytes the answer may carry (the request's bulk length).
    pub(crate) room: usize,
    /// The answer's bulk bytes, at most `room` (empty: a plain answer).
    pub(crate) output: &'a mut Vec<u8>,
}

/// The TCP requests a connection serves through its server (stage B4-2c).
pub(crate) fn tcp_request(req: &NetSockRpcMsg) -> bool {
    matches!(
        NetSockOpcode::from_raw(req.opcode),
        Some(
            NetSockOpcode::TcpOpen
                | NetSockOpcode::TcpOpen6
                | NetSockOpcode::TcpLocalBind
                | NetSockOpcode::TcpLocalListen
                | NetSockOpcode::TcpLocalAccept
                | NetSockOpcode::TcpSend
                | NetSockOpcode::TcpRecv
                | NetSockOpcode::TcpRecvWait
                | NetSockOpcode::TcpPeek
                | NetSockOpcode::TcpPeekWait
                | NetSockOpcode::TcpShutdown
                | NetSockOpcode::TcpClose
        )
    )
}

/// Where a datagram from the NIC came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Source {
    V4([u8; 4], u16),
    V6([u8; 16], u16),
}

/// What a connection's requests need of the Kernel.
pub(crate) trait Kernel {
    /// `SERVICE_OP_ISSUE_SOCKET_V1`: zero, or the negative errno.
    fn issue(&mut self, connection: u64, sock: u32) -> i64;
    /// `SERVICE_OP_RING_SOCKET_V1` with the socket's readiness `levels`.
    fn ring(&mut self, connection: u64, sock: u32, levels: u32);
    /// `SERVICE_OP_RETIRE_SOCKET_V1`.
    fn retire(&mut self, connection: u64, sock: u32);
    /// `SERVICE_OP_WAKE_V1`: the ring on `slot` is answered.
    fn wake(&mut self, connection: u64, slot: usize);
    /// `SERVICE_OP_ADOPTING_SOCKET_V1`: the adoption the Kernel admitted on
    /// `slot` (stage B4), if one waits for its answer.
    fn adopting(&mut self, connection: u64, slot: usize) -> Option<wire::AdoptingSocketV1>;
    /// `SERVICE_OP_ADOPT_SOCKET_V1` (zero declines): zero, or the negative
    /// errno.
    fn adopt(&mut self, connection: u64, slot: usize, sock: u32) -> i64;
}

/// A connection's requests through another's state: the Kernel calls they
/// make, and the sockets they retire (whose adopted names go too).
struct Retiring<'a, K: Kernel> {
    kernel: &'a mut K,
    retired: Vec<(u64, u32)>,
}

impl<K: Kernel> Kernel for Retiring<'_, K> {
    fn issue(&mut self, connection: u64, sock: u32) -> i64 {
        self.kernel.issue(connection, sock)
    }
    fn ring(&mut self, connection: u64, sock: u32, levels: u32) {
        self.kernel.ring(connection, sock, levels)
    }
    fn retire(&mut self, connection: u64, sock: u32) {
        if self.retired.try_reserve(1).is_ok() {
            self.retired.push((connection, sock));
        }
        self.kernel.retire(connection, sock)
    }
    fn wake(&mut self, connection: u64, slot: usize) {
        self.kernel.wake(connection, slot)
    }
    fn adopting(&mut self, connection: u64, slot: usize) -> Option<wire::AdoptingSocketV1> {
        self.kernel.adopting(connection, slot)
    }
    fn adopt(&mut self, connection: u64, slot: usize, sock: u32) -> i64 {
        self.kernel.adopt(connection, slot, sock)
    }
}

/// Whether `sock` names a datagram socket of a connection's own state (its
/// ids are the state's slots); stream ids are this server's, one space.
pub(crate) fn datagram_socket(sock: u32) -> bool {
    sock != 0 && sock as usize <= abi::net::NET_SOCK_STATE_MAX_SOCKETS
}

/// Names of adopted datagram sockets on the adopting connection (stage B4):
/// apart from every id a connection makes.
const ALIAS_BASE: u32 = 0x8000_0000;

/// A socket that connection `home` made, named `sock` on the adopting
/// connection `connection` (stage B4).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Alias {
    connection: u64,
    sock: u32,
    home: u64,
    home_sock: u32,
}

/// The Kernel's service calls of NetworkOS.
pub(crate) struct Syscalls;

fn service(op: u64, a: usize, b: usize) -> i64 {
    service3(op, a, b, 0)
}

fn service3(op: u64, a: usize, b: usize, c: usize) -> i64 {
    // SAFETY: a Kagiroi native call with plain integer arguments.
    unsafe {
        kagiroi_rt::sys::raw_syscall6(kagiroi_rt::sys::Syscall6Args::new(
            abi::syscall::SYS_EXO_COMPAT_CONNECTION_SERVICE_V1,
            op as usize,
            a,
            b,
            c,
            0,
            0,
        )) as i64
    }
}

impl Kernel for Syscalls {
    fn issue(&mut self, connection: u64, sock: u32) -> i64 {
        service(
            wire::SERVICE_OP_ISSUE_SOCKET_V1,
            connection as usize,
            sock as usize,
        )
    }
    fn ring(&mut self, connection: u64, sock: u32, levels: u32) {
        service3(
            wire::SERVICE_OP_RING_SOCKET_V1,
            connection as usize,
            sock as usize,
            (wire::SOCKET_LEVELS_V1 | u64::from(levels & wire::LEVELS_V1)) as usize,
        );
    }
    fn retire(&mut self, connection: u64, sock: u32) {
        service(
            wire::SERVICE_OP_RETIRE_SOCKET_V1,
            connection as usize,
            sock as usize,
        );
    }
    fn wake(&mut self, connection: u64, slot: usize) {
        service(wire::SERVICE_OP_WAKE_V1, connection as usize, slot);
    }
    fn adopting(&mut self, connection: u64, slot: usize) -> Option<wire::AdoptingSocketV1> {
        let mut info = wire::AdoptingSocketV1::default();
        // SAFETY: a Kagiroi native call; the Kernel writes the record.
        let rc = unsafe {
            kagiroi_rt::sys::raw_syscall6(kagiroi_rt::sys::Syscall6Args::new(
                abi::syscall::SYS_EXO_COMPAT_CONNECTION_SERVICE_V1,
                wire::SERVICE_OP_ADOPTING_SOCKET_V1 as usize,
                connection as usize,
                slot,
                (&raw mut info) as usize,
                wire::ADOPTING_SOCKET_BYTES_V1,
                0,
            )) as i64
        };
        (rc == 0).then_some(info)
    }
    fn adopt(&mut self, connection: u64, slot: usize, sock: u32) -> i64 {
        service3(
            wire::SERVICE_OP_ADOPT_SOCKET_V1,
            connection as usize,
            slot,
            sock as usize,
        )
    }
}

/// The datagram requests a connection serves from its own state (stage B4-2).
pub(crate) fn datagram_request(req: &NetSockRpcMsg) -> bool {
    matches!(
        NetSockOpcode::from_raw(req.opcode),
        Some(
            NetSockOpcode::Bind
                | NetSockOpcode::Bind6
                | NetSockOpcode::Send
                | NetSockOpcode::Send6
                | NetSockOpcode::Recv
                | NetSockOpcode::Recv6
                | NetSockOpcode::RecvAvailable
                | NetSockOpcode::Close
        )
    )
}

/// A datagram request of `connection`, answered from its own state; the
/// Kernel learns each socket made for it before the answer names it and each
/// close. A loopback delivery is published with the connection's sweep.
fn datagram(
    state: &mut NetSockState,
    req: &NetSockRpcMsg,
    connection: u64,
    kernel: &mut impl Kernel,
    uplink: &mut impl Uplink,
    bulk: &mut Bulk<'_>,
) -> NetSockRpcMsg {
    let (mut resp, _receiver) = crate::ipc_only::serve_datagram(state, req, uplink, bulk);
    let made = match NetSockOpcode::from_raw(req.opcode) {
        Some(NetSockOpcode::Bind | NetSockOpcode::Bind6) => resp.errno == 0,
        // A send of a never-bound socket binds it implicitly.
        Some(NetSockOpcode::Send | NetSockOpcode::Send6) => {
            resp.errno == 0 && req.sock_id == 0 && resp.sock_id != 0
        }
        Some(NetSockOpcode::Close) if resp.errno == 0 => {
            kernel.retire(connection, req.sock_id);
            false
        }
        _ => false,
    };
    if made {
        let issued = kernel.issue(connection, resp.sock_id);
        if issued != 0 {
            // Never named to a group that could not bind it.
            let _ = state.release_socket(resp.sock_id);
            resp.errno = issued as i32;
            resp.sock_id = 0;
        }
    }
    resp
}

/// Events read from the Kernel per poll.
pub(crate) const EVENTS: usize = 16;

/// The peer as the Kernel stamped it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Peer {
    pub(crate) leader: u32,
    pub(crate) slot_kind: u32,
    pub(crate) net_namespace: u32,
}

impl Peer {
    fn of(event: &wire::NetworkEventV1) -> Self {
        Self {
            leader: event.leader,
            slot_kind: event.slot_kind,
            net_namespace: event.net_namespace,
        }
    }
}

struct Connection {
    id: u64,
    window: usize,
    peer: Peer,
    last_seq: [u64; wire::RING_SLOTS_V1],
    state: Box<NetSockState>,
    /// Each socket's readiness and state word as last published (stage B4-2d),
    /// and whether the sweep in progress met it.
    published: Vec<(u32, u32, u64, bool)>,
}

impl Connection {
    /// Publish the readiness of each socket of this connection whose levels
    /// or state changed since its last ring. Returns whether one rang.
    fn publish(&mut self, server: &impl Server, kernel: &mut impl Kernel) -> bool {
        // No allocation per sweep: the records are marked, updated in place
        // and the unmarked ones dropped. A record that cannot be kept (no
        // memory) is rung every sweep instead.
        for record in &mut self.published {
            record.3 = false;
        }
        let id = self.id;
        let published = &mut self.published;
        let mut rang = false;
        let mut visit = |sock: u32, levels: u32, signature: u64| match published
            .iter_mut()
            .find(|record| record.0 == sock)
        {
            Some(record) => {
                record.3 = true;
                if (record.1, record.2) != (levels, signature) {
                    (record.1, record.2) = (levels, signature);
                    kernel.ring(id, sock, levels);
                    rang = true;
                }
            }
            None => {
                if published.try_reserve(1).is_ok() {
                    published.push((sock, levels, signature, true));
                }
                kernel.ring(id, sock, levels);
                rang = true;
            }
        };
        self.state.connection_sockets(|sock, readable, signature| {
            let levels = wire::LEVEL_OUT_V1 | if readable { wire::LEVEL_IN_V1 } else { 0 };
            visit(sock, levels, signature);
        });
        server.sockets(self.id, self.peer.net_namespace, &mut visit);
        self.published.retain(|record| record.3);
        rang
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Counters {
    pub(crate) opened: u64,
    pub(crate) served: u64,
    pub(crate) refused: u64,
    pub(crate) revoked: u64,
    /// Datagrams from the NIC a connection's socket took (stage B4-2b).
    pub(crate) delivered: u64,
    /// Sockets no table holds any more, and adoptions answered (stage B4).
    pub(crate) released: u64,
    pub(crate) adopted: u64,
}

/// Publish the readiness of every connection's sockets (stage B4-2d).
/// Returns whether a socket rang.
pub(crate) fn sweep(server: &impl Server) -> bool {
    with(|connections| connections.sweep(server, &mut Syscalls)).unwrap_or(false)
}

pub(crate) struct Connections {
    connections: Vec<Connection>,
    /// Adopted sockets named on connections that did not make them.
    aliases: Vec<Alias>,
    next_alias: u32,
    pub(crate) counters: Counters,
    /// A request's bulk bytes and an answer's, reused (stage B4-2c).
    bulk_in: Vec<u8>,
    bulk_out: Vec<u8>,
}

/// The server as one connection's datagrams see it: the ports the other
/// connections hold are taken too.
struct Around<'a, S> {
    server: &'a mut S,
    others: [&'a [Connection]; 2],
}

impl<S: Server> Uplink for Around<'_, S> {
    fn taken(&self, port: u16, ipv6: bool) -> bool {
        self.server.taken(port, ipv6)
            || self
                .others
                .iter()
                .any(|others| Connections::holds(others, port, ipv6))
    }
    fn send4(&mut self, src_port: u16, dst_ip: [u8; 4], dst_port: u16, payload: &[u8]) -> i32 {
        self.server.send4(src_port, dst_ip, dst_port, payload)
    }
    fn send6(&mut self, src_port: u16, dst_ip: [u8; 16], dst_port: u16, payload: &[u8]) -> i32 {
        self.server.send6(src_port, dst_ip, dst_port, payload)
    }
}

struct Shared(UnsafeCell<Connections>);

// SAFETY: only the single NetworkOS loop uses it, through `with`.
unsafe impl Sync for Shared {}

/// The Kernel's network connections, one client state each.
static CONNECTIONS: Shared = Shared(UnsafeCell::new(Connections::new()));
/// Set while a step of the loop holds the connections.
static HELD: AtomicBool = AtomicBool::new(false);

/// The connections for one step of the NetworkOS loop; `None` when a step
/// holds them already (a nested use is refused, never aliased).
pub(crate) fn with<R>(step: impl FnOnce(&mut Connections) -> R) -> Option<R> {
    if HELD.swap(true, Ordering::Acquire) {
        return None;
    }
    // SAFETY: `HELD` admits one holder at a time.
    let result = step(unsafe { &mut *CONNECTIONS.0.get() });
    HELD.store(false, Ordering::Release);
    Some(result)
}

/// A datagram from the NIC no other client took (`Connections::deliver`).
pub(crate) fn deliver_from_nic(port: u16, from: Source, payload: &[u8]) -> bool {
    with(|connections| connections.deliver(port, from, payload, &mut Syscalls)).unwrap_or(false)
}

/// A connection's pages as this server sees them. Every word may change
/// under the server: it is read once and checked before use.
struct Window {
    base: *mut u8,
}

impl Window {
    /// # Safety
    /// `base` maps `wire::RING_BYTES_V1` writable bytes for the call's life.
    unsafe fn at(base: usize) -> Self {
        Self {
            base: base as *mut u8,
        }
    }

    fn slot_word(&self, slot: usize, word: usize) -> &AtomicU64 {
        let index = wire::slot_word_v1(slot, word);
        assert!((index + 1) * 8 <= wire::RING_PAGE_BYTES_V1);
        // SAFETY: an aligned word of the control page (see `at`).
        unsafe { &*(self.base.add(index * 8) as *const AtomicU64) }
    }

    fn word(&self, index: usize) -> &AtomicU64 {
        assert!((index + 1) * 8 <= wire::RING_PAGE_BYTES_V1);
        // SAFETY: an aligned word of the control page (see `at`).
        unsafe { &*(self.base.add(index * 8) as *const AtomicU64) }
    }

    /// (sequence, operation, length) of the slot's request.
    fn request(&self, slot: usize) -> (u64, u64, u64) {
        let seq = self
            .slot_word(slot, wire::SLOT_REQUEST_SEQ_V1)
            .load(Ordering::Acquire);
        let field = |word| self.slot_word(slot, word).load(Ordering::Relaxed);
        (
            seq,
            field(wire::SLOT_REQUEST_OP_V1),
            field(wire::SLOT_REQUEST_LENGTH_V1),
        )
    }

    /// The RPC at the start of the slot's window, copied into this server's
    /// memory first.
    fn rpc(&self, slot: usize) -> NetSockRpcMsg {
        // SAFETY: the slot's window lies inside the pages (see `at`) and
        // holds at least one entry; every bit pattern is a valid entry.
        let entry = unsafe {
            core::ptr::read_unaligned(
                self.base.add(wire::slot_data_offset_v1(slot)) as *const NetSockRpcEntry
            )
        };
        NetSockRpcMsg {
            opcode: entry.opcode,
            errno: entry.errno,
            req_id: entry.req_id,
            trace_id: entry.trace_id(),
            sock_id: entry.sock_id,
            local_port: entry.local_port,
            src_ip: entry.src_ip,
            dst_ip: entry.dst_ip,
            src_port: entry.src_port,
            dst_port: entry.dst_port,
            payload_len: entry.payload_len.min(NET_SOCK_MAX_PAYLOAD as u16),
            payload: entry.payload,
        }
    }

    /// The request's `n` bulk bytes (`n` within the slot's bulk area),
    /// copied into this server's memory.
    fn bulk_into(&self, slot: usize, n: usize, into: &mut Vec<u8>) -> bool {
        into.clear();
        if n > wire::NETWORK_BULK_BYTES_V1 || into.try_reserve_exact(n).is_err() {
            return false;
        }
        // SAFETY: the bulk area lies inside the slot's window (see `at`);
        // every byte value is valid, and a byte the client changes meanwhile
        // changes only its own request.
        let bytes = unsafe {
            core::slice::from_raw_parts(
                self.base
                    .add(wire::slot_data_offset_v1(slot) + wire::NETWORK_BULK_OFFSET_V1),
                n,
            )
        };
        into.extend_from_slice(bytes);
        true
    }

    /// Publish an answer: the RPC first (and its bulk bytes, at most the
    /// slot's bulk area), then the result, then the sequence.
    fn respond(&self, slot: usize, seq: u64, answer: Option<(&NetSockRpcMsg, &[u8])>) {
        let result = match answer {
            Some((msg, bulk)) => {
                let mut entry = NetSockRpcEntry::zeroed();
                entry.opcode = msg.opcode;
                entry.errno = msg.errno;
                entry.req_id = msg.req_id;
                entry.set_trace_id(msg.trace_id);
                entry.sock_id = msg.sock_id;
                entry.local_port = msg.local_port;
                entry.src_ip = msg.src_ip;
                entry.dst_ip = msg.dst_ip;
                entry.src_port = msg.src_port;
                entry.dst_port = msg.dst_port;
                // A TCP send's answer counts the bytes taken (up to the bulk
                // area); any other answer's length is of its inline payload.
                entry.payload_len = if msg.opcode == NetSockOpcode::TcpSend as u32 {
                    msg.payload_len
                } else {
                    msg.payload_len.min(NET_SOCK_MAX_PAYLOAD as u16)
                };
                entry.payload = msg.payload;
                // SAFETY: as in `rpc`.
                unsafe {
                    core::ptr::write_unaligned(
                        self.base.add(wire::slot_data_offset_v1(slot)) as *mut NetSockRpcEntry,
                        entry,
                    );
                }
                self.word(wire::WORD_SERVED_V1)
                    .fetch_add(1, Ordering::Relaxed);
                let bulk = &bulk[..bulk.len().min(wire::NETWORK_BULK_BYTES_V1)];
                if bulk.is_empty() {
                    wire::NETWORK_RPC_BYTES_V1 as i64
                } else {
                    // SAFETY: as in `bulk_into`.
                    unsafe {
                        core::ptr::copy_nonoverlapping(
                            bulk.as_ptr(),
                            self.base.add(
                                wire::slot_data_offset_v1(slot) + wire::NETWORK_BULK_OFFSET_V1,
                            ),
                            bulk.len(),
                        );
                    }
                    (wire::NETWORK_BULK_OFFSET_V1 + bulk.len()) as i64
                }
            }
            None => {
                self.word(wire::WORD_REFUSED_V1)
                    .fetch_add(1, Ordering::Relaxed);
                wire::RESULT_REFUSED_V1
            }
        };
        self.slot_word(slot, wire::SLOT_RESPONSE_RESULT_V1)
            .store(result as u64, Ordering::Relaxed);
        self.slot_word(slot, wire::SLOT_RESPONSE_SEQ_V1)
            .store(seq, Ordering::Release);
    }

    fn mark(&self) {
        self.word(wire::WORD_MAGIC_V1)
            .store(wire::RING_MAGIC_V1, Ordering::Release);
    }
}

/// The control requests stage B4-1 serves on a connection.
pub(crate) fn control_request(req: &NetSockRpcMsg) -> bool {
    matches!(
        NetSockOpcode::from_raw(req.opcode),
        Some(
            NetSockOpcode::NetCfgGet | NetSockOpcode::NetCfgGetV2 | NetSockOpcode::DiagQueueHealth
        )
    )
}

/// Whether `req` may be served for the ring `event` reports: any request of
/// an unfiltered caller; for a filtered one (F1, stage B4-3) only one whose
/// opcode stands in for the Linux call its ticket judged, on the socket the
/// Kernel named for that call's descriptor (zero: one to be made). An
/// adoption names its socket by the descriptor, which the Kernel checked.
fn stands_for(event: &wire::NetworkEventV1, req: &NetSockRpcMsg) -> bool {
    event.judged_call == 0
        || (wire::network_linux_calls_v1(req.opcode).contains(&event.judged_call)
            && (req.opcode == abi::net::NET_SOCK_OPCODE_ADOPT_V1
                || req.sock_id == event.judged_socket))
}

/// Whether a request closes the socket it names.
fn closes(req: &NetSockRpcMsg) -> bool {
    matches!(
        NetSockOpcode::from_raw(req.opcode),
        Some(NetSockOpcode::Close | NetSockOpcode::TcpClose)
    )
}

/// The facts of a datagram socket bound to `port` (zero: not bound).
fn datagram_facts(port: u16, ipv6: bool) -> SocketFactsV1 {
    use abi::net::{
        SOCKET_FACT_DGRAM_V1, SOCKET_FACT_LOCAL_SET_V1, SOCKET_FACT_V6_V1, SOCKET_PHASE_BOUND_V1,
    };
    let bound = port != 0;
    SocketFactsV1 {
        kind: SOCKET_FACT_DGRAM_V1
            | if ipv6 { SOCKET_FACT_V6_V1 } else { 0 }
            | if bound { SOCKET_FACT_LOCAL_SET_V1 } else { 0 },
        phase: if bound { SOCKET_PHASE_BOUND_V1 } else { 0 },
        local_port: port,
        ..SocketFactsV1::default()
    }
}

/// The answer that echoes a request's identity.
pub(crate) fn answer_to(req: &NetSockRpcMsg) -> NetSockRpcMsg {
    NetSockRpcMsg {
        opcode: req.opcode,
        req_id: req.req_id,
        trace_id: req.trace_id,
        sock_id: req.sock_id,
        ..NetSockRpcMsg::default()
    }
}

/// Put a plain `repr(C)` value into an answer's payload.
pub(crate) fn put<T: Copy>(resp: &mut NetSockRpcMsg, value: &T) {
    let size = core::mem::size_of::<T>();
    if size > NET_SOCK_MAX_PAYLOAD {
        resp.errno = -(abi::errno::EINVAL as i32);
        return;
    }
    // SAFETY: `value` is `size` readable bytes of a plain value.
    let bytes = unsafe { core::slice::from_raw_parts((value as *const T).cast::<u8>(), size) };
    resp.payload[..size].copy_from_slice(bytes);
    resp.payload_len = size as u16;
    resp.errno = 0;
}

impl Connections {
    pub(crate) const fn new() -> Self {
        Self {
            connections: Vec::new(),
            aliases: Vec::new(),
            next_alias: ALIAS_BASE,
            counters: Counters {
                opened: 0,
                served: 0,
                refused: 0,
                revoked: 0,
                delivered: 0,
                released: 0,
                adopted: 0,
            },
            bulk_in: Vec::new(),
            bulk_out: Vec::new(),
        }
    }

    pub(crate) fn len(&self) -> usize {
        self.connections.len()
    }

    /// One poll of the Kernel's events: serve each admitted ring with
    /// `server` (a control request it does not answer is refused), forget
    /// ended connections. Returns whether there was an event.
    pub(crate) fn poll(&mut self, server: &mut impl Server) -> bool {
        let mut events = [wire::NetworkEventV1::default(); EVENTS];
        let count = unsafe {
            kagiroi_rt::sys::raw_syscall6(kagiroi_rt::sys::Syscall6Args::new(
                abi::syscall::SYS_EXO_COMPAT_CONNECTION_SERVICE_V1,
                wire::SERVICE_OP_POLL_NETWORK_V1 as usize,
                events.as_mut_ptr() as usize,
                events.len(),
                0,
                0,
                0,
            ))
        };
        let Ok(count) = usize::try_from(count) else {
            return false;
        };
        let events = &events[..count.min(EVENTS)];
        if events.is_empty() {
            return false;
        }
        let before = self.counters;
        self.handle(events, server, &mut Syscalls);
        self.report(before);
        true
    }

    /// A datagram from the NIC for local `port` that no other client took:
    /// queued on the socket of a root-namespace connection that holds the
    /// port, whose bell is then rung. Returns whether one took it.
    pub(crate) fn deliver(
        &mut self,
        port: u16,
        from: Source,
        payload: &[u8],
        kernel: &mut impl Kernel,
    ) -> bool {
        for connection in &mut self.connections {
            if !NetNamespacePolicy::new(connection.state.net_ns).allows_v1_rx_delivery() {
                continue;
            }
            let sock = match from {
                Source::V4(ip, src_port) => connection
                    .state
                    .ingest_udp4_with_sock_id(port, ip, src_port, payload),
                Source::V6(ip, src_port) => connection
                    .state
                    .ingest_udp6_with_sock_id(port, ip, src_port, payload),
            };
            if let Some(sock) = sock {
                // The sweep publishes it with the socket's levels.
                let _ = (kernel, sock);
                self.counters.delivered += 1;
                return true;
            }
        }
        false
    }

    fn summary(&self, server: &impl Server) -> Vec<String> {
        use core::fmt::Write;
        let mut lines = Vec::new();
        for c in &self.connections {
            let mut line = String::new();
            // SAFETY: the Kernel mapped the connection's pages here (see
            // `serve_ring`); the client's words are only printed.
            let window = unsafe { Window::at(c.window) };
            let _ = write!(
                line,
                "[NET][inet_summary] conn={:x} leader={} ns={} served={} refused={} counts=",
                c.id,
                c.peer.leader,
                c.peer.net_namespace,
                window.word(wire::WORD_SERVED_V1).load(Ordering::Relaxed),
                window.word(wire::WORD_REFUSED_V1).load(Ordering::Relaxed),
            );
            for i in 0..28 {
                let v = window
                    .word(wire::WORD_CLIENT_COUNTS_V1 + i)
                    .load(Ordering::Relaxed);
                let _ = write!(line, "{}{}", if i == 0 { "" } else { "," }, v);
            }
            let _ = write!(line, " published=");
            for (sock, levels, _, _) in &c.published {
                let _ = write!(line, "{:x}/{:x},", sock, levels);
            }
            let _ = write!(line, " tcp=");
            server.detail(c.id, &mut line);
            let _ = write!(
                line,
                " role=diagnostic_fallback acceptance_eligible=false release_proof=false"
            );
            lines.push(line);
        }
        lines
    }

    /// Publish the readiness of each connection's sockets that changed.
    pub(crate) fn sweep(&mut self, server: &impl Server, kernel: &mut impl Kernel) -> bool {
        let mut rang = false;
        for connection in &mut self.connections {
            rang |= connection.publish(server, kernel);
        }
        rang
    }

    /// Whether a connection's socket holds local `port`.
    fn holds(connections: &[Connection], port: u16, ipv6: bool) -> bool {
        connections
            .iter()
            .any(|c| c.state.datagram_receiver(port, ipv6).is_some())
    }

    /// Diagnostic: the first outcomes, then every power of two.
    fn report(&self, before: Counters) {
        let c = self.counters;
        let due = |now: u64, then: u64| now != then && (now <= 4 || now.is_power_of_two());
        if due(c.opened, before.opened)
            || due(c.served, before.served)
            || due(c.refused, before.refused)
            || due(c.revoked, before.revoked)
            || due(c.released, before.released)
            || due(c.adopted, before.adopted)
        {
            crate::serial_println!(
                "[NET][connection] connections={} opened={} served={} refused={} revoked={} delivered={} released={} adopted={} aliases={} role=diagnostic_fallback acceptance_eligible=false release_proof=false",
                self.len(),
                c.opened,
                c.served,
                c.refused,
                c.revoked,
                c.delivered,
                c.released,
                c.adopted,
                self.aliases.len()
            );
        }
    }

    /// Handle polled events with the Kernel's service calls.
    pub(crate) fn handle(
        &mut self,
        events: &[wire::NetworkEventV1],
        server: &mut impl Server,
        kernel: &mut impl Kernel,
    ) {
        for event in events {
            match event.kind {
                wire::EVENT_REVOKED_V1 => {
                    let namespace = self
                        .connections
                        .iter()
                        .find(|c| c.id == event.connection)
                        .map_or(event.net_namespace, |c| c.peer.net_namespace);
                    let before = self.connections.len();
                    self.connections.retain(|c| c.id != event.connection);
                    if self.connections.len() != before {
                        self.counters.revoked += 1;
                    }
                    // What it adopted is no longer named; what it made and
                    // no table holds (the Kernel reports its end only then)
                    // closes with it.
                    self.aliases.retain(|alias| {
                        alias.connection != event.connection && alias.home != event.connection
                    });
                    server.ended(event.connection, namespace);
                }
                wire::EVENT_SOCKET_RELEASED_V1 => {
                    if let Ok(sock) = u32::try_from(event.operation) {
                        self.release(event.connection, sock, server, kernel);
                    }
                }
                wire::EVENT_RUNG_V1 => {
                    let Ok(slot) = usize::try_from(event.slot) else {
                        continue;
                    };
                    if slot >= wire::RING_SLOTS_V1 || event.server_window == 0 {
                        continue;
                    }
                    if event.operation == wire::NETWORK_OP_ADOPT_V1 {
                        self.serve_adopt(event, slot, server, kernel);
                        kernel.wake(event.connection, slot);
                        continue;
                    }
                    let line = self.serve_ring(event, slot, server, kernel);
                    kernel.wake(event.connection, slot);
                    if let Some(line) = line {
                        crate::serial::serial_line(&line);
                    }
                }
                _ => {}
            }
        }
    }

    /// Serve one admitted ring; an observation report's line comes back.
    fn serve_ring(
        &mut self,
        event: &wire::NetworkEventV1,
        slot: usize,
        server: &mut impl Server,
        kernel: &mut impl Kernel,
    ) -> Option<String> {
        // SAFETY: the Kernel mapped the connection's pages at this address
        // of this server for as long as it reports no revocation.
        let window = unsafe { Window::at(event.server_window as usize) };
        let (seq, op, length) = window.request(slot);
        let Some(index) = self.learn(event) else {
            self.counters.refused += 1;
            window.respond(slot, seq, None);
            return None;
        };
        let requester = self.connections[index].id;
        let bulk = wire::network_bulk_v1(length);
        let wellformed = op == event.operation
            && op == wire::NETWORK_OP_RPC_V1
            && bulk.is_some()
            && seq != 0
            && seq != self.connections[index].last_seq[slot];
        self.connections[index].last_seq[slot] = seq;
        self.bulk_out.clear();
        let room = bulk.unwrap_or(0);
        let mut line = None;
        let mut kernel = Retiring {
            kernel,
            retired: Vec::new(),
        };
        let answer = if wellformed && window.bulk_into(slot, room, &mut self.bulk_in) {
            let mut req = window.rpc(slot);
            // A socket this connection adopted is served with the state of
            // the connection that made it (stage B4).
            let alias = (req.sock_id != 0)
                .then(|| self.alias(requester, req.sock_id))
                .flatten();
            match alias {
                // A filtered caller's request stands in for the call its
                // ticket judged, on that call's socket, or is refused (F1).
                _ if !stands_for(event, &req) => None,
                Some(alias) if closes(&req) => {
                    // Only the adopting connection's name of it goes.
                    self.aliases.retain(|named| *named != alias);
                    kernel.retire(requester, alias.sock);
                    Some(answer_to(&req))
                }
                Some(alias) => {
                    let home = self.connections.iter().position(|c| c.id == alias.home);
                    req.sock_id = alias.home_sock;
                    let mut answer = home.and_then(|home| {
                        self.dispatch(home, requester, &req, room, server, &mut kernel, &mut line)
                    });
                    if let Some(answer) = answer.as_mut()
                        && answer.sock_id == alias.home_sock
                    {
                        answer.sock_id = alias.sock;
                    }
                    answer
                }
                None => self.dispatch(index, requester, &req, room, server, &mut kernel, &mut line),
            }
        } else {
            None
        };
        if answer.is_some() {
            self.counters.served += 1;
        } else {
            self.counters.refused += 1;
        }
        self.bulk_out.truncate(room);
        window.respond(
            slot,
            seq,
            answer.as_ref().map(|msg| (msg, &self.bulk_out[..])),
        );
        let retired = core::mem::take(&mut kernel.retired);
        self.forget_aliases(&retired, kernel.kernel);
        line
    }

    /// One request of `requester` served with the state of connection
    /// `index` (its own, or the one that made the socket it adopted).
    #[allow(clippy::too_many_arguments)]
    fn dispatch(
        &mut self,
        index: usize,
        requester: u64,
        req: &NetSockRpcMsg,
        room: usize,
        server: &mut impl Server,
        kernel: &mut impl Kernel,
        line: &mut Option<String>,
    ) -> Option<NetSockRpcMsg> {
        let Self {
            connections,
            bulk_in,
            bulk_out,
            ..
        } = self;
        let (before, rest) = connections.split_at_mut(index);
        let (connection, after) = rest.split_first_mut()?;
        let mut bulk = Bulk {
            input: &bulk_in[..],
            room,
            output: bulk_out,
        };
        if bulk.output.try_reserve_exact(room).is_err() {
            None
        } else if crate::inet_observation::is_report(req) {
            let (resp, report) =
                crate::inet_observation::serve(connection.id, connection.peer.leader, req);
            *line = report;
            Some(resp)
        } else if datagram_request(req) {
            let mut uplink = Around {
                server,
                others: [&*before, &*after],
            };
            Some(datagram(
                &mut connection.state,
                req,
                connection.id,
                kernel,
                &mut uplink,
                &mut bulk,
            ))
        } else if control_request(req) {
            server.control(&mut connection.state, connection.peer, req)
        } else if tcp_request(req) {
            server.tcp(
                connection.id,
                connection.peer.net_namespace,
                requester,
                req,
                &mut bulk,
                kernel,
            )
        } else {
            None
        }
    }

    /// The socket connection `requester` adopted as `sock`, if it did.
    fn alias(&self, requester: u64, sock: u32) -> Option<Alias> {
        self.aliases
            .iter()
            .find(|alias| alias.connection == requester && alias.sock == sock)
            .copied()
    }

    /// Sockets that ended (`retired`: connection, socket): their names on
    /// adopting connections go, in the Kernel too.
    fn forget_aliases(&mut self, retired: &[(u64, u32)], kernel: &mut impl Kernel) {
        if retired.is_empty() {
            return;
        }
        self.aliases.retain(|alias| {
            let ended = retired.contains(&(alias.home, alias.home_sock));
            if ended {
                kernel.retire(alias.connection, alias.sock);
            }
            !ended
        });
    }

    /// No table holds socket `sock` of connection `id` any more (stage B4):
    /// it closes as a Linux close of its last descriptor closes it, and its
    /// adopted names go.
    fn release(&mut self, id: u64, sock: u32, server: &mut impl Server, kernel: &mut impl Kernel) {
        self.counters.released += 1;
        self.forget_aliases(&[(id, sock)], kernel);
        let Some(connection) = self.connections.iter_mut().find(|c| c.id == id) else {
            return;
        };
        if datagram_socket(sock) {
            let _ = connection.state.release_socket(sock);
        } else {
            server.release(id, connection.peer.net_namespace, sock);
        }
    }

    /// Answer the adoption the Kernel admitted on `slot` (stage B4): the
    /// socket's id on the adopting connection and its facts, or a refusal.
    fn serve_adopt(
        &mut self,
        event: &wire::NetworkEventV1,
        slot: usize,
        server: &mut impl Server,
        kernel: &mut impl Kernel,
    ) {
        // SAFETY: as in `serve_ring`.
        let window = unsafe { Window::at(event.server_window as usize) };
        let (seq, op, length) = window.request(slot);
        let Some(index) = self.learn(event) else {
            self.counters.refused += 1;
            window.respond(slot, seq, None);
            return;
        };
        let wellformed = op == event.operation
            && length == wire::NETWORK_RPC_BYTES_V1 as u64
            && seq != 0
            && seq != self.connections[index].last_seq[slot];
        self.connections[index].last_seq[slot] = seq;
        if !wellformed {
            self.counters.refused += 1;
            window.respond(slot, seq, None);
            return;
        }
        let req = window.rpc(slot);
        if !stands_for(event, &req) {
            self.counters.refused += 1;
            window.respond(slot, seq, None);
            return;
        }
        let (requester, peer) = (self.connections[index].id, self.connections[index].peer);
        let mut resp = answer_to(&req);
        match self.adopt(requester, peer, slot, server, kernel) {
            Ok((sock, facts)) => {
                self.counters.adopted += 1;
                put(&mut resp, &facts);
                resp.sock_id = sock;
            }
            Err(errno) => {
                resp.errno = errno;
                resp.sock_id = 0;
            }
        }
        self.counters.served += 1;
        window.respond(slot, seq, Some((&resp, &[])));
    }

    /// Decide the adoption pending on `slot` of `requester` (whose stamp is
    /// `peer`): the right is this server's. A group of the net namespace and
    /// the authority of the connection that made the socket may use it.
    fn adopt(
        &mut self,
        requester: u64,
        peer: Peer,
        slot: usize,
        server: &mut impl Server,
        kernel: &mut impl Kernel,
    ) -> core::result::Result<(u32, SocketFactsV1), i32> {
        let errno = |e: isize| -(e as i32);
        let from = kernel
            .adopting(requester, slot)
            .ok_or(errno(abi::errno::ENOENT))?;
        let decline = |kernel: &mut dyn Kernel, e| {
            kernel.adopt(requester, slot, 0);
            Err(errno(e))
        };
        if (from.net_namespace, from.slot_kind) != (peer.net_namespace, peer.slot_kind) {
            return decline(kernel, abi::errno::EPERM);
        }
        let Some(home) = self
            .connections
            .iter_mut()
            .find(|c| c.id == from.connection)
        else {
            return decline(kernel, abi::errno::EBADF);
        };
        let facts = if datagram_socket(from.socket) {
            home.state
                .slot_mut_by_sock_id(from.socket)
                .map(|socket| datagram_facts(socket.local_port, socket.ipv6))
        } else {
            server.facts(home.id, home.peer.net_namespace, from.socket)
        };
        let Some(facts) = facts else {
            return decline(kernel, abi::errno::EBADF);
        };
        let named = self
            .aliases
            .iter()
            .find(|alias| {
                alias.connection == requester
                    && (alias.home, alias.home_sock) == (from.connection, from.socket)
            })
            .map(|alias| alias.sock);
        let sock = if from.connection == requester || !datagram_socket(from.socket) {
            from.socket
        } else if let Some(sock) = named {
            sock
        } else {
            match self.alias_id(requester) {
                Some(sock) => sock,
                None => return decline(kernel, abi::errno::ENOSPC),
            }
        };
        let routed = from.connection == requester || named.is_some();
        if !routed && self.aliases.try_reserve(1).is_err() {
            return decline(kernel, abi::errno::ENOMEM);
        }
        let rc = kernel.adopt(requester, slot, sock);
        if rc != 0 {
            return Err(rc as i32);
        }
        if !routed {
            self.aliases.push(Alias {
                connection: requester,
                sock,
                home: from.connection,
                home_sock: from.socket,
            });
        }
        Ok((sock, facts))
    }

    /// An alias id no socket of `connection` has.
    fn alias_id(&mut self, connection: u64) -> Option<u32> {
        for _ in 0..=wire::MAX_SOCKETS_V1 {
            let sock = self.next_alias;
            self.next_alias = sock.checked_add(1).unwrap_or(ALIAS_BASE);
            if !self
                .aliases
                .iter()
                .any(|alias| alias.connection == connection && alias.sock == sock)
            {
                return Some(sock);
            }
        }
        None
    }

    /// The index of the connection an event names, with a client state of
    /// its own whose identity is the event's stamp. `None` when it cannot be
    /// kept.
    fn learn(&mut self, event: &wire::NetworkEventV1) -> Option<usize> {
        let peer = Peer::of(event);
        let window = event.server_window as usize;
        if let Some(index) = self
            .connections
            .iter()
            .position(|c| c.id == event.connection)
        {
            let connection = &mut self.connections[index];
            if connection.peer != peer || connection.window != window {
                // The Kernel never restamps a connection: start over.
                connection
                    .state
                    .set_client_identity(peer.leader, peer.net_namespace);
                connection.peer = peer;
                connection.window = window;
                connection.last_seq = [0; wire::RING_SLOTS_V1];
            }
            return Some(index);
        }
        self.connections.try_reserve(1).ok()?;
        let mut state = Box::new(NetSockState::new());
        state.use_connection_ports();
        state.set_client_identity(peer.leader, peer.net_namespace);
        // SAFETY: see `serve_ring`.
        unsafe { Window::at(window) }.mark();
        self.connections.push(Connection {
            id: event.connection,
            window,
            peer,
            last_seq: [0; wire::RING_SLOTS_V1],
            state,
            published: Vec::new(),
        });
        self.counters.opened += 1;
        Some(self.connections.len() - 1)
    }

    #[cfg(test)]
    fn state_of(&self, connection: u64) -> Option<(u32, u32)> {
        self.connections
            .iter()
            .find(|c| c.id == connection)
            .map(|c| (c.state.client_pid, c.state.net_ns))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use alloc::vec;

    /// A connection's pages in test memory, aligned as mapped pages are.
    struct Pages(Vec<u64>);

    impl Pages {
        fn new() -> Self {
            Self(vec![0u64; wire::RING_BYTES_V1 / 8])
        }
        fn base(&mut self) -> usize {
            self.0.as_mut_ptr() as usize
        }
        fn word(&mut self, index: usize) -> &mut u64 {
            &mut self.0[index]
        }
        fn ask(&mut self, slot: usize, seq: u64, op: u64, length: u64, req: &NetSockRpcMsg) {
            let mut entry = NetSockRpcEntry::zeroed();
            entry.opcode = req.opcode;
            entry.req_id = req.req_id;
            entry.sock_id = req.sock_id;
            entry.local_port = req.local_port;
            entry.src_ip = req.src_ip;
            entry.src_port = req.src_port;
            entry.dst_ip = req.dst_ip;
            entry.dst_port = req.dst_port;
            entry.payload_len = req.payload_len;
            entry.payload = req.payload;
            let at = self.base() + wire::slot_data_offset_v1(slot);
            unsafe { core::ptr::write_unaligned(at as *mut NetSockRpcEntry, entry) };
            *self.word(wire::slot_word_v1(slot, wire::SLOT_REQUEST_OP_V1)) = op;
            *self.word(wire::slot_word_v1(slot, wire::SLOT_REQUEST_LENGTH_V1)) = length;
            *self.word(wire::slot_word_v1(slot, wire::SLOT_REQUEST_SEQ_V1)) = seq;
        }
        /// The bulk area of `slot`.
        fn bulk(&mut self, slot: usize) -> &mut [u8] {
            let at = wire::slot_data_offset_v1(slot) + wire::NETWORK_BULK_OFFSET_V1;
            let bytes = unsafe {
                core::slice::from_raw_parts_mut(
                    self.0.as_mut_ptr().cast::<u8>(),
                    wire::RING_BYTES_V1,
                )
            };
            &mut bytes[at..at + wire::NETWORK_BULK_BYTES_V1]
        }
        fn answer(&mut self, slot: usize) -> (u64, i64, NetSockRpcEntry) {
            let at = self.base() + wire::slot_data_offset_v1(slot);
            let entry = unsafe { core::ptr::read_unaligned(at as *const NetSockRpcEntry) };
            (
                *self.word(wire::slot_word_v1(slot, wire::SLOT_RESPONSE_SEQ_V1)),
                *self.word(wire::slot_word_v1(slot, wire::SLOT_RESPONSE_RESULT_V1)) as i64,
                entry,
            )
        }
    }

    /// The Kernel as the tests see it.
    #[derive(Default)]
    struct Fake {
        woken: Vec<(u64, usize)>,
        issued: Vec<(u64, u32)>,
        rung: Vec<(u64, u32)>,
        levels: Vec<(u64, u32, u32)>,
        retired: Vec<(u64, u32)>,
        refuse: i64,
        /// Adoptions the Kernel admitted (connection, slot, record), and the
        /// names NetworkOS gave.
        pending: Vec<(u64, usize, wire::AdoptingSocketV1)>,
        adopted: Vec<(u64, u32)>,
    }

    impl Kernel for Fake {
        fn issue(&mut self, connection: u64, sock: u32) -> i64 {
            if self.refuse == 0 {
                self.issued.push((connection, sock));
            }
            self.refuse
        }
        /// `rung` keeps the rings that publish a readable socket; `levels`
        /// every ring.
        fn ring(&mut self, connection: u64, sock: u32, levels: u32) {
            self.levels.push((connection, sock, levels));
            if levels & wire::LEVEL_IN_V1 != 0 {
                self.rung.push((connection, sock));
            }
        }
        fn retire(&mut self, connection: u64, sock: u32) {
            self.retired.push((connection, sock));
        }
        fn wake(&mut self, connection: u64, slot: usize) {
            self.woken.push((connection, slot));
        }
        fn adopting(&mut self, connection: u64, slot: usize) -> Option<wire::AdoptingSocketV1> {
            self.pending
                .iter()
                .find(|(c, s, _)| (*c, *s) == (connection, slot))
                .map(|(_, _, info)| *info)
        }
        fn adopt(&mut self, connection: u64, slot: usize, sock: u32) -> i64 {
            self.pending
                .retain(|(c, s, _)| (*c, *s) != (connection, slot));
            if sock != 0 {
                self.adopted.push((connection, sock));
            }
            0
        }
    }

    fn rung(connection: u64, slot: u64, window: usize, leader: u32) -> wire::NetworkEventV1 {
        wire::NetworkEventV1 {
            kind: wire::EVENT_RUNG_V1,
            connection,
            operation: wire::NETWORK_OP_RPC_V1,
            slot,
            server_window: window as u64,
            leader,
            slot_kind: abi::net::NET_XCHAN_V1_SLOT_USER_APP as u32,
            net_namespace: 0,
            ..Default::default()
        }
    }

    /// The rest of the server as the tests see it: a control answer, the
    /// ports it keeps for itself, and what it sent out of its NIC.
    #[derive(Default)]
    struct Net {
        held: Vec<(u16, bool)>,
        sent: Vec<(u16, [u8; 4], u16, Vec<u8>)>,
        sent6: Vec<(u16, u16, Vec<u8>)>,
        tcp: Vec<(u64, u32, usize, usize)>,
        ended: Vec<u64>,
    }

    impl Uplink for Net {
        fn taken(&self, port: u16, ipv6: bool) -> bool {
            self.held.contains(&(port, ipv6))
        }
        fn send4(&mut self, src_port: u16, dst_ip: [u8; 4], dst_port: u16, payload: &[u8]) -> i32 {
            self.sent
                .push((src_port, dst_ip, dst_port, payload.to_vec()));
            0
        }
        fn send6(&mut self, src_port: u16, _: [u8; 16], dst_port: u16, payload: &[u8]) -> i32 {
            self.sent6.push((src_port, dst_port, payload.to_vec()));
            0
        }
    }

    impl Server for Net {
        fn tcp(
            &mut self,
            id: u64,
            _: u32,
            _: u64,
            req: &NetSockRpcMsg,
            bulk: &mut Bulk<'_>,
            _: &mut dyn Kernel,
        ) -> Option<NetSockRpcMsg> {
            // A TCP stand-in: a send answers its byte count, a receive
            // fills the room it offers.
            self.tcp.push((id, req.opcode, bulk.input.len(), bulk.room));
            let mut resp = answer_to(req);
            match NetSockOpcode::from_raw(req.opcode)? {
                NetSockOpcode::TcpSend => resp.payload_len = bulk.input.len().min(20_000) as u16,
                NetSockOpcode::TcpRecv => bulk.output.resize(bulk.room.min(5000), 0x42),
                _ => resp.errno = -(abi::errno::EOPNOTSUPP as i32),
            }
            Some(resp)
        }
        fn ended(&mut self, id: u64, _: u32) {
            self.ended.push(id);
        }
        fn sockets(&self, _: u64, _: u32, _: &mut dyn FnMut(u32, u32, u64)) {}
        fn detail(&self, _: u64, _: &mut String) {}
        fn control(
            &mut self,
            state: &mut NetSockState,
            peer: Peer,
            req: &NetSockRpcMsg,
        ) -> Option<NetSockRpcMsg> {
            assert_eq!(
                (state.client_pid, state.net_ns),
                (peer.leader, peer.net_namespace)
            );
            control_request(req).then(|| {
                let mut resp = answer_to(req);
                put(
                    &mut resp,
                    &abi::net::NetQueueHealthV1 {
                        version: abi::net::NET_QUEUE_HEALTH_VERSION_V1,
                        ..Default::default()
                    },
                );
                resp
            })
        }
    }

    fn request(op: NetSockOpcode, req_id: u64) -> NetSockRpcMsg {
        NetSockRpcMsg {
            opcode: op as u32,
            req_id,
            ..NetSockRpcMsg::default()
        }
    }

    #[test]
    fn a_ring_is_served_with_its_connections_own_state_and_answered_once() {
        let mut pages = Pages::new();
        let window = pages.base() as u64;
        let mut connections = Connections::new();
        let mut kernel = Fake::default();
        pages.ask(
            1,
            7,
            wire::NETWORK_OP_RPC_V1,
            wire::NETWORK_RPC_BYTES_V1 as u64,
            &request(NetSockOpcode::DiagQueueHealth, 0x55),
        );
        connections.handle(
            &[rung(1 << 32, 1, window as usize, 4200)],
            &mut Net::default(),
            &mut kernel,
        );
        assert_eq!(kernel.woken, [(1 << 32, 1)]);
        let (seq, result, entry) = pages.answer(1);
        assert_eq!((seq, result), (7, wire::NETWORK_RPC_BYTES_V1 as i64));
        assert_eq!(
            (entry.opcode, entry.req_id, entry.errno),
            (NetSockOpcode::DiagQueueHealth as u32, 0x55, 0)
        );
        assert_eq!(
            entry.payload_len as usize,
            core::mem::size_of::<abi::net::NetQueueHealthV1>()
        );
        assert_eq!(*pages.word(wire::WORD_MAGIC_V1), wire::RING_MAGIC_V1);
        // The client's state is named by the Kernel's stamp only.
        assert_eq!(connections.state_of(1 << 32), Some((4200, 0)));
        // The same sequence again is refused (no replay), and still answered.
        connections.handle(
            &[rung(1 << 32, 1, window as usize, 4200)],
            &mut Net::default(),
            &mut kernel,
        );
        assert_eq!(pages.answer(1).1, wire::RESULT_REFUSED_V1);
        assert_eq!(kernel.woken.len(), 2);
        assert_eq!(
            connections.counters,
            Counters {
                opened: 1,
                served: 1,
                refused: 1,
                revoked: 0,
                delivered: 0,
                released: 0,
                adopted: 0,
            }
        );
    }

    #[test]
    fn an_observation_report_is_answered_without_touching_the_connections_sockets() {
        let mut pages = Pages::new();
        let window = pages.base();
        let mut connections = Connections::new();
        let mut kernel = Fake::default();
        let mut report = NetSockRpcMsg {
            opcode: abi::net::NET_SOCK_OPCODE_INET_OBSERVATION_V1,
            req_id: 3,
            payload_len: abi::net::INET_OBSERVATION_BYTES_V1 as u16,
            ..NetSockRpcMsg::default()
        };
        report.payload[..4].copy_from_slice(&abi::net::INET_OBSERVATION_VERSION_V1.to_ne_bytes());
        pages.ask(
            3,
            1,
            wire::NETWORK_OP_RPC_V1,
            wire::NETWORK_RPC_BYTES_V1 as u64,
            &report,
        );
        let mut net = Net::default();
        connections.handle(&[rung(9, 3, window, 4200)], &mut net, &mut kernel);
        let (seq, result, entry) = pages.answer(3);
        assert_eq!((seq, result), (1, wire::NETWORK_RPC_BYTES_V1 as i64));
        assert_eq!(
            (entry.opcode, entry.req_id, entry.errno),
            (report.opcode, 3, 0)
        );
        assert_eq!(kernel.woken, [(9, 3)]);
        assert!(kernel.issued.is_empty() && net.tcp.is_empty());
        assert_eq!(
            (connections.counters.served, connections.counters.refused),
            (1, 0)
        );
    }

    #[test]
    fn a_malformed_or_unserved_request_is_refused_and_the_slot_answered() {
        let mut pages = Pages::new();
        let window = pages.base();
        let mut connections = Connections::new();
        let mut kernel = Fake::default();
        let bytes = wire::NETWORK_RPC_BYTES_V1 as u64;
        for (seq, op, length, opcode) in [
            // Another operation than the Kernel admitted.
            (1, 2, bytes, NetSockOpcode::DiagQueueHealth),
            // A length that is not one RPC.
            (
                2,
                wire::NETWORK_OP_RPC_V1,
                bytes - 8,
                NetSockOpcode::DiagQueueHealth,
            ),
            // A zero sequence.
            (
                0,
                wire::NETWORK_OP_RPC_V1,
                bytes,
                NetSockOpcode::DiagQueueHealth,
            ),
            // A call a connection does not serve (DHCP is the server's own).
            (3, wire::NETWORK_OP_RPC_V1, bytes, NetSockOpcode::DhcpStart),
        ] {
            pages.ask(0, seq, op, length, &request(opcode, seq));
            connections.handle(
                &[rung(9 << 32, 0, window, 4300)],
                &mut Net::default(),
                &mut kernel,
            );
            assert_eq!(pages.answer(0).1, wire::RESULT_REFUSED_V1, "{seq}");
        }
        assert_eq!(kernel.woken.len(), 4);
        // A slot past the last or a ring without a window is not touched.
        connections.handle(
            &[rung(9 << 32, 4, window, 4300)],
            &mut Net::default(),
            &mut kernel,
        );
        connections.handle(
            &[rung(9 << 32, 0, 0, 4300)],
            &mut Net::default(),
            &mut kernel,
        );
        assert_eq!(kernel.woken.len(), 4);
        assert!(kernel.issued.is_empty() && kernel.rung.is_empty());
    }

    #[test]
    fn an_ended_connection_forgets_its_state_and_each_connection_has_its_own() {
        let mut a = Pages::new();
        let mut b = Pages::new();
        let (wa, wb) = (a.base(), b.base());
        let mut connections = Connections::new();
        let bytes = wire::NETWORK_RPC_BYTES_V1 as u64;
        a.ask(
            0,
            1,
            wire::NETWORK_OP_RPC_V1,
            bytes,
            &request(NetSockOpcode::NetCfgGetV2, 1),
        );
        b.ask(
            0,
            1,
            wire::NETWORK_OP_RPC_V1,
            bytes,
            &request(NetSockOpcode::NetCfgGetV2, 2),
        );
        let mut other = rung(2 << 32, 0, wb, 4400);
        other.net_namespace = 3;
        connections.handle(
            &[rung(1 << 32, 0, wa, 4200), other],
            &mut Net::default(),
            &mut Fake::default(),
        );
        assert_eq!(connections.len(), 2);
        assert_eq!(connections.state_of(1 << 32), Some((4200, 0)));
        assert_eq!(connections.state_of(2 << 32), Some((4400, 3)));
        connections.handle(
            &[wire::NetworkEventV1 {
                kind: wire::EVENT_REVOKED_V1,
                connection: 1 << 32,
                ..Default::default()
            }],
            &mut Net::default(),
            &mut Fake::default(),
        );
        assert_eq!(connections.len(), 1);
        assert_eq!(connections.state_of(1 << 32), None);
        assert_eq!(connections.counters.revoked, 1);
    }

    /// One RPC on slot 0 of `pages` with sequence `seq`, answered.
    fn call(
        connections: &mut Connections,
        pages: &mut Pages,
        kernel: &mut Fake,
        seq: u64,
        req: &NetSockRpcMsg,
    ) -> NetSockRpcEntry {
        let event = rung(5 << 32, 0, pages.base(), 4500);
        pages.ask(
            0,
            seq,
            wire::NETWORK_OP_RPC_V1,
            wire::NETWORK_RPC_BYTES_V1 as u64,
            req,
        );
        connections.handle(&[event], &mut Net::default(), kernel);
        connections.sweep(&Net::default(), kernel);
        let (seen, result, entry) = pages.answer(0);
        assert_eq!((seen, result), (seq, wire::NETWORK_RPC_BYTES_V1 as i64));
        entry
    }

    /// A connection of the tests: its pages, its ring event, its sequence.
    struct Client {
        pages: Pages,
        event: wire::NetworkEventV1,
        seq: u64,
    }

    impl Client {
        fn new(connection: u64, leader: u32, net_namespace: u32) -> Self {
            let mut pages = Pages::new();
            let mut event = rung(connection, 0, pages.base(), leader);
            event.net_namespace = net_namespace;
            Self {
                pages,
                event,
                seq: 0,
            }
        }
    }

    #[test]
    fn offline_loopback_keeps_the_same_socket_and_issues_no_external_one() {
        use NetSockOpcode as Op;
        let mut server = crate::ipc_only::Offline::new();
        let mut kernel = Fake::default();
        let mut connections = Connections::new();
        let mut a = Client::new(5 << 32, 4500, 7);
        let mut b = Client::new(6 << 32, 4501, 7);
        let mut other = Client::new(7 << 32, 4502, 8);
        let message = |op: Op, sock_id| NetSockRpcMsg {
            opcode: op as u32,
            sock_id,
            src_ip: [127, 0, 0, 1],
            dst_ip: [127, 0, 0, 1],
            ..Default::default()
        };
        let mut call = |client: &mut Client, req: NetSockRpcMsg| {
            client.seq += 1;
            let n = wire::NETWORK_RPC_BYTES_V1 as u64;
            client
                .pages
                .ask(0, client.seq, wire::NETWORK_OP_RPC_V1, n, &req);
            connections.handle(&[client.event], &mut server, &mut kernel);
            connections.sweep(&server, &mut kernel);
            let (seen, result, reply) = client.pages.answer(0);
            assert_eq!(
                (seen, result),
                (client.seq, n as i64),
                "opcode={}",
                req.opcode
            );
            reply
        };
        let mut wrong = message(Op::TcpLocalBind, 0);
        wrong.src_ip = [0; 4];
        assert_eq!(call(&mut a, wrong).errno, -(abi::errno::EOPNOTSUPP as i32));
        let bound = call(&mut a, message(Op::TcpLocalBind, 0));
        assert_eq!(bound.errno, 0);
        let mut listen = message(Op::TcpLocalListen, bound.sock_id);
        listen.dst_port = 4;
        assert_eq!(call(&mut a, listen).errno, 0);
        let mut open = message(Op::TcpOpen, 0);
        open.dst_port = bound.local_port;
        assert_ne!(call(&mut other, open).errno, 0);
        let client = call(&mut b, open);
        assert_eq!(client.errno, 0);
        let stream = call(&mut a, message(Op::TcpLocalAccept, bound.sock_id));
        assert_eq!(stream.errno, 0);
        for index in 1..=128u64 {
            let mut bytes = message(Op::TcpSend, client.sock_id);
            bytes.payload_len = 8;
            bytes.payload[..8].copy_from_slice(&index.to_le_bytes());
            let sent = call(&mut b, bytes);
            assert_eq!((sent.errno, sent.payload_len), (0, 8));
            let reply = call(&mut a, message(Op::TcpRecv, stream.sock_id));
            assert_eq!((reply.errno, reply.payload_len), (0, 8));
            assert_eq!(&reply.payload[..8], &index.to_le_bytes());
        }
        let mut fin = message(Op::TcpShutdown, client.sock_id);
        fin.dst_ip = 1i32.to_le_bytes();
        assert_eq!(call(&mut b, fin).errno, 0);
        let end = call(&mut a, message(Op::TcpRecv, stream.sock_id));
        assert_eq!((end.errno, end.payload_len), (0, 0));
        assert_eq!(call(&mut a, message(Op::TcpClose, stream.sock_id)).errno, 0);
        assert_eq!(kernel.issued.len(), 3);
        assert!(kernel.retired.contains(&(5 << 32, stream.sock_id)));
        assert!(kernel.rung.contains(&(5 << 32, bound.sock_id)));
        assert!(kernel.rung.contains(&(5 << 32, stream.sock_id)));
        let mut out = Vec::new();
        let mut bulk = Bulk {
            input: &[],
            room: 0,
            output: &mut out,
        };
        let mut external = message(Op::TcpOpen, 0);
        external.dst_ip = [192, 0, 2, 1];
        external.dst_port = 80;
        for ns in [0, 7] {
            assert!(
                server
                    .tcp(6 << 32, ns, 6 << 32, &external, &mut bulk, &mut kernel)
                    .is_none()
            );
        }
        for op in [Op::TcpOpen, Op::TcpLocalBind] {
            let mut duplicate = message(op, client.sock_id);
            duplicate.dst_port = bound.local_port;
            assert!(
                server
                    .tcp(6 << 32, 7, 6 << 32, &duplicate, &mut bulk, &mut kernel)
                    .is_none()
            );
        }
        assert!(server.facts(6 << 32, 7, client.sock_id).is_some());
        assert!(server.facts(6 << 32, 8, client.sock_id).is_none());
        server.release(6 << 32, 7, client.sock_id);
        assert!(server.facts(6 << 32, 7, client.sock_id).is_none());
        server.ended(5 << 32, 7);
        assert!(server.facts(5 << 32, 7, bound.sock_id).is_none());
        assert_eq!(kernel.issued.len(), 3);
    }

    /// The server's connections, the Kernel and the NIC of the tests.
    #[derive(Default)]
    struct World {
        connections: Connections,
        kernel: Fake,
        net: Net,
    }

    impl Default for Connections {
        fn default() -> Self {
            Self::new()
        }
    }

    impl World {
        /// One RPC of `client` on its slot 0, answered.
        fn call(&mut self, client: &mut Client, req: &NetSockRpcMsg) -> NetSockRpcEntry {
            client.seq += 1;
            let (seq, bytes) = (client.seq, wire::NETWORK_RPC_BYTES_V1);
            client
                .pages
                .ask(0, seq, wire::NETWORK_OP_RPC_V1, bytes as u64, req);
            self.connections
                .handle(&[client.event], &mut self.net, &mut self.kernel);
            self.connections.sweep(&self.net, &mut self.kernel);
            let (seen, result, entry) = client.pages.answer(0);
            assert_eq!((seen, result), (seq, bytes as i64));
            entry
        }

        /// One RPC of `client` with bulk bytes: `input` (zero-padded to
        /// `room`); the result and the answer's bulk bytes.
        fn call_bulk(
            &mut self,
            client: &mut Client,
            req: &NetSockRpcMsg,
            input: &[u8],
            room: usize,
        ) -> (i64, NetSockRpcEntry, Vec<u8>) {
            client.seq += 1;
            let seq = client.seq;
            let n = input.len().max(room);
            client.pages.bulk(0)[..input.len()].copy_from_slice(input);
            let length = (wire::NETWORK_BULK_OFFSET_V1 + n) as u64;
            client
                .pages
                .ask(0, seq, wire::NETWORK_OP_RPC_V1, length, req);
            self.connections
                .handle(&[client.event], &mut self.net, &mut self.kernel);
            self.connections.sweep(&self.net, &mut self.kernel);
            let (seen, result, entry) = client.pages.answer(0);
            assert_eq!(seen, seq);
            let m = wire::network_bulk_v1(result as u64).unwrap_or(0);
            (result, entry, client.pages.bulk(0)[..m].to_vec())
        }

        fn deliver(&mut self, port: u16, from: Source, payload: &[u8]) -> bool {
            let took = self
                .connections
                .deliver(port, from, payload, &mut self.kernel);
            self.connections.sweep(&self.net, &mut self.kernel);
            took
        }
    }

    /// Stage B4-2c: a datagram larger than an RPC's inline payload goes and
    /// comes whole in the bulk area; without room it stays queued, never cut.
    #[test]
    fn a_large_datagram_goes_and_comes_whole_through_the_bulk_area() {
        let mut world = World::default();
        let mut client = Client::new(5 << 32, 4500, 0);
        let a = world.call(&mut client, &bind_to(0));
        let b = world.call(&mut client, &bind_to(0));
        let big: Vec<u8> = (0..1400u32).map(|i| i as u8).collect();
        let mut send = datagram_to(NetSockOpcode::Send, a.sock_id, [127, 0, 0, 1], b.local_port);
        send.payload_len = 0;
        let (result, sent, _) = world.call_bulk(&mut client, &send, &big, 0);
        assert_eq!(result, wire::NETWORK_RPC_BYTES_V1 as i64);
        assert_eq!(sent.errno, 0);
        assert_eq!(world.kernel.rung, [(5 << 32, b.sock_id)]);
        let recv = NetSockRpcMsg {
            opcode: NetSockOpcode::Recv as u32,
            sock_id: b.sock_id,
            ..NetSockRpcMsg::default()
        };
        // No room offered: it does not fit inline and stays.
        assert_eq!(
            world.call(&mut client, &recv).errno,
            -(abi::errno::EMSGSIZE as i32)
        );
        let room = wire::NETWORK_BULK_BYTES_V1;
        let (result, got, bytes) = world.call_bulk(&mut client, &recv, &[], room);
        assert_eq!(result, (wire::NETWORK_BULK_OFFSET_V1 + big.len()) as i64);
        assert_eq!(
            (got.errno, got.src_port, got.payload_len),
            (0, a.local_port, 0)
        );
        assert_eq!(bytes, big);
        // A large one out of the NIC, and one larger than a frame.
        let out = datagram_to(NetSockOpcode::Send, a.sock_id, [10, 0, 2, 3], 53);
        let (_, sent, _) = world.call_bulk(&mut client, &out, &big, 0);
        assert_eq!(sent.errno, 0);
        assert_eq!(world.net.sent[0].3, big);
        let jumbo = vec![7u8; 1473];
        let (_, refused, _) = world.call_bulk(&mut client, &out, &jumbo, 0);
        assert_eq!(refused.errno, -(abi::errno::EMSGSIZE as i32));
        assert_eq!(world.net.sent.len(), 1);
        // A datagram from the NIC is kept whole too.
        assert!(world.deliver(a.local_port, Source::V4([10, 0, 2, 3], 53), &big));
        let recv_a = NetSockRpcMsg {
            sock_id: a.sock_id,
            ..recv
        };
        let (_, got, bytes) = world.call_bulk(&mut client, &recv_a, &[], room);
        assert_eq!(
            (got.errno, got.src_ip, bytes.len()),
            (0, [10, 0, 2, 3], 1400)
        );
    }

    /// Stage B4-2c: TCP requests go to the server with their bulk bytes; a
    /// bulk length that is neither an RPC nor within the slot is refused; the
    /// end of a connection reaches the server.
    #[test]
    fn tcp_requests_reach_the_server_with_their_bulk_bytes() {
        let mut world = World::default();
        let mut client = Client::new(6 << 32, 4600, 0);
        let send = NetSockRpcMsg {
            opcode: NetSockOpcode::TcpSend as u32,
            sock_id: 0x100,
            ..NetSockRpcMsg::default()
        };
        let data = vec![1u8; 30_000];
        let (_, sent, _) = world.call_bulk(&mut client, &send, &data, 0);
        // The count of bytes taken is not cut to the inline payload's size.
        assert_eq!((sent.errno, sent.payload_len), (0, 20_000));
        let recv = NetSockRpcMsg {
            opcode: NetSockOpcode::TcpRecv as u32,
            sock_id: 0x100,
            ..NetSockRpcMsg::default()
        };
        let (result, _, bytes) = world.call_bulk(&mut client, &recv, &[], 8000);
        assert_eq!(result, (wire::NETWORK_BULK_OFFSET_V1 + 5000) as i64);
        assert_eq!(bytes, vec![0x42; 5000]);
        assert_eq!(
            world.net.tcp,
            [
                (6 << 32, NetSockOpcode::TcpSend as u32, 30_000, 30_000),
                (6 << 32, NetSockOpcode::TcpRecv as u32, 8000, 8000)
            ]
        );
        // A length past the slot's window is refused before any server.
        client.seq += 1;
        let seq = client.seq;
        let past = wire::SLOT_DATA_BYTES_V1 as u64 + 1;
        client
            .pages
            .ask(0, seq, wire::NETWORK_OP_RPC_V1, past, &recv);
        world
            .connections
            .handle(&[client.event], &mut world.net, &mut world.kernel);
        assert_eq!(client.pages.answer(0).1, wire::RESULT_REFUSED_V1);
        assert_eq!(world.net.tcp.len(), 2);
        // The end of the connection.
        world.connections.handle(
            &[wire::NetworkEventV1 {
                kind: wire::EVENT_REVOKED_V1,
                connection: 6 << 32,
                ..Default::default()
            }],
            &mut world.net,
            &mut world.kernel,
        );
        assert_eq!(world.net.ended, [6 << 32]);
    }

    #[test]
    fn a_datagram_socket_is_issued_before_its_answer_rung_on_delivery_and_retired_on_close() {
        let mut pages = Pages::new();
        let mut connections = Connections::new();
        let mut kernel = Fake::default();
        let bind = |port: u16| NetSockRpcMsg {
            opcode: NetSockOpcode::Bind as u32,
            local_port: port,
            ..NetSockRpcMsg::default()
        };
        let a = call(&mut connections, &mut pages, &mut kernel, 1, &bind(0));
        let b = call(&mut connections, &mut pages, &mut kernel, 2, &bind(5353));
        assert_eq!((a.errno, b.errno), (0, 0));
        assert!(a.sock_id != 0 && b.sock_id != 0 && a.sock_id != b.sock_id);
        assert_eq!(kernel.issued, [(5 << 32, a.sock_id), (5 << 32, b.sock_id)]);
        // A loopback datagram from a to b rings b; nothing rings a.
        let mut send = NetSockRpcMsg {
            opcode: NetSockOpcode::Send as u32,
            sock_id: a.sock_id,
            dst_ip: [127, 0, 0, 1],
            dst_port: 5353,
            payload_len: 3,
            ..NetSockRpcMsg::default()
        };
        send.payload[..3].copy_from_slice(b"b42");
        assert_eq!(
            call(&mut connections, &mut pages, &mut kernel, 3, &send).errno,
            0
        );
        assert_eq!(kernel.rung, [(5 << 32, b.sock_id)]);
        let recv = NetSockRpcMsg {
            opcode: NetSockOpcode::Recv as u32,
            sock_id: b.sock_id,
            ..NetSockRpcMsg::default()
        };
        let got = call(&mut connections, &mut pages, &mut kernel, 4, &recv);
        assert_eq!((got.errno, &got.payload[..3]), (0, &b"b42"[..]));
        assert_eq!(got.src_ip, [127, 0, 0, 1]);
        let again = call(&mut connections, &mut pages, &mut kernel, 5, &recv);
        assert_eq!(again.errno, -(abi::errno::EAGAIN as i32));
        // A datagram to no socket is dropped (as Linux drops it) and rings
        // nothing.
        send.dst_port = 9;
        let lost = call(&mut connections, &mut pages, &mut kernel, 6, &send);
        assert_eq!(lost.errno, 0);
        assert_eq!(kernel.rung.len(), 1);
        // Closing b retires it with the Kernel.
        let close = NetSockRpcMsg {
            opcode: NetSockOpcode::Close as u32,
            sock_id: b.sock_id,
            ..NetSockRpcMsg::default()
        };
        assert_eq!(
            call(&mut connections, &mut pages, &mut kernel, 7, &close).errno,
            0
        );
        assert_eq!(kernel.retired, [(5 << 32, b.sock_id)]);
        assert_eq!(kernel.woken.len(), 7);
    }

    #[test]
    fn a_socket_the_kernel_does_not_take_is_never_named() {
        let mut pages = Pages::new();
        let mut connections = Connections::new();
        let mut kernel = Fake {
            refuse: -(abi::errno::ENOSPC as i64),
            ..Fake::default()
        };
        let bind = NetSockRpcMsg {
            opcode: NetSockOpcode::Bind as u32,
            ..NetSockRpcMsg::default()
        };
        let refused = call(&mut connections, &mut pages, &mut kernel, 1, &bind);
        assert_eq!(
            (refused.errno, refused.sock_id),
            (-(abi::errno::ENOSPC as i32), 0)
        );
        // The socket was released: the next one takes the same id once the
        // Kernel takes it.
        kernel.refuse = 0;
        let taken = call(&mut connections, &mut pages, &mut kernel, 2, &bind);
        assert_eq!(taken.errno, 0);
        assert_eq!(kernel.issued, [(5 << 32, taken.sock_id)]);
        assert_eq!(taken.sock_id, 1);
    }

    fn datagram_to(op: NetSockOpcode, sock_id: u32, dst_ip: [u8; 4], port: u16) -> NetSockRpcMsg {
        let mut req = NetSockRpcMsg {
            opcode: op as u32,
            sock_id,
            dst_ip,
            dst_port: port,
            payload_len: 5,
            ..NetSockRpcMsg::default()
        };
        req.payload[..5].copy_from_slice(b"query");
        req
    }

    fn bind_to(port: u16) -> NetSockRpcMsg {
        NetSockRpcMsg {
            opcode: NetSockOpcode::Bind as u32,
            local_port: port,
            ..NetSockRpcMsg::default()
        }
    }

    /// Stage B4-2b: a send to an external address leaves by the NIC, and a
    /// datagram from the NIC to the socket's port is queued there and rings it.
    #[test]
    fn an_external_datagram_leaves_by_the_nic_and_its_answer_rings_the_socket() {
        let mut world = World::default();
        let mut client = Client::new(5 << 32, 4500, 0);
        let a = world.call(&mut client, &bind_to(0));
        assert_eq!(a.errno, 0);
        // The answer names the port, a connection's own ephemeral one.
        assert!((32768..49152).contains(&a.local_port), "{}", a.local_port);
        let resolver = [10, 0, 2, 3];
        let send = datagram_to(NetSockOpcode::Send, a.sock_id, resolver, 53);
        let sent = world.call(&mut client, &send);
        assert_eq!((sent.errno, sent.local_port), (0, a.local_port));
        let query = (a.local_port, resolver, 53, b"query".to_vec());
        assert_eq!(world.net.sent, [query]);
        // The answer from the NIC.
        let from = Source::V4(resolver, 53);
        assert!(world.deliver(a.local_port, from, b"answer"));
        assert_eq!(world.kernel.rung, [(5 << 32, a.sock_id)]);
        assert_eq!(world.connections.counters.delivered, 1);
        let recv = NetSockRpcMsg {
            opcode: NetSockOpcode::Recv as u32,
            sock_id: a.sock_id,
            ..NetSockRpcMsg::default()
        };
        let got = world.call(&mut client, &recv);
        assert_eq!(
            (got.errno, &got.payload[..6], got.src_ip, got.src_port),
            (0, &b"answer"[..], resolver, 53)
        );
        // A port no socket holds takes nothing.
        assert!(!world.deliver(a.local_port + 1, from, b"x"));
        assert_eq!(world.kernel.rung.len(), 1);
        // The implicit bind of a send on socket 0, IPv4 and IPv6.
        let b = world.call(
            &mut client,
            &datagram_to(NetSockOpcode::Send, 0, resolver, 53),
        );
        assert!(b.errno == 0 && b.sock_id != 0 && b.sock_id != a.sock_id);
        assert!(b.local_port != 0 && b.local_port != a.local_port);
        let mut six = request(NetSockOpcode::Send6, 5);
        let documentation = [0x20, 1, 0xd, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1];
        six.payload[..16].copy_from_slice(&documentation);
        six.payload[16..18].copy_from_slice(&53u16.to_be_bytes());
        six.payload[18..20].copy_from_slice(b"v6");
        six.payload_len = 20;
        let c = world.call(&mut client, &six);
        assert!(c.errno == 0 && c.sock_id != 0, "{}", c.errno);
        assert_eq!(world.net.sent6, [(c.local_port, 53, b"v6".to_vec())]);
        let issued = [a.sock_id, b.sock_id, c.sock_id].map(|sock| (5 << 32, sock));
        assert_eq!(world.kernel.issued, issued);
    }

    /// Stage B4-2b: one port space across the connections and the NIC's
    /// clients; a datagram from the NIC reaches only the socket's own
    /// connection, and only in the root namespace.
    #[test]
    fn ports_are_one_space_across_connections_and_the_nic() {
        let mut world = World::default();
        world.net.held.push((32768, false));
        let mut a = Client::new(1 << 32, 4600, 0);
        let mut b = Client::new(2 << 32, 4700, 0);
        let mut c = Client::new(3 << 32, 4800, 3);
        let first = world.call(&mut a, &bind_to(0));
        assert_eq!((first.errno, first.local_port), (0, 32769));
        let second = world.call(&mut b, &bind_to(0));
        assert_eq!((second.errno, second.local_port), (0, 32770));
        // An explicit port another client or the connection itself holds.
        let in_use = -(abi::errno::EADDRINUSE as i32);
        assert_eq!(world.call(&mut b, &bind_to(32769)).errno, in_use);
        assert_eq!(world.call(&mut a, &bind_to(32769)).errno, in_use);
        assert_eq!(world.call(&mut a, &bind_to(32768)).errno, in_use);
        // Each datagram reaches its own connection.
        let from = Source::V4([93, 184, 216, 34], 443);
        assert!(world.deliver(32770, from, b"b"));
        assert!(world.deliver(32769, from, b"a"));
        let rung = [(2 << 32, second.sock_id), (1 << 32, first.sock_id)];
        assert_eq!(world.kernel.rung, rung);
        // Another namespace: no route out, and nothing from the NIC.
        let third = world.call(&mut c, &bind_to(40000));
        assert_eq!(third.errno, 0);
        let out = datagram_to(NetSockOpcode::Send, third.sock_id, [93, 184, 216, 34], 443);
        assert_eq!(world.call(&mut c, &out).errno, -(abi::errno::EPERM as i32));
        assert!(world.net.sent.is_empty());
        assert!(!world.deliver(40000, from, b"c"));
        assert_eq!(world.kernel.rung.len(), 2);
    }

    impl World {
        /// The Kernel admitted an adoption by `client` on its slot 0 of
        /// socket `socket` of connection `from` (with that connection's
        /// namespace and authority words); NetworkOS's answer.
        fn adopt(
            &mut self,
            client: &mut Client,
            from: u64,
            socket: u32,
            net_namespace: u32,
        ) -> NetSockRpcEntry {
            self.kernel.pending.push((
                client.event.connection,
                0,
                wire::AdoptingSocketV1 {
                    connection: from,
                    socket,
                    slot_kind: client.event.slot_kind,
                    net_namespace,
                    reserved: 0,
                },
            ));
            client.seq += 1;
            let req = NetSockRpcMsg {
                opcode: abi::net::NET_SOCK_OPCODE_ADOPT_V1,
                req_id: 77,
                ..NetSockRpcMsg::default()
            };
            let mut event = client.event;
            event.operation = wire::NETWORK_OP_ADOPT_V1;
            let bytes = wire::NETWORK_RPC_BYTES_V1 as u64;
            client
                .pages
                .ask(0, client.seq, wire::NETWORK_OP_ADOPT_V1, bytes, &req);
            self.connections
                .handle(&[event], &mut self.net, &mut self.kernel);
            let (seen, result, entry) = client.pages.answer(0);
            assert_eq!((seen, result), (client.seq, bytes as i64));
            assert_eq!(entry.req_id, 77);
            entry
        }

        fn released(&mut self, connection: u64, sock: u32) {
            self.connections.handle(
                &[wire::NetworkEventV1 {
                    kind: wire::EVENT_SOCKET_RELEASED_V1,
                    connection,
                    operation: u64::from(sock),
                    ..Default::default()
                }],
                &mut self.net,
                &mut self.kernel,
            );
        }
    }

    /// Stage B4: a group that holds a datagram socket another connection
    /// made adopts it under a name of its own, whose requests reach the
    /// making connection's state; a group of another net namespace is
    /// refused; the socket closes only when the Kernel says no table holds
    /// it, and its adopted name goes with it.
    #[test]
    fn an_adopted_socket_is_served_with_its_makers_state_until_no_table_holds_it() {
        let mut world = World::default();
        let mut parent = Client::new(1 << 32, 4600, 0);
        let mut child = Client::new(2 << 32, 4601, 0);
        let mut other = Client::new(3 << 32, 4700, 3);
        let made = world.call(&mut parent, &bind_to(0));
        assert_eq!(made.errno, 0);
        // The child's own socket takes the same id in its own state.
        let own = world.call(&mut child, &bind_to(0));
        assert_eq!(own.sock_id, made.sock_id);
        let adopted = world.adopt(&mut child, 1 << 32, made.sock_id, 0);
        assert_eq!(adopted.errno, 0);
        assert!(adopted.sock_id >= ALIAS_BASE);
        assert_eq!(world.kernel.adopted, [(2 << 32, adopted.sock_id)]);
        let facts =
            SocketFactsV1::from_bytes(&adopted.payload[..adopted.payload_len as usize]).unwrap();
        assert_eq!(facts.local_port, made.local_port);
        assert_ne!(facts.kind & abi::net::SOCKET_FACT_DGRAM_V1, 0);
        // Adopting it again names it the same way.
        let again = world.adopt(&mut child, 1 << 32, made.sock_id, 0);
        assert_eq!(again.sock_id, adopted.sock_id);
        // A datagram to the parent's port: the child receives it by its name.
        let from = Source::V4([93, 184, 216, 34], 443);
        assert!(world.deliver(made.local_port, from, b"p"));
        let recv = NetSockRpcMsg {
            opcode: NetSockOpcode::Recv as u32,
            sock_id: adopted.sock_id,
            ..NetSockRpcMsg::default()
        };
        let got = world.call(&mut child, &recv);
        assert_eq!((got.errno, got.payload[0]), (0, b'p'));
        assert_eq!(got.sock_id, adopted.sock_id);
        // The child's own socket of the same id is its own.
        let mine = NetSockRpcMsg {
            sock_id: own.sock_id,
            ..recv
        };
        let none = world.call(&mut child, &mine);
        assert_eq!(none.errno, -(abi::errno::EAGAIN as i32));
        // Another net namespace: refused, nothing named.
        let refused = world.adopt(&mut other, 1 << 32, made.sock_id, 0);
        assert_eq!(refused.errno, -(abi::errno::EPERM as i32));
        assert_eq!(refused.sock_id, 0);
        assert_eq!(world.kernel.adopted.len(), 2);
        // No adoption pending: refused.
        world.kernel.pending.clear();
        child.seq += 1;
        let mut event = child.event;
        event.operation = wire::NETWORK_OP_ADOPT_V1;
        let bytes = wire::NETWORK_RPC_BYTES_V1 as u64;
        child.pages.ask(
            0,
            child.seq,
            wire::NETWORK_OP_ADOPT_V1,
            bytes,
            &NetSockRpcMsg::default(),
        );
        world
            .connections
            .handle(&[event], &mut world.net, &mut world.kernel);
        assert_eq!(child.pages.answer(0).2.errno, -(abi::errno::ENOENT as i32));
        // The parent's connection ends: the socket stays while a table holds
        // it (the Kernel reports the end only after its release).
        assert!(world.deliver(made.local_port, from, b"q"));
        let got = world.call(&mut child, &recv);
        assert_eq!(got.payload[0], b'q');
        // No table holds it: it closes, the child's name goes too.
        world.released(1 << 32, made.sock_id);
        assert!(world.kernel.retired.contains(&(2 << 32, adopted.sock_id)));
        let gone = world.call(&mut child, &recv);
        assert_ne!(gone.errno, 0);
        assert!(!world.deliver(made.local_port, from, b"r"));
        assert_eq!(world.connections.counters.released, 1);
    }

    /// Stage B4: a stream keeps its id on the adopting connection; a close
    /// by the adopting name lets go of that name only.
    #[test]
    fn an_adopted_stream_keeps_its_id_and_a_close_by_its_name_drops_the_name_only() {
        let mut world = World::default();
        let mut parent = Client::new(1 << 32, 4600, 0);
        let mut child = Client::new(2 << 32, 4601, 0);
        world.call(&mut parent, &bind_to(0));
        // A stream id this server made (the stand-in server has none, so
        // the facts refuse it): EBADF, declined in the Kernel.
        let stream = world.adopt(&mut child, 1 << 32, 0x105, 0);
        assert_eq!(stream.errno, -(abi::errno::EBADF as i32));
        assert!(world.kernel.adopted.is_empty());
        assert!(world.kernel.pending.is_empty());
        // A connection unknown here: EBADF.
        let unknown = world.adopt(&mut child, 9 << 32, 1, 0);
        assert_eq!(unknown.errno, -(abi::errno::EBADF as i32));
    }

    /// Stage B4-3: a filtered caller's ring is served only for an RPC that
    /// stands in for the Linux call its ticket judged, on the socket the
    /// Kernel named for that call's descriptor; an unfiltered caller's for
    /// any.
    #[test]
    fn a_filtered_ring_is_served_only_for_its_judged_call_on_its_socket() {
        let mut world = World::default();
        let mut client = Client::new(1 << 32, 4900, 0);
        let made = world.call(&mut client, &bind_to(0));
        assert_eq!(made.errno, 0);
        let send = datagram_to(NetSockOpcode::Send, made.sock_id, [127, 0, 0, 1], 9);
        let mut judged = |client: &mut Client, call: u32, sock: u32, req: &NetSockRpcMsg| {
            client.event.judged_call = call;
            client.event.judged_socket = sock;
            client.seq += 1;
            let bytes = wire::NETWORK_RPC_BYTES_V1 as u64;
            client
                .pages
                .ask(0, client.seq, wire::NETWORK_OP_RPC_V1, bytes, req);
            world
                .connections
                .handle(&[client.event], &mut world.net, &mut world.kernel);
            client.pages.answer(0).1
        };
        let served = wire::NETWORK_RPC_BYTES_V1 as i64;
        // sendto on its socket: served.
        assert_eq!(judged(&mut client, 206, made.sock_id, &send), served);
        // connect's ticket does not stand for a send; nor another socket's.
        assert_eq!(
            judged(&mut client, 203, made.sock_id, &send),
            wire::RESULT_REFUSED_V1
        );
        assert_eq!(
            judged(&mut client, 206, made.sock_id + 1, &send),
            wire::RESULT_REFUSED_V1
        );
        // A socket to be made: only on a descriptor that names none.
        assert_eq!(judged(&mut client, 200, 0, &bind_to(0)), served);
        assert_eq!(
            judged(&mut client, 200, made.sock_id, &bind_to(0)),
            wire::RESULT_REFUSED_V1
        );
        // A control request stands in for no call.
        let control = NetSockRpcMsg {
            opcode: NetSockOpcode::NetCfgGet as u32,
            ..NetSockRpcMsg::default()
        };
        assert_eq!(
            judged(&mut client, 206, 0, &control),
            wire::RESULT_REFUSED_V1
        );
    }
}
