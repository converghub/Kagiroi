#[cfg(not(any(test, target_arch = "wasm32")))]
use crate::serial_println;
#[cfg(not(target_arch = "wasm32"))]
use abi::klog2::KlogEventId;
use abi::klog2::{ActorId, KlogNetworkSocketLossV1};
use heapless::Deque;

pub(crate) const NET_SOCK_MAX_SOCKETS: usize = abi::net::NET_SOCK_STATE_MAX_SOCKETS;
pub(crate) const NET_SOCK_RXQ_CAP: usize = abi::net::NET_SOCK_RXQ_CAP;
const NET_SOCK_TCP_LOOPBACK_SLOTS: usize = abi::net::NET_SOCK_TCP_LOOPBACK_SLOTS;
const NET_SOCK_TCP_LOOPBACK_SOCK_ID_BASE: u32 = 0x8000_0000;
const NET_SOCK_EPHEMERAL_PORT_FIRST: u16 = 49152;
const NET_SOCK_EPHEMERAL_PORT_LAST: u16 = 65535;
/// Ephemeral ports of a network connection's sockets (stage B4-2b): Linux's
/// default local range below the v1 slots' range, so a connection never
/// picks a port a v1 slot may pick.
const CONNECTION_EPHEMERAL_PORT_FIRST: u16 = 32768;
const CONNECTION_EPHEMERAL_PORT_LAST: u16 = NET_SOCK_EPHEMERAL_PORT_FIRST - 1;
/// Ephemeral ports tried before a connection's socket gives up (`EADDRINUSE`).
const CONNECTION_PORT_ATTEMPTS: usize = 64;
/// Bytes of whole datagrams one socket of a network connection keeps
/// unread (stage B4-2c); the oldest is dropped past it, as a full Linux
/// receive buffer drops.
pub(crate) const CONNECTION_RX_BYTES: usize = 256 * 1024;

/// A datagram kept whole for a socket of a network connection (stage B4-2c):
/// its bytes are never cut to the inline RPC payload.
pub(crate) struct WholeDatagram {
    pub(crate) v6: bool,
    pub(crate) src_ip: [u8; 16],
    pub(crate) src_port: u16,
    pub(crate) bytes: alloc::vec::Vec<u8>,
}
const NET_SOCK_QUEUE_KIND_RX: u16 = 1;
const NET_SOCK_LOSS_REASON_RXQ_OVERFLOW: u32 = 1;

pub(crate) const fn xchan2_endpoint(
    trace_id: u128,
    doorbell_res_id: u32,
    lease_res_id: u32,
) -> libos_common::xchan2::XChan2EndpointV1 {
    libos_common::xchan2::net_socket_v1_endpoint(trace_id, doorbell_res_id, lease_res_id)
}

#[derive(Clone, Copy)]
pub(crate) struct UdpSockDatagram {
    pub(crate) is_v6: bool,
    pub(crate) src_ip: [u8; 4],
    pub(crate) src_ip6: [u8; 16],
    pub(crate) src_port: u16,
    pub(crate) len: u16,
    pub(crate) payload: [u8; abi::net::NET_SOCK_MAX_PAYLOAD],
}

impl UdpSockDatagram {
    fn new_v4(src_ip: [u8; 4], src_port: u16, payload: &[u8]) -> Self {
        let mut out = Self {
            is_v6: false,
            src_ip,
            src_ip6: [0; 16],
            src_port,
            len: 0,
            payload: [0; abi::net::NET_SOCK_MAX_PAYLOAD],
        };
        let n = payload.len().min(abi::net::NET_SOCK_MAX_PAYLOAD);
        out.len = n as u16;
        out.payload[..n].copy_from_slice(&payload[..n]);
        out
    }

    fn new_v6(src_ip: [u8; 16], src_port: u16, payload: &[u8]) -> Self {
        let mut out = Self {
            is_v6: true,
            src_ip: [0; 4],
            src_ip6: src_ip,
            src_port,
            len: 0,
            payload: [0; abi::net::NET_SOCK_MAX_PAYLOAD],
        };
        let n = payload.len().min(abi::net::NET_SOCK_MAX_PAYLOAD);
        out.len = n as u16;
        out.payload[..n].copy_from_slice(&payload[..n]);
        out
    }
}

pub(crate) struct NetSockSlot {
    in_use: bool,
    pub(crate) local_port: u16,
    pub(crate) ipv6: bool,
    pub(crate) rxq: Deque<UdpSockDatagram, NET_SOCK_RXQ_CAP>,
    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) datagrams: Option<crate::virtio::DatagramQueue<'static>>,
    /// Whole datagrams of a network connection's socket, and their bytes.
    pub(crate) whole: alloc::collections::VecDeque<WholeDatagram>,
    whole_bytes: usize,
    /// Whole datagrams queued so far (wrapping): a change is a new datagram.
    whole_seq: u64,
}

impl NetSockSlot {
    fn new() -> Self {
        Self {
            in_use: false,
            local_port: 0,
            ipv6: false,
            rxq: Deque::new(),
            #[cfg(not(target_arch = "wasm32"))]
            datagrams: None,
            whole: alloc::collections::VecDeque::new(),
            whole_bytes: 0,
            whole_seq: 0,
        }
    }

    fn clear_whole(&mut self) {
        self.whole = alloc::collections::VecDeque::new();
        self.whole_bytes = 0;
    }

    /// The oldest whole datagram, taken.
    pub(crate) fn take_whole(&mut self) -> Option<WholeDatagram> {
        let datagram = self.whole.pop_front()?;
        self.whole_bytes -= datagram.bytes.len();
        Some(datagram)
    }
}

pub(crate) struct TcpLoopbackSlot {
    in_use: bool,
    recv_len: u16,
    recv_buf: [u8; abi::net::NET_SOCK_MAX_PAYLOAD],
}

impl TcpLoopbackSlot {
    fn new() -> Self {
        Self {
            in_use: false,
            recv_len: 0,
            recv_buf: [0; abi::net::NET_SOCK_MAX_PAYLOAD],
        }
    }
}

pub(crate) struct NetSockState {
    pub(crate) client_pid: u32,
    pub(crate) net_ns: u32,
    slots: [NetSockSlot; NET_SOCK_MAX_SOCKETS],
    tcp_loopback: [TcpLoopbackSlot; NET_SOCK_TCP_LOOPBACK_SLOTS],
    /// The first and last ephemeral port this client picks from.
    ephemeral: (u16, u16),
    /// A network connection's client (stage B4-2b, B4-2c): its own port
    /// range, and datagrams kept whole.
    connection: bool,
    next_ephemeral_port: u16,
    loss_seq: u64,
    last_socket_loss: Option<KlogNetworkSocketLossV1>,
}

impl NetSockState {
    pub(crate) fn new() -> Self {
        Self {
            client_pid: 0,
            net_ns: 0,
            slots: core::array::from_fn(|_| NetSockSlot::new()),
            tcp_loopback: core::array::from_fn(|_| TcpLoopbackSlot::new()),
            ephemeral: (NET_SOCK_EPHEMERAL_PORT_FIRST, NET_SOCK_EPHEMERAL_PORT_LAST),
            connection: false,
            next_ephemeral_port: NET_SOCK_EPHEMERAL_PORT_FIRST,
            loss_seq: 0,
            last_socket_loss: None,
        }
    }

    /// Make this the client state of a network connection (stage B4-2b,
    /// B4-2c): its ephemeral ports come from a range of their own and its
    /// datagrams are kept whole. (Set in place: the state is too large for
    /// another copy on the stack.)
    pub(crate) fn use_connection_ports(&mut self) {
        self.ephemeral = (
            CONNECTION_EPHEMERAL_PORT_FIRST,
            CONNECTION_EPHEMERAL_PORT_LAST,
        );
        self.next_ephemeral_port = CONNECTION_EPHEMERAL_PORT_FIRST;
        self.connection = true;
    }

    /// Whether this is a network connection's client (`use_connection_ports`).
    pub(crate) fn is_connection(&self) -> bool {
        self.connection
    }

    pub(crate) fn set_client_identity(&mut self, client_pid: u32, ns: u32) {
        if self.client_pid == client_pid && self.net_ns == ns {
            return;
        }
        self.client_pid = client_pid;
        self.net_ns = ns;
        for slot in self.slots.iter_mut() {
            slot.in_use = false;
            slot.local_port = 0;
            slot.ipv6 = false;
            slot.rxq.clear();
            slot.clear_whole();
            #[cfg(not(target_arch = "wasm32"))]
            {
                slot.datagrams = None;
            }
        }
        for slot in self.tcp_loopback.iter_mut() {
            slot.in_use = false;
            slot.recv_len = 0;
        }
        self.last_socket_loss = None;
    }

    pub(crate) fn set_net_namespace(&mut self, ns: u32) {
        self.set_client_identity(self.client_pid, ns);
    }

    fn tcp_loopback_slot_index(sock_id: u32) -> Option<usize> {
        if sock_id < NET_SOCK_TCP_LOOPBACK_SOCK_ID_BASE {
            return None;
        }
        let idx = sock_id - NET_SOCK_TCP_LOOPBACK_SOCK_ID_BASE;
        let idx = idx as usize;
        if idx < NET_SOCK_TCP_LOOPBACK_SLOTS {
            Some(idx)
        } else {
            None
        }
    }

    pub(crate) fn is_tcp_loopback_sock_id(&self, sock_id: u32) -> bool {
        Self::tcp_loopback_slot_index(sock_id).is_some()
    }

    pub(crate) fn tcp_loopback_alloc(&mut self) -> core::result::Result<u32, i32> {
        for (idx, slot) in self.tcp_loopback.iter_mut().enumerate() {
            if slot.in_use {
                continue;
            }
            slot.in_use = true;
            slot.recv_len = 0;
            return Ok(NET_SOCK_TCP_LOOPBACK_SOCK_ID_BASE + idx as u32);
        }
        Err(-(abi::errno::EBUSY as i32))
    }

    pub(crate) fn tcp_loopback_send(
        &mut self,
        sock_id: u32,
        payload: &[u8],
    ) -> core::result::Result<(), i32> {
        let Some(idx) = Self::tcp_loopback_slot_index(sock_id) else {
            return Err(-(abi::errno::ENOENT as i32));
        };
        let slot = &mut self.tcp_loopback[idx];
        if !slot.in_use {
            return Err(-(abi::errno::ENOENT as i32));
        }
        if slot.recv_len != 0 {
            return Err(-(abi::errno::EAGAIN as i32));
        }
        let len = payload.len().min(abi::net::NET_SOCK_MAX_PAYLOAD);
        slot.recv_buf[..len].copy_from_slice(&payload[..len]);
        slot.recv_len = len as u16;
        Ok(())
    }

    pub(crate) fn tcp_loopback_recv(
        &mut self,
        sock_id: u32,
        out: &mut [u8],
        peek: bool,
    ) -> core::result::Result<usize, i32> {
        let Some(idx) = Self::tcp_loopback_slot_index(sock_id) else {
            return Err(-(abi::errno::ENOENT as i32));
        };
        let slot = &mut self.tcp_loopback[idx];
        if !slot.in_use {
            return Err(-(abi::errno::ENOENT as i32));
        }
        if slot.recv_len == 0 {
            return Err(-(abi::errno::EAGAIN as i32));
        }
        let len = (slot.recv_len as usize).min(out.len());
        out[..len].copy_from_slice(&slot.recv_buf[..len]);
        if !peek {
            let end = slot.recv_len as usize;
            slot.recv_buf.copy_within(len..end, 0);
            slot.recv_len -= len as u16;
        }
        Ok(len)
    }

    pub(crate) fn tcp_loopback_close(&mut self, sock_id: u32) -> core::result::Result<(), i32> {
        let Some(idx) = Self::tcp_loopback_slot_index(sock_id) else {
            return Err(-(abi::errno::ENOENT as i32));
        };
        let slot = &mut self.tcp_loopback[idx];
        if !slot.in_use {
            return Err(-(abi::errno::ENOENT as i32));
        }
        slot.in_use = false;
        slot.recv_len = 0;
        Ok(())
    }

    #[cfg(any(test, target_arch = "wasm32"))]
    pub(crate) fn bind_udp4_exclusive(&mut self, port: u16) -> core::result::Result<u32, i32> {
        if port != 0
            && self
                .slots
                .iter()
                .any(|slot| slot.in_use && !slot.ipv6 && slot.local_port == port)
        {
            return Err(-(abi::errno::EADDRINUSE as i32));
        }
        self.alloc_socket(port)
    }

    pub(crate) fn alloc_socket(&mut self, local_port: u16) -> core::result::Result<u32, i32> {
        self.alloc_socket_inner(local_port, false)
    }

    pub(crate) fn alloc_socket_v6(&mut self, local_port: u16) -> core::result::Result<u32, i32> {
        self.alloc_socket_inner(local_port, true)
    }

    /// The socket a UDP Send uses. sock_id 0 is the implicit bind of a
    /// never-bound Linux socket: an ephemeral socket is created for this Send
    /// and `created` tells the caller to answer its id, or to release it when
    /// the Send fails (the bind happens only together with a delivered Send).
    pub(crate) fn send_socket(
        &mut self,
        sock_id: u32,
        ipv6: bool,
    ) -> core::result::Result<(u32, bool), i32> {
        if sock_id != 0 {
            let slot = self
                .slot_mut_by_sock_id(sock_id)
                .ok_or(-(abi::errno::ENOENT as i32))?;
            if slot.ipv6 != ipv6 {
                return Err(-(abi::errno::EAFNOSUPPORT as i32));
            }
            return Ok((sock_id, false));
        }
        self.alloc_socket_inner(0, ipv6)
            .map(|sock_id| (sock_id, true))
    }

    /// Completes `send_socket`: answers a created socket on success and
    /// releases it on failure. Returns the response (sock_id, local_port).
    pub(crate) fn finish_udp_send(
        &mut self,
        sock_id: u32,
        created: bool,
        errno: i32,
    ) -> (u32, u16) {
        if !created {
            return (0, 0);
        }
        if errno != 0 {
            let _ = self.release_socket(sock_id);
            return (0, 0);
        }
        let port = self
            .slot_mut_by_sock_id(sock_id)
            .map_or(0, |slot| slot.local_port);
        (sock_id, port)
    }

    pub(crate) fn release_socket(&mut self, sock_id: u32) -> core::result::Result<(), i32> {
        let idx = sock_id.checked_sub(1).ok_or(-(abi::errno::ENOENT as i32))? as usize;
        let Some(slot) = self.slots.get_mut(idx) else {
            return Err(-(abi::errno::ENOENT as i32));
        };
        if !slot.in_use {
            return Err(-(abi::errno::ENOENT as i32));
        }
        slot.in_use = false;
        slot.local_port = 0;
        slot.ipv6 = false;
        slot.rxq.clear();
        slot.clear_whole();
        #[cfg(not(target_arch = "wasm32"))]
        {
            slot.datagrams = None;
        }
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn direct_datagram(
        &self,
        id: u32,
    ) -> Option<&crate::virtio::DatagramQueue<'static>> {
        self.slots
            .get(id.checked_sub(1)? as usize)?
            .datagrams
            .as_ref()
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn release_datagram(
        &mut self,
        id: u32,
        epoch: u64,
    ) -> core::result::Result<(), i32> {
        match self.direct_datagram(id) {
            Some(queue) if queue.epoch() != epoch => {
                if epoch == 0 {
                    return Err(-(abi::errno::ESTALE as i32));
                }
                return Ok(());
            }
            None if epoch != 0 => return Ok(()),
            _ => {}
        }
        self.release_socket(id)
    }

    #[cfg(not(target_arch = "wasm32"))]
    pub(crate) fn reap_datagrams(&mut self) {
        for idx in 0..self.slots.len() {
            if self.slots[idx]
                .datagrams
                .as_ref()
                .is_some_and(|q| q.reader_gone())
            {
                let _ = self.release_socket(idx as u32 + 1);
            }
        }
    }

    fn alloc_socket_inner(
        &mut self,
        local_port: u16,
        ipv6: bool,
    ) -> core::result::Result<u32, i32> {
        let local_port = if local_port == 0 {
            self.allocate_ephemeral_port(ipv6)?
        } else {
            local_port
        };
        for (idx, slot) in self.slots.iter().enumerate() {
            if slot.in_use && slot.local_port == local_port && slot.ipv6 == ipv6 {
                return Ok((idx as u32) + 1);
            }
        }
        for (idx, slot) in self.slots.iter_mut().enumerate() {
            if slot.in_use {
                continue;
            }
            slot.in_use = true;
            slot.local_port = local_port;
            slot.ipv6 = ipv6;
            slot.rxq.clear();
            return Ok((idx as u32) + 1);
        }
        Err(-(abi::errno::EBUSY as i32))
    }

    /// A socket of a network connection (stage B4-2b) on `local_port`, or on
    /// an ephemeral port when it is zero, that no other client holds
    /// (`taken`): the connections and the NIC's clients share one port
    /// space. A port this client holds already is in use too.
    pub(crate) fn alloc_socket_unshared(
        &mut self,
        local_port: u16,
        ipv6: bool,
        taken: impl Fn(u16, bool) -> bool,
    ) -> core::result::Result<u32, i32> {
        let held = |state: &Self, port| {
            state
                .slots
                .iter()
                .any(|slot| slot.in_use && slot.local_port == port && slot.ipv6 == ipv6)
        };
        if local_port != 0 {
            if held(self, local_port) || taken(local_port, ipv6) {
                return Err(-(abi::errno::EADDRINUSE as i32));
            }
            return self.alloc_socket_inner(local_port, ipv6);
        }
        for _ in 0..CONNECTION_PORT_ATTEMPTS {
            let port = self.allocate_ephemeral_port(ipv6)?;
            if !taken(port, ipv6) {
                return self.alloc_socket_inner(port, ipv6);
            }
        }
        Err(-(abi::errno::EADDRINUSE as i32))
    }

    fn allocate_ephemeral_port(&mut self, ipv6: bool) -> core::result::Result<u16, i32> {
        let (first, last) = self.ephemeral;
        let range_len = u32::from(last - first) + 1;
        for _ in 0..range_len {
            let candidate = self.next_ephemeral_port;
            self.next_ephemeral_port = if candidate >= last || candidate < first {
                first
            } else {
                candidate + 1
            };
            if self
                .slots
                .iter()
                .any(|slot| slot.in_use && slot.local_port == candidate && slot.ipv6 == ipv6)
            {
                continue;
            }
            return Ok(candidate);
        }
        Err(-(abi::errno::EADDRINUSE as i32))
    }

    pub(crate) fn slot_mut_by_sock_id(&mut self, sock_id: u32) -> Option<&mut NetSockSlot> {
        let idx = sock_id.checked_sub(1)? as usize;
        let slot = self.slots.get_mut(idx)?;
        if !slot.in_use {
            return None;
        }
        Some(slot)
    }

    fn next_loss_seq(&mut self) -> u64 {
        self.loss_seq = self.loss_seq.saturating_add(1);
        self.loss_seq
    }

    fn record_socket_rxq_overflow(
        &mut self,
        sock_id: u32,
        local_port: u16,
        dropped_bytes: u32,
        drop_seq: u64,
    ) {
        let payload = KlogNetworkSocketLossV1 {
            service_id: ActorId::NetworkOS as u32,
            sock_id,
            local_port,
            queue_kind: NET_SOCK_QUEUE_KIND_RX,
            queue_depth: NET_SOCK_RXQ_CAP as u16,
            queue_capacity: NET_SOCK_RXQ_CAP as u16,
            dropped_datagrams: 1,
            dropped_bytes,
            first_drop_seq: drop_seq,
            last_drop_seq: drop_seq,
            reason: NET_SOCK_LOSS_REASON_RXQ_OVERFLOW,
        };
        self.last_socket_loss = Some(payload);
        #[cfg(not(target_arch = "wasm32"))]
        crate::trace::emit_network_socket_loss(KlogEventId::NetworkSocketRxQueueOverflow, &payload);
        #[cfg(not(any(test, target_arch = "wasm32")))]
        serial_println!(
            "[NET][sock] rxq full port={} evict oldest dropped_bytes={} seq={}",
            local_port,
            dropped_bytes,
            drop_seq
        );
    }

    #[cfg(test)]
    fn last_socket_loss(&self) -> Option<KlogNetworkSocketLossV1> {
        self.last_socket_loss
    }

    /// Keep a datagram whole for socket `idx` of a network connection; past
    /// `CONNECTION_RX_BYTES` the oldest ones go (recorded as a loss).
    fn push_whole(
        &mut self,
        idx: usize,
        v6: bool,
        src_ip: [u8; 16],
        src_port: u16,
        payload: &[u8],
    ) {
        let mut bytes = alloc::vec::Vec::new();
        if bytes.try_reserve_exact(payload.len()).is_err()
            || self.slots[idx].whole.try_reserve(1).is_err()
        {
            let loss = self.next_loss_seq();
            let port = self.slots[idx].local_port;
            self.record_socket_rxq_overflow(idx as u32 + 1, port, payload.len() as u32, loss);
            return;
        }
        bytes.extend_from_slice(payload);
        let mut dropped = 0usize;
        {
            let slot = &mut self.slots[idx];
            while slot.whole_bytes + bytes.len() > CONNECTION_RX_BYTES {
                let Some(old) = slot.take_whole() else {
                    break;
                };
                dropped += old.bytes.len();
            }
            slot.whole_bytes += bytes.len();
            slot.whole_seq = slot.whole_seq.wrapping_add(1);
            slot.whole.push_back(WholeDatagram {
                v6,
                src_ip,
                src_port,
                bytes,
            });
        }
        if dropped != 0 {
            let loss = self.next_loss_seq();
            let port = self.slots[idx].local_port;
            self.record_socket_rxq_overflow(idx as u32 + 1, port, dropped as u32, loss);
        }
    }

    /// Each socket of a network connection's state (stage B4-2d): its id,
    /// whether a whole datagram waits, and a word that changes with every
    /// datagram queued.
    pub(crate) fn connection_sockets(&self, mut each: impl FnMut(u32, bool, u64)) {
        for (idx, slot) in self.slots.iter().enumerate() {
            if slot.in_use {
                each(idx as u32 + 1, !slot.whole.is_empty(), slot.whole_seq);
            }
        }
    }

    /// The socket a datagram to local port `port` reaches (`ingest_udp4` and
    /// `ingest_udp6` deliver to the first such socket).
    pub(crate) fn datagram_receiver(&self, port: u16, ipv6: bool) -> Option<u32> {
        self.slots
            .iter()
            .position(|slot| slot.in_use && slot.local_port == port && slot.ipv6 == ipv6)
            .map(|idx| idx as u32 + 1)
    }

    pub(crate) fn ingest_udp4(
        &mut self,
        dst_port: u16,
        src_ip: [u8; 4],
        src_port: u16,
        payload: &[u8],
    ) -> bool {
        self.ingest_udp4_with_sock_id(dst_port, src_ip, src_port, payload)
            .is_some()
    }

    pub(crate) fn ingest_udp4_with_sock_id(
        &mut self,
        dst_port: u16,
        src_ip: [u8; 4],
        src_port: u16,
        payload: &[u8],
    ) -> Option<u32> {
        for idx in 0..self.slots.len() {
            if !self.slots[idx].in_use
                || self.slots[idx].local_port != dst_port
                || self.slots[idx].ipv6
            {
                continue;
            }
            let sock_id = (idx as u32) + 1;
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(queue) = self.slots[idx].datagrams.as_mut() {
                if !queue.enqueue_datagram(
                    abi::net::stream::datagram::Peer::v4(src_ip, src_port),
                    payload,
                ) {
                    let loss = self.next_loss_seq();
                    self.record_socket_rxq_overflow(sock_id, dst_port, payload.len() as u32, loss);
                }
                return Some(sock_id);
            }
            if self.connection {
                let mut ip = [0; 16];
                ip[..4].copy_from_slice(&src_ip);
                self.push_whole(idx, false, ip, src_port, payload);
                return Some(sock_id);
            }
            let drop_seq = if self.slots[idx].rxq.is_full() {
                Some(self.next_loss_seq())
            } else {
                None
            };
            let mut dropped_bytes = 0;
            {
                let slot = &mut self.slots[idx];
                if drop_seq.is_some() {
                    dropped_bytes = slot.rxq.pop_front().map(|dat| dat.len as u32).unwrap_or(0);
                }
                let dat = UdpSockDatagram::new_v4(src_ip, src_port, payload);
                let _ = slot.rxq.push_back(dat);
            }
            if let Some(seq) = drop_seq {
                self.record_socket_rxq_overflow(sock_id, dst_port, dropped_bytes, seq);
            }
            return Some(sock_id);
        }
        None
    }

    pub(crate) fn ingest_udp6(
        &mut self,
        dst_port: u16,
        src_ip: [u8; 16],
        src_port: u16,
        payload: &[u8],
    ) -> bool {
        self.ingest_udp6_with_sock_id(dst_port, src_ip, src_port, payload)
            .is_some()
    }

    pub(crate) fn ingest_udp6_with_sock_id(
        &mut self,
        dst_port: u16,
        src_ip: [u8; 16],
        src_port: u16,
        payload: &[u8],
    ) -> Option<u32> {
        for idx in 0..self.slots.len() {
            if !self.slots[idx].in_use
                || self.slots[idx].local_port != dst_port
                || !self.slots[idx].ipv6
            {
                continue;
            }
            let sock_id = (idx as u32) + 1;
            #[cfg(not(target_arch = "wasm32"))]
            if let Some(queue) = self.slots[idx].datagrams.as_mut() {
                if !queue.enqueue_datagram(
                    abi::net::stream::datagram::Peer::v6(src_ip, src_port),
                    payload,
                ) {
                    let loss = self.next_loss_seq();
                    self.record_socket_rxq_overflow(sock_id, dst_port, payload.len() as u32, loss);
                }
                return Some(sock_id);
            }
            if self.connection {
                self.push_whole(idx, true, src_ip, src_port, payload);
                return Some(sock_id);
            }
            let drop_seq = if self.slots[idx].rxq.is_full() {
                Some(self.next_loss_seq())
            } else {
                None
            };
            let mut dropped_bytes = 0;
            {
                let slot = &mut self.slots[idx];
                if drop_seq.is_some() {
                    dropped_bytes = slot.rxq.pop_front().map(|dat| dat.len as u32).unwrap_or(0);
                }
                let dat = UdpSockDatagram::new_v6(src_ip, src_port, payload);
                let _ = slot.rxq.push_back(dat);
            }
            if let Some(seq) = drop_seq {
                self.record_socket_rxq_overflow(sock_id, dst_port, dropped_bytes, seq);
            }
            return Some(sock_id);
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn implicit_ipv6_bind_retains_its_family_and_rolls_back_a_failed_send() {
        let mut state = NetSockState::new();
        let (id, created) = state.send_socket(0, true).unwrap();
        assert!(created);
        assert!(state.slot_mut_by_sock_id(id).unwrap().ipv6);
        assert_eq!(
            state.send_socket(id, false),
            Err(-(abi::errno::EAFNOSUPPORT as i32))
        );
        assert_eq!(state.send_socket(id, true), Ok((id, false)));
        assert_eq!(state.finish_udp_send(id, true, -1), (0, 0));
        assert!(state.slot_mut_by_sock_id(id).is_none());
    }

    #[test]
    fn exclusive_udp_bind_cannot_adopt_another_socket() {
        let mut net = NetSockState::new();
        let a = net.bind_udp4_exclusive(4000).unwrap();
        assert_eq!(
            net.bind_udp4_exclusive(4000),
            Err(-(abi::errno::EADDRINUSE as i32))
        );
        let b = net.bind_udp4_exclusive(0).unwrap();
        assert_ne!(a, b);
        net.release_socket(a).unwrap();
        assert!(net.bind_udp4_exclusive(4000).is_ok());
    }

    #[test]
    fn set_client_identity_resets_slots_when_client_pid_changes() {
        let mut state = NetSockState::new();
        state.set_client_identity(7, 0x44);
        let sock_id = state.alloc_socket(1234).expect("alloc socket");
        assert!(state.slot_mut_by_sock_id(sock_id).is_some());

        state.set_client_identity(8, 0x44);

        assert!(state.slot_mut_by_sock_id(sock_id).is_none());
        assert_eq!(state.client_pid, 8);
        assert_eq!(state.net_ns, 0x44);
    }

    #[test]
    fn send_with_socket_zero_binds_only_together_with_a_delivered_send() {
        let mut state = NetSockState::new();
        state.set_client_identity(7, 0x44);
        let bound = state.alloc_socket(1234).expect("alloc bound");
        assert_eq!(state.send_socket(bound, false), Ok((bound, false)));
        assert_eq!(state.finish_udp_send(bound, false, 0), (0, 0));

        let (created, implicit) = state.send_socket(0, false).expect("implicit bind");
        assert!(implicit && created != bound);
        assert_eq!(
            state.finish_udp_send(created, true, 0),
            (created, NET_SOCK_EPHEMERAL_PORT_FIRST)
        );
        assert!(state.slot_mut_by_sock_id(created).is_some());

        // A failed Send leaves no socket behind and answers no id.
        let (failed, _) = state.send_socket(0, false).expect("implicit bind");
        assert_eq!(state.finish_udp_send(failed, true, -1), (0, 0));
        assert!(state.slot_mut_by_sock_id(failed).is_none());
    }

    #[test]
    fn udp_ephemeral_bind_allocates_networkos_owned_port() {
        let mut state = NetSockState::new();
        state.set_client_identity(7, 0x44);

        let first = state.alloc_socket(0).expect("alloc first ephemeral");
        let second = state.alloc_socket(0).expect("alloc second ephemeral");

        let first_slot = state
            .slot_mut_by_sock_id(first)
            .expect("first ephemeral slot");
        assert_eq!(first_slot.local_port, NET_SOCK_EPHEMERAL_PORT_FIRST);
        assert!(!first_slot.ipv6);

        let second_slot = state
            .slot_mut_by_sock_id(second)
            .expect("second ephemeral slot");
        assert_eq!(second_slot.local_port, NET_SOCK_EPHEMERAL_PORT_FIRST + 1);
        assert!(!second_slot.ipv6);
    }

    #[test]
    fn udp_ephemeral_bind_keeps_ipv4_and_ipv6_namespaces_separate() {
        let mut state = NetSockState::new();
        state.set_client_identity(7, 0x44);

        let v4 = state.alloc_socket(0).expect("alloc v4 ephemeral");
        let v6 = state
            .alloc_socket_v6(NET_SOCK_EPHEMERAL_PORT_FIRST)
            .expect("explicit v6 may share numeric port with v4");

        assert_eq!(
            state.slot_mut_by_sock_id(v4).expect("v4 slot").local_port,
            NET_SOCK_EPHEMERAL_PORT_FIRST
        );
        let v6_slot = state.slot_mut_by_sock_id(v6).expect("v6 slot");
        assert_eq!(v6_slot.local_port, NET_SOCK_EPHEMERAL_PORT_FIRST);
        assert!(v6_slot.ipv6);
    }

    #[test]
    fn udp_release_socket_reuses_slot_for_future_ephemeral_bind() {
        let mut state = NetSockState::new();
        state.set_client_identity(7, 0x44);

        let first = state.alloc_socket(0).expect("alloc first ephemeral");
        let first_port = state
            .slot_mut_by_sock_id(first)
            .expect("first slot")
            .local_port;

        state.release_socket(first).expect("release socket");

        let second = state.alloc_socket(0).expect("alloc after release");
        let second_slot = state.slot_mut_by_sock_id(second).expect("second slot");
        assert_eq!(second, first);
        assert_ne!(second_slot.local_port, 0);
        assert_ne!(second_slot.local_port, first_port);
    }

    #[test]
    fn udp_release_socket_rejects_unknown_or_repeated_release() {
        let mut state = NetSockState::new();
        state.set_client_identity(7, 0x44);

        assert_eq!(state.release_socket(1), Err(-(abi::errno::ENOENT as i32)));

        let sock_id = state.alloc_socket(0).expect("alloc ephemeral");
        state.release_socket(sock_id).expect("release socket");
        assert_eq!(
            state.release_socket(sock_id),
            Err(-(abi::errno::ENOENT as i32))
        );
    }

    #[test]
    fn udp4_rxq_overflow_records_structured_loss() {
        let mut state = NetSockState::new();
        state.set_client_identity(7, 0x44);
        let sock_id = state.alloc_socket(1234).expect("alloc socket");

        for n in 0..NET_SOCK_RXQ_CAP {
            assert!(state.ingest_udp4(1234, [10, 0, 2, 2], 11000, &[n as u8]));
        }
        assert!(state.last_socket_loss().is_none());

        assert!(state.ingest_udp4(1234, [10, 0, 2, 2], 11000, &[0xaa, 0xbb]));
        let loss = state.last_socket_loss().expect("structured loss");
        assert_eq!(loss.service_id, ActorId::NetworkOS as u32);
        assert_eq!(loss.sock_id, sock_id);
        assert_eq!(loss.local_port, 1234);
        assert_eq!(loss.queue_kind, NET_SOCK_QUEUE_KIND_RX);
        assert_eq!(loss.queue_depth, NET_SOCK_RXQ_CAP as u16);
        assert_eq!(loss.queue_capacity, NET_SOCK_RXQ_CAP as u16);
        assert_eq!(loss.dropped_datagrams, 1);
        assert_eq!(loss.dropped_bytes, 1);
        assert_eq!(loss.first_drop_seq, 1);
        assert_eq!(loss.last_drop_seq, 1);
        assert_eq!(loss.reason, NET_SOCK_LOSS_REASON_RXQ_OVERFLOW);
    }
}
