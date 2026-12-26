//! Stage B4-2c: TCP sockets of the Kernel's network connections
//! (`crate::connection`), through this NIC. Each keeps a private duplex
//! stream (`stream_rx::open_private`): the protocol side is the one the
//! Kernel's stream reader uses (send window, retransmission, receive
//! credit), and this server is also the application's end of both rings.
//!
//! A socket belongs to one connection (`TcpOwner::Connection`) and is named
//! to its group only after the Kernel took its id (`Kernel::issue`). The
//! group connects without waiting in a ring: an open answers `EINPROGRESS`
//! with the socket, the socket's bell rings when its state changes, and an
//! open of that socket answers how the handshake ended. Sends and receives
//! carry their bytes in the RPC's bulk area. A close lets the connection
//! finish in the background (as a Linux close does) and retires the id; the
//! end of the connection closes every socket it still holds.
//!
//! Stage B4-2d: loopback streams (127.0.0.1) of a connection are the NIC's
//! local streams (`net::local_tcp`) owned by the connection itself: bind,
//! listen and accept, and an open to a loopback address that connects at
//! once; their bytes go straight between the two sockets' queues. Every
//! socket's readiness, as Linux poll reports it, goes to the Kernel with its
//! bell's rings (`connection_sockets`).
//!
//! Stage B4: a socket closes when no descriptor table holds it any more
//! (`connection_tcp_released`), not with the libOS's close; an adoption
//! reports its facts (`connection_facts`), and a stream accepted on an
//! adopted listener is made for the adopting connection.
use super::*;
use crate::connection::{Bulk, Kernel, answer_to};

/// Socket ids of a connection's TCP sockets: above its datagram sockets'
/// (`1..=NET_SOCK_STATE_MAX_SOCKETS`), one per TCP slot of this NIC.
pub(crate) const SOCKET_BASE: u32 = 0x100;

const _: () = assert!(SOCKET_BASE as usize > abi::net::NET_SOCK_STATE_MAX_SOCKETS);

fn errno(e: isize) -> i32 {
    -(e as i32)
}

use crate::net::connection_local::local_owner;

/// What a connection's socket rang its bell for last: any change of phase,
/// readable bytes, bytes delivered, bytes sent, the send in flight, the
/// peer's window, the end of the stream or an error rings it again.
fn signature(slot: &TcpSlot) -> u64 {
    let conn = &slot.conn;
    let streamed = slot
        .receive_stream
        .as_ref()
        .map_or(0, stream_rx::ReceiveStream::client_progress);
    let flags = (conn.recv_len != 0) as u64
        | (conn.send_inflight as u64) << 1
        | ((conn.peer_window == 0) as u64) << 2
        | (conn.fin_recv as u64) << 3
        | (conn.last_error.is_some() as u64) << 4
        | (slot.read_shutdown as u64) << 5;
    let phase = conn.phase as u64;
    (flags | phase << 8)
        ^ (slot.received_in_order as u64).rotate_left(16)
        ^ (conn.seq_next as u64).rotate_left(40)
        ^ streamed.rotate_left(8)
}

impl VirtioNet {
    fn connection_slot(&self, owner: TcpOwner, sock: u32) -> Option<usize> {
        if sock < SOCKET_BASE {
            return None;
        }
        self.tcp_find_slot_by_owner_sock(owner, sock)
    }

    /// A TCP request of connection `id` (`crate::connection::Server::tcp`).
    pub(crate) fn connection_tcp(
        &mut self,
        id: u64,
        namespace: u32,
        requester: u64,
        req: &NetSockRpcMsg,
        bulk: &mut Bulk<'_>,
        kernel: &mut dyn Kernel,
    ) -> Option<NetSockRpcMsg> {
        use abi::net::NetSockOpcode as Op;
        let owner = TcpOwner::Connection { id, namespace };
        let mut resp = answer_to(req);
        let op = Op::from_raw(req.opcode)?;
        if let Some(local) = self
            .local_tcp
            .serve_connection(id, namespace, requester, req, bulk, kernel)
        {
            return Some(local);
        }
        match op {
            Op::TcpOpen | Op::TcpOpen6 if req.sock_id != 0 => {
                resp.errno = self.connection_tcp_poll(id, owner, req.sock_id, kernel);
            }
            Op::TcpOpen | Op::TcpOpen6 => {
                let (errno, sock) = self.connection_tcp_open(owner, req, op == Op::TcpOpen6);
                resp.errno = errno;
                resp.sock_id = sock;
                if sock != 0 {
                    let issued = kernel.issue(id, sock);
                    if issued != 0 {
                        // Never named to a group that could not bind it.
                        if let Some(idx) = self.connection_slot(owner, sock) {
                            self.tcp_reset_slot(idx);
                        }
                        resp.errno = issued as i32;
                        resp.sock_id = 0;
                    }
                }
            }
            Op::TcpSend => {
                let len = usize::from(req.payload_len).min(req.payload.len());
                let payload = if bulk.input.is_empty() {
                    &req.payload[..len]
                } else {
                    bulk.input
                };
                match self.connection_tcp_send(owner, req.sock_id, payload) {
                    Ok(sent) => resp.payload_len = sent.min(u16::MAX as usize) as u16,
                    Err(e) => resp.errno = e,
                }
            }
            Op::TcpRecv | Op::TcpRecvWait | Op::TcpPeek | Op::TcpPeekWait => {
                let peek = matches!(op, Op::TcpPeek | Op::TcpPeekWait);
                let Some(idx) = self.connection_slot(owner, req.sock_id) else {
                    resp.errno = errno(abi::errno::ENOTCONN);
                    return Some(resp);
                };
                if self.tcp_slots[idx].read_shutdown {
                    return Some(resp);
                }
                let result = if bulk.room != 0 {
                    bulk.output.resize(bulk.room, 0);
                    let got = self.connection_tcp_recv(idx, &mut bulk.output[..], peek);
                    bulk.output.truncate(*got.as_ref().unwrap_or(&0));
                    got
                } else {
                    let cap = match req.payload_len {
                        0 => resp.payload.len(),
                        n => usize::from(n).min(resp.payload.len()),
                    };
                    let got = self.connection_tcp_recv(idx, &mut resp.payload[..cap], peek);
                    if let Ok(n) = got {
                        resp.payload_len = n as u16;
                    }
                    got
                };
                if let Err(e) = result {
                    resp.errno = e;
                }
            }
            Op::TcpShutdown => {
                let (read, write) = match i32::from_le_bytes(req.dst_ip) {
                    0 => (true, false),
                    1 => (false, true),
                    2 => (true, true),
                    _ => {
                        resp.errno = errno(abi::errno::EINVAL);
                        return Some(resp);
                    }
                };
                let Some(idx) = self.connection_slot(owner, req.sock_id) else {
                    resp.errno = errno(abi::errno::ENOTCONN);
                    return Some(resp);
                };
                if read {
                    self.tcp_slots[idx].read_shutdown = true;
                }
                if write && !self.tcp_slots[idx].write_shutdown {
                    self.connection_tcp_settle_open(idx);
                    // The FIN follows the bytes queued before it (half close).
                    let slot = &mut self.tcp_slots[idx];
                    if let Some(stream) = slot.receive_stream.as_mut() {
                        stream.client_shutdown_write();
                    }
                    slot.write_shutdown = true;
                }
            }
            Op::TcpClose => {
                if let Some(idx) = self.connection_slot(owner, req.sock_id) {
                    self.connection_tcp_release(idx);
                    kernel.retire(id, req.sock_id);
                } else {
                    resp.errno = errno(abi::errno::ENOENT);
                }
            }
            _ => return None,
        }
        Some(resp)
    }

    /// Open a socket of `owner` to the request's destination: the
    /// (errno, socket) of its first answer.
    fn connection_tcp_open(
        &mut self,
        owner: TcpOwner,
        req: &NetSockRpcMsg,
        v6: bool,
    ) -> (i32, u32) {
        let TcpOwner::Connection { namespace, .. } = owner else {
            return (errno(abi::errno::EINVAL), 0);
        };
        // The open's socket is found again by its request id: none is no open.
        if req.req_id == 0 {
            return (errno(abi::errno::EINVAL), 0);
        }
        let policy = NetNamespacePolicy::new(namespace);
        let (route, opened) = if v6 {
            if usize::from(req.payload_len) < 18 {
                return (errno(abi::errno::EINVAL), 0);
            }
            let mut ip = [0u8; 16];
            ip.copy_from_slice(&req.payload[..16]);
            let port = u16::from_be_bytes([req.payload[16], req.payload[17]]);
            let route = policy.route_ipv6(Ipv6Addr(ip));
            (route, (Ipv4Addr([0; 4]), Ipv6Addr(ip), port))
        } else {
            let ip = Ipv4Addr(req.dst_ip);
            (
                policy.route_ipv4(ip),
                (ip, Ipv6Addr::UNSPECIFIED, req.dst_port),
            )
        };
        let (ip, ip6, port) = opened;
        // Port zero and the unspecified address (this host, as Linux reads
        // it) are no peer out of the NIC.
        let unspecified = if v6 {
            ip6 == Ipv6Addr::UNSPECIFIED
        } else {
            ip.0 == [0; 4]
        };
        match route {
            NamespaceRoute::Deny => return (errno(abi::errno::EPERM), 0),
            // A loopback stream stays on the Kernel's INET path for now.
            NamespaceRoute::Loopback => return (errno(abi::errno::ECONNREFUSED), 0),
            NamespaceRoute::External if port == 0 || unspecified => {
                return (errno(abi::errno::ECONNREFUSED), 0);
            }
            NamespaceRoute::External => {}
        }
        let rpc = abi::net::stream::SocketStreams::Duplex;
        let (e, _) = if v6 {
            self.tcp_open_request_v6(owner, rpc, req.req_id, req.trace_id, ip6, port)
        } else {
            self.tcp_open_request(owner, rpc, req.req_id, req.trace_id, ip, port)
        };
        if e != errno(abi::errno::EAGAIN) {
            // No slot or no memory for its rings (EBUSY: only the fact, the
            // libOS picks the Linux answer), or a refusal: no socket was made.
            return (e, 0);
        }
        let Some(idx) =
            self.tcp_find_slot_by_open(owner, req.req_id, req.trace_id, ip, ip6, port, v6)
        else {
            return (errno(abi::errno::EBUSY), 0);
        };
        let sock = SOCKET_BASE + idx as u32;
        self.tcp_slots[idx].sock_id = sock;
        (errno(abi::errno::EINPROGRESS), sock)
    }

    /// How the handshake of socket `sock` stands: zero once connected,
    /// `EINPROGRESS` while it goes on, its error once it failed (the socket
    /// is then gone and its id retired).
    fn connection_tcp_poll(
        &mut self,
        id: u64,
        owner: TcpOwner,
        sock: u32,
        kernel: &mut dyn Kernel,
    ) -> i32 {
        let Some(idx) = self.connection_slot(owner, sock) else {
            return errno(abi::errno::ENOENT);
        };
        match self.tcp_slots[idx].conn.phase {
            TcpPhase::SynSent => errno(abi::errno::EINPROGRESS),
            TcpPhase::Closed if self.tcp_slots[idx].open_req_id.is_some() => {
                let e = tcp_open_closed_errno(&self.tcp_slots[idx]);
                self.tcp_reset_slot(idx);
                kernel.retire(id, sock);
                e
            }
            _ => {
                self.connection_tcp_settle_open(idx);
                0
            }
        }
    }

    /// The application's send on socket `sock`: queued in its send ring,
    /// then sent as the send window allows.
    fn connection_tcp_send(
        &mut self,
        owner: TcpOwner,
        sock: u32,
        payload: &[u8],
    ) -> core::result::Result<usize, i32> {
        let Some(idx) = self.connection_slot(owner, sock) else {
            return Err(errno(abi::errno::ENOTCONN));
        };
        let slot = &mut self.tcp_slots[idx];
        match slot.conn.phase {
            TcpPhase::Established | TcpPhase::CloseWait => {}
            TcpPhase::SynSent => return Err(errno(abi::errno::EAGAIN)),
            _ => return Err(errno(abi::errno::EPIPE)),
        }
        if slot.write_shutdown {
            return Err(errno(abi::errno::EPIPE));
        }
        let stream = slot
            .receive_stream
            .as_mut()
            .ok_or(errno(abi::errno::ENOTCONN))?;
        let taken = stream.client_write(payload)?;
        let now = self.now_ticks();
        self.connection_tcp_settle_open(idx);
        self.drive_stream_writer(idx, now);
        Ok(taken)
    }

    /// The application's receive on socket `idx`, then the receive credit
    /// the room it made opens, when due.
    fn connection_tcp_recv(
        &mut self,
        idx: usize,
        out: &mut [u8],
        peek: bool,
    ) -> core::result::Result<usize, i32> {
        let slot = &mut self.tcp_slots[idx];
        if slot.conn.phase == TcpPhase::SynSent {
            return Err(errno(abi::errno::EAGAIN));
        }
        let stream = slot
            .receive_stream
            .as_mut()
            .ok_or(errno(abi::errno::ENOTCONN))?;
        let got = stream.client_read(out, peek)?;
        if got != 0 && !peek {
            self.connection_tcp_credit(idx);
        }
        Ok(got)
    }

    /// Send the receive credit a read opened, when it is due now.
    fn connection_tcp_credit(&mut self, idx: usize) {
        let slot = &mut self.tcp_slots[idx];
        let receiving = matches!(
            slot.conn.phase,
            TcpPhase::Established | TcpPhase::FinWait1 | TcpPhase::FinWait2
        ) && !slot.conn.fin_recv
            && !slot.read_shutdown;
        let Some(stream) = slot.receive_stream.as_ref().filter(|_| receiving) else {
            return;
        };
        let ack = slot.conn.ack_next;
        let shift = slot.conn.peer_shift.is_some();
        let offered = slot.receive_window.offer(
            ack,
            stream.space() as u32,
            stream.capacity(),
            receive_mss(slot.is_v6),
            crate::proto::tcp::window_limit(shift),
        );
        let (_, offered) = crate::proto::tcp::window_on_wire(offered, shift);
        if slot.window_update_due(offered) {
            let seq = slot.conn.seq_next;
            let _ = self.tcp_send_segment_from_slot(idx, seq, ack, 0x10, &[]);
        }
    }

    /// A finished handshake no longer holds the open's request.
    fn connection_tcp_settle_open(&mut self, idx: usize) {
        let slot = &mut self.tcp_slots[idx];
        if slot.open_req_id.is_some() && slot.conn.phase != TcpPhase::SynSent {
            finish_tcp_open(slot);
        }
    }

    /// The group lets go of socket `idx`: a handshake in progress is
    /// abandoned, a connected stream closes in the background.
    fn connection_tcp_release(&mut self, idx: usize) {
        if let Some(stream) = self.tcp_slots[idx].receive_stream.as_mut() {
            stream.client_release();
        }
        if self.tcp_slots[idx].conn.phase == TcpPhase::SynSent
            || self.tcp_slots[idx].conn.phase == TcpPhase::Closed
        {
            self.tcp_reset_slot(idx);
            return;
        }
        self.connection_tcp_settle_open(idx);
        if self.tcp_begin_release(idx, false) != 0 {
            self.tcp_reset_slot(idx);
        }
    }

    /// No descriptor table holds socket `sock` of connection `id` any more
    /// (stage B4): a TCP socket is let go as a Linux close of its last
    /// descriptor lets it go, a loopback stream closes.
    pub(crate) fn connection_tcp_released(&mut self, id: u64, namespace: u32, sock: u32) {
        if abi::net::is_local_tcp_socket(sock) {
            let _ = self.local_tcp.close(local_owner(id, namespace), sock);
        } else if let Some(idx) = self.connection_slot(TcpOwner::Connection { id, namespace }, sock)
        {
            self.connection_tcp_release(idx);
        }
    }

    /// TCP or loopback socket `sock` of connection `id` as an adoption
    /// reports it (stage B4).
    pub(crate) fn connection_facts(
        &self,
        id: u64,
        namespace: u32,
        sock: u32,
    ) -> Option<abi::net::SocketFactsV1> {
        use abi::net::*;
        if is_local_tcp_socket(sock) {
            return self.local_tcp.facts(local_owner(id, namespace), sock);
        }
        let slot =
            &self.tcp_slots[self.connection_slot(TcpOwner::Connection { id, namespace }, sock)?];
        let phase = match slot.conn.phase {
            TcpPhase::SynSent => SOCKET_PHASE_CONNECTING_V1,
            TcpPhase::Closed if slot.open_req_id.is_some() => SOCKET_PHASE_FAILED_V1,
            _ => SOCKET_PHASE_CONNECTED_V1,
        };
        let mut facts = SocketFactsV1 {
            kind: SOCKET_FACT_LOCAL_SET_V1
                | SOCKET_FACT_PEER_SET_V1
                | if slot.is_v6 { SOCKET_FACT_V6_V1 } else { 0 }
                | if slot.read_shutdown {
                    SOCKET_FACT_SHUT_RD_V1
                } else {
                    0
                }
                | if slot.write_shutdown {
                    SOCKET_FACT_SHUT_WR_V1
                } else {
                    0
                },
            phase,
            local_port: slot.conn.local_port,
            peer_port: slot.conn.remote_port,
            ..SocketFactsV1::default()
        };
        if slot.is_v6 {
            facts.peer_ip = slot.remote_ip6.0;
        } else {
            facts.local_ip[..4].copy_from_slice(&self.net_cfg.ip);
            facts.peer_ip[..4].copy_from_slice(&slot.conn.remote_ip.0);
        }
        Some(facts)
    }

    /// Connection `id` (of net namespace `namespace`) ended: each socket it
    /// holds is let go, its loopback streams too.
    pub(crate) fn connection_tcp_ended(&mut self, id: u64, namespace: u32) {
        for idx in 0..self.tcp_slots.len() {
            let slot = &self.tcp_slots[idx];
            if slot.in_use
                && slot.release.is_none()
                && matches!(slot.owner, TcpOwner::Connection { id: owner, .. } if owner == id)
            {
                self.connection_tcp_release(idx);
            }
        }
        self.local_tcp.release_client(local_owner(id, namespace));
    }

    /// Each TCP and loopback socket of connection `id` with its readiness
    /// (`abi::compat_connection::LEVEL_*_V1`) and a word that changes with
    /// every change of its state (stage B4-2d).
    pub(crate) fn connection_sockets(
        &self,
        id: u64,
        namespace: u32,
        each: &mut dyn FnMut(u32, u32, u64),
    ) {
        use abi::compat_connection::{LEVEL_ERR_V1, LEVEL_HUP_V1, LEVEL_OUT_V1};
        for slot in &self.tcp_slots {
            if !matches!(slot.owner, TcpOwner::Connection { id: owner, .. } if owner == id)
                || !slot.in_use
                || slot.release.is_some()
                || slot.sock_id < SOCKET_BASE
            {
                continue;
            }
            let levels = match slot.conn.phase {
                TcpPhase::SynSent => 0,
                // The handshake failed: poll reports it until the open's
                // answer takes the error.
                TcpPhase::Closed if slot.open_req_id.is_some() => {
                    LEVEL_OUT_V1 | LEVEL_ERR_V1 | LEVEL_HUP_V1
                }
                _ => slot
                    .receive_stream
                    .as_ref()
                    .map_or(LEVEL_ERR_V1 | LEVEL_HUP_V1, |stream| {
                        stream.client_levels(slot.write_shutdown)
                    }),
            };
            each(slot.sock_id, levels, signature(slot));
        }
        self.local_tcp.connection_sockets(id, namespace, each);
    }

    /// Diagnostic (stage B4-2d): each TCP socket of connection `id` as
    /// `sock:phase:levels:readable:room:queued`, appended to `out`.
    pub(crate) fn connection_detail(&self, id: u64, out: &mut alloc::string::String) {
        use core::fmt::Write;
        for slot in &self.tcp_slots {
            if !matches!(slot.owner, TcpOwner::Connection { id: owner, .. } if owner == id)
                || !slot.in_use
            {
                continue;
            }
            let (readable, room, queued) = slot.receive_stream.as_ref().map_or((0, 0, 0), |s| {
                let (avail, end, space) = s.client_counts();
                (avail | (end as usize) << 31, space, s.queued_to_send())
            });
            let levels = match slot.conn.phase {
                TcpPhase::SynSent => 0,
                _ => slot
                    .receive_stream
                    .as_ref()
                    .map_or(0xffff, |s| s.client_levels(slot.write_shutdown)),
            };
            let _ = write!(
                out,
                " {:x}:{}:{:x}:{:x}:{}:{}{}",
                slot.sock_id,
                slot.conn.phase as u8,
                levels,
                readable,
                room,
                queued,
                if slot.release.is_some() { "r" } else { "" }
            );
        }
    }
}
