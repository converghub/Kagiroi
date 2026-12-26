use super::*;

pub(super) struct LocalWait {
    owner: LocalClient,
    op: abi::net::NetSockOpcode,
    request: NetSockRpcMsg,
}

#[derive(Clone, Copy)]
pub(super) struct LingerWait {
    owner: LocalClient,
    socket: u32,
    epoch: u64,
    req_id: u64,
    trace_id: u64,
    start: u64,
    duration: u64,
}

impl LingerWait {
    pub(super) fn deadline(&self) -> u64 {
        self.start.saturating_add(self.duration)
    }

    fn wire_finished(&self, idx: usize, slot: Option<&TcpSlot>) -> bool {
        !slot.is_some_and(|slot| {
            slot.in_use
                && slot.owner == TcpOwner::V1(idx)
                && slot.sock_id == self.socket
                && (self.epoch == 0
                    || slot
                        .receive_stream
                        .as_ref()
                        .is_some_and(|r| r.epoch() == self.epoch))
                && !matches!(slot.conn.phase, TcpPhase::FinWait2 | TcpPhase::Closed)
        })
    }
}

fn close_metadata(req: &NetSockRpcMsg) -> (abi::net::stream::LingerValue, u64) {
    if req.payload_len != 16 {
        return (Default::default(), 0);
    }
    (
        abi::net::stream::LingerValue(req.payload[..8].try_into().unwrap()),
        u64::from_le_bytes(req.payload[8..16].try_into().unwrap()),
    )
}

pub(super) fn linger_duration(value: abi::net::stream::LingerValue) -> Option<u64> {
    if !value.enabled() || value.seconds() == 0 {
        return None;
    }
    Some(if value.seconds() < 0 {
        i64::MAX as u64
    } else {
        value.seconds() as u64 * SCHED_HZ
    })
}

pub(super) struct LocalStream {
    pub(super) bank: usize,
    owner: LocalClient,
    id: u32,
    ring: stream_rx::ReceiveStream<'static>,
    closing: bool,
    sent_fin: bool,
    received_fin: bool,
}

impl VirtioNet {
    fn local_owner(&self, idx: usize) -> LocalClient {
        let state = &self.sock_state_v1[idx];
        LocalClient {
            pid: state.client_pid,
            namespace: state.net_ns,
            connection: 0,
        }
    }

    pub(super) fn notify_local_reader(&mut self, owner: LocalClient, id: u32) {
        if let Some(idx) = self
            .sock_state_v1
            .iter()
            .position(|s| s.client_pid == owner.pid && s.net_ns == owner.namespace)
            && let Some(ipc) = self.sock_ipc_v1.get_mut(idx)
            && ipc.publish_rx_ready_sock_id(id).is_ok()
            && let Ok(bell) = ipc.try_load_resp_doorbell()
        {
            let _ = libos_common::eventtx::event_signal(&bell);
        }
    }

    fn offer_local_stream(
        &mut self,
        owner: LocalClient,
        id: u32,
        req: &NetSockRpcMsg,
    ) -> core::result::Result<(), i32> {
        if req.src_port != abi::net::stream::OPEN_DUPLEX {
            return Ok(());
        }
        let channel = self
            .sock_state_v1
            .iter()
            .position(|s| s.client_pid == owner.pid && s.net_ns == owner.namespace)
            .and_then(|idx| self.sock_ipc_v1.get(idx))
            .map(|ipc| ipc.slot_index());
        let bank = self
            .tcp_slots
            .iter()
            .enumerate()
            .rfind(|(index, wire)| {
                !wire.in_use
                    && !self
                        .local_streams
                        .iter()
                        .any(|stream| stream.bank == *index)
            })
            .map(|(index, _)| index)
            .ok_or(-(abi::errno::ENOBUFS as i32))?;
        self.local_streams
            .try_reserve(1)
            .map_err(|_| -(abi::errno::ENOMEM as i32))?;
        let mut ring =
            stream_rx::open_for_free_slot(bank, channel, req.req_id, req.trace_id, true, Some(id))
                .ok_or(-(abi::errno::ENOMEM as i32))?;
        ring.arm_send();
        self.local_streams.push(LocalStream {
            bank,
            owner,
            id,
            ring,
            closing: false,
            sent_fin: false,
            received_fin: false,
        });
        Ok(())
    }

    fn attach_datagram(
        &mut self,
        idx: usize,
        id: u32,
        req: &NetSockRpcMsg,
    ) -> core::result::Result<u32, i32> {
        if req.src_port != abi::net::stream::datagram::OPEN {
            return Ok(id);
        }
        let channel = self.sock_ipc_v1[idx].slot_index();
        let bank =
            abi::net::stream::datagram::bank(channel, id).ok_or(-(abi::errno::EINVAL as i32))?;
        let ring = stream_rx::open_for_free_slot(
            bank,
            Some(channel),
            req.req_id,
            req.trace_id,
            false,
            None,
        );
        let Some(ring) = ring else {
            let _ = self.sock_state_v1[idx].release_socket(id);
            return Err(-(abi::errno::ENOMEM as i32));
        };
        self.sock_state_v1[idx]
            .slot_mut_by_sock_id(id)
            .ok_or(-(abi::errno::EBADF as i32))?
            .datagrams = Some(ring);
        Ok(id)
    }

    fn local_stream_index(&self, owner: LocalClient, id: u32) -> Option<usize> {
        self.local_streams
            .iter()
            .position(|s| s.id == id && s.owner == owner)
    }

    fn linger_finished(&self, idx: usize, wait: &LingerWait, now: u64) -> bool {
        if tcp_elapsed(now, wait.start) >= wait.duration {
            return true;
        }
        if abi::net::is_local_tcp_socket(wait.socket) {
            return !self.local_tcp.owns(wait.owner, wait.socket);
        }
        let slot = wait
            .socket
            .checked_sub(1)
            .and_then(|index| self.tcp_slots.get(index as usize));
        wait.wire_finished(idx, slot)
    }

    fn defer_linger_close(
        &mut self,
        idx: usize,
        req: &NetSockRpcMsg,
    ) -> core::result::Result<bool, i32> {
        if req.local_port != abi::net::NET_SOCK_V1_TCP_CLOSE_RELEASE
            || req.src_port != abi::net::stream::CLOSE_WAITS
        {
            return Ok(false);
        }
        let (value, epoch) = close_metadata(req);
        let Some(duration) = linger_duration(value) else {
            return Ok(false);
        };
        let now = self.now_ticks();
        let wait = LingerWait {
            owner: self.local_owner(idx),
            socket: req.sock_id,
            epoch,
            req_id: req.req_id,
            trace_id: req.trace_id,
            start: now,
            duration,
        };
        if self.linger_finished(idx, &wait, now) {
            return Ok(false);
        }
        if self.linger_waiters.len() >= abi::net::NETOS_VIRTIO_TCP_MAX_SOCKETS {
            return Err(-(abi::errno::ENOBUFS as i32));
        }
        self.linger_waiters
            .try_reserve(1)
            .map_err(|_| -(abi::errno::ENOMEM as i32))?;
        self.linger_waiters.push(wait);
        Ok(true)
    }

    fn retry_linger_close(&mut self, idx: usize, slot_index: usize) -> bool {
        if self.linger_waiters.is_empty() {
            return false;
        }
        let owner = self.local_owner(idx);
        let now = self.now_ticks();
        let Some(pos) = self
            .linger_waiters
            .iter()
            .position(|w| w.owner == owner && self.linger_finished(idx, w, now))
        else {
            return false;
        };
        let wait = self.linger_waiters.swap_remove(pos);
        let resp = NetSockRpcMsg {
            opcode: abi::net::NetSockOpcode::TcpClose as u32,
            sock_id: wait.socket,
            req_id: wait.req_id,
            trace_id: wait.trace_id,
            ..Default::default()
        };
        if let Ok(Some(V1ResponseSendState::Sent)) = send_or_defer_v1_response_or_fail_closed(
            slot_index,
            &mut self.sock_ipc_v1[idx],
            &mut self.resp_pending_v1[idx],
            resp,
        ) {
            self.note_v1_response_sent_handoff(idx, slot_index, &resp);
        }
        true
    }

    fn flush_local_input(&mut self, index: usize) -> bool {
        let s = &mut self.local_streams[index];
        let mut progress = false;
        if s.ring.watch_space(Some(1)) != 0 {
            progress = self
                .local_tcp
                .drain_to(s.owner, s.id, |bytes| s.ring.write(bytes).0)
                != 0;
        }
        if self.local_tcp.peer(s.owner, s.id).is_none() {
            s.ring.disconnect_sender();
        }
        if self.local_tcp.take_reset(s.owner, s.id) {
            s.ring.fail(abi::errno::ECONNRESET as u32);
            s.received_fin = true;
            progress = true;
        } else if !s.received_fin && self.local_tcp.end_of_input(s.owner, s.id) {
            s.ring.finish();
            s.received_fin = true;
            progress = true;
        }
        progress
    }

    pub(super) fn poll_local_streams(&mut self) -> bool {
        if self.local_streams.is_empty() {
            return false;
        }
        let mut bytes = [0u8; 4096];
        let mut did_work = false;
        let mut index = 0;
        while index < self.local_streams.len() {
            did_work |= self.flush_local_input(index);
            let stream = &self.local_streams[index];
            let (owner, id) = (stream.owner, stream.id);
            let linger = stream.ring.close_linger();
            if (stream.closing || stream.ring.reader_gone())
                && linger.enabled()
                && linger.seconds() == 0
            {
                let peer = self.local_tcp.peer(owner, id);
                let _ = self.local_tcp.abort(owner, id);
                self.local_streams.swap_remove(index);
                if let Some((peer, peer_id)) = peer
                    && self.local_stream_index(peer, peer_id).is_none()
                {
                    self.notify_local_reader(peer, peer_id);
                }
                did_work = true;
                continue;
            }
            let mut broken = false;
            // Bounded per-endpoint work also gives other reactor sources a turn.
            for _ in 0..16 {
                let ring = &mut self.local_streams[index].ring;
                if ring.queued_to_send() == 0 && (ring.writer_closed() || ring.arm_send()) {
                    break;
                }
                let n = ring.peek_send_at(0, &mut bytes);
                if n == 0 {
                    break;
                }
                let committed = match self.local_tcp.destination(owner, id) {
                    Ok((_, _, true)) => n,
                    Ok((peer, peer_id, false)) => {
                        if let Some(other) = self.local_stream_index(peer, peer_id) {
                            // Pre-accept bytes precede any newly published prefix.
                            self.flush_local_input(other);
                            let remote = &mut self.local_streams[other].ring;
                            if remote.reader_gone() {
                                broken = true;
                                break;
                            }
                            if remote.watch_space(Some(1)) == 0 {
                                break;
                            }
                            remote.write(&bytes[..n]).0
                        } else {
                            match self.local_tcp.write(owner, id, &bytes[..n]) {
                                Ok((written, peer, peer_id)) => {
                                    if written != 0 {
                                        self.notify_local_reader(peer, peer_id);
                                    }
                                    written
                                }
                                Err(code) if code == -(abi::errno::EAGAIN as i32) => break,
                                Err(_) => {
                                    broken = true;
                                    break;
                                }
                            }
                        }
                    }
                    Err(_) => {
                        broken = true;
                        break;
                    }
                };
                if committed == 0 || !self.local_streams[index].ring.sent(committed) {
                    break;
                }
                did_work = true;
            }
            let s = &mut self.local_streams[index];
            if broken {
                s.ring.disconnect_sender();
            }
            let drained = broken || s.ring.queued_to_send() == 0;
            if drained && !s.sent_fin && (s.closing || s.ring.writer_closed()) {
                let peer = self.local_tcp.peer(owner, id);
                let _ = self.local_tcp.shutdown_write(owner, id);
                s.sent_fin = true;
                if let Some((peer, peer_id)) = peer {
                    if self.local_stream_index(peer, peer_id).is_none() {
                        self.notify_local_reader(peer, peer_id);
                    }
                }
                did_work = true;
            }
            let s = &self.local_streams[index];
            if drained && (s.closing || s.ring.reader_gone()) {
                let peer = self.local_tcp.peer(owner, id);
                let _ = self.local_tcp.close(owner, id);
                self.local_streams.swap_remove(index);
                if let Some((peer, peer_id)) = peer {
                    if self.local_stream_index(peer, peer_id).is_none() {
                        self.notify_local_reader(peer, peer_id);
                    }
                }
                did_work = true;
            } else {
                index += 1;
            }
        }
        did_work
    }

    fn local_request(
        &mut self,
        owner: LocalClient,
        op: abi::net::NetSockOpcode,
        req: &NetSockRpcMsg,
        resp: &mut NetSockRpcMsg,
    ) -> core::result::Result<(), i32> {
        use abi::net::NetSockOpcode::*;
        if owner.pid == 0 {
            return Err(-(abi::errno::EPERM as i32));
        }
        match op {
            TcpLocalBind => {
                if req.src_ip != [127, 0, 0, 1] {
                    return Err(-(abi::errno::EOPNOTSUPP as i32));
                }
                (resp.sock_id, resp.local_port) = self.local_tcp.bind(owner, req.local_port)?;
                resp.src_ip = req.src_ip;
            }
            TcpLocalListen => {
                self.local_tcp
                    .listen(owner, req.sock_id, req.dst_port.into())?;
                #[cfg(feature = "codex-host-callback")]
                if self
                    .sock_ipc_v1
                    .iter()
                    .position(|slot| slot.slot_index() == abi::net::NET_XCHAN_V1_SLOT_USER_APP)
                    .and_then(|idx| self.sock_state_v1.get(idx))
                    .is_some_and(|s| s.client_pid == owner.pid && s.net_ns == owner.namespace)
                    && self.local_tcp.exact_listener(owner, req.sock_id, 1455)
                {
                    self.callback.listener.get_or_insert((owner, req.sock_id));
                }
            }
            TcpLocalAccept => {
                let child = self.local_tcp.next_accept(owner, req.sock_id)?;
                self.offer_local_stream(owner, child, req)?;
                (resp.sock_id, resp.local_port, resp.dst_port) =
                    self.local_tcp.accept(owner, req.sock_id)?;
                resp.src_ip = [127, 0, 0, 1];
            }
            TcpOpen => {
                let (id, port, server, listener) = self.local_tcp.connect(owner, req.dst_port)?;
                if let Err(error) = self.offer_local_stream(owner, id, req) {
                    self.local_tcp.cancel_connect(owner, id, server, listener);
                    return Err(error);
                }
                resp.sock_id = id;
                resp.local_port = port;
                self.notify_local_reader(server, listener);
            }
            TcpSend => {
                let data = req
                    .payload
                    .get(..usize::from(req.payload_len))
                    .ok_or(-(abi::errno::EMSGSIZE as i32))?;
                let (n, peer, id) = self.local_tcp.write(owner, req.sock_id, data)?;
                resp.payload_len = n as u16;
                if n != 0 {
                    self.notify_local_reader(peer, id);
                }
            }
            TcpRecv | TcpRecvWait | TcpPeek | TcpPeekWait => {
                let cap = tcp_recv_response_capacity(req.payload_len);
                let peek = matches!(op, TcpPeek | TcpPeekWait);
                resp.payload_len =
                    self.local_tcp
                        .receive(owner, req.sock_id, &mut resp.payload[..cap], peek)?
                        as u16;
            }
            TcpShutdown => {
                let how = i32::from_le_bytes(req.dst_ip);
                let (read, write) = match how {
                    0 => (true, false),
                    1 => (false, true),
                    2 => (true, true),
                    _ => return Err(-(abi::errno::EINVAL as i32)),
                };
                if let Some(index) = self.local_stream_index(owner, req.sock_id) {
                    let s = &self.local_streams[index];
                    if write && !s.ring.writer_closed() && !s.ring.seal_sender() {
                        return Err(-(abi::errno::EIO as i32));
                    }
                } else if write {
                    self.local_tcp.shutdown_write(owner, req.sock_id)?;
                }
                if read {
                    self.local_tcp.shutdown_read(owner, req.sock_id)?;
                }
            }
            TcpClose => {
                let (value, epoch) = close_metadata(req);
                if epoch != 0 && !self.local_tcp.owns(owner, req.sock_id) {
                    return Ok(());
                }
                if let Some(index) = self.local_stream_index(owner, req.sock_id) {
                    if epoch != 0 && self.local_streams[index].ring.epoch() != epoch {
                        return Ok(());
                    }
                    let s = &mut self.local_streams[index];
                    s.closing = true;
                    // The final open-description release also closes this cursor.
                    if !s.ring.writer_closed() {
                        s.ring.seal_sender();
                    }
                    return Ok(());
                }
                let peer = self.local_tcp.peer(owner, req.sock_id);
                if value.enabled() && value.seconds() == 0 {
                    self.local_tcp.abort(owner, req.sock_id)?;
                } else {
                    self.local_tcp.close(owner, req.sock_id)?;
                }
                if let Some((client, id)) = peer {
                    self.notify_local_reader(client, id);
                }
            }
            _ => return Err(-(abi::errno::EOPNOTSUPP as i32)),
        }
        Ok(())
    }

    fn retry_local_wait(&mut self, idx: usize, slot_index: usize) -> bool {
        let owner = self.local_owner(idx);
        let Some(n) = self.local_waiters.iter().position(|w| {
            w.owner == owner
                && (self.local_tcp.ready(owner, w.request.sock_id)
                    || !self.local_tcp.owns(owner, w.request.sock_id))
        }) else {
            return false;
        };
        let wait = self.local_waiters.remove(n);
        let req = &wait.request;
        let mut resp = NetSockRpcMsg {
            opcode: req.opcode,
            trace_id: req.trace_id,
            req_id: req.req_id,
            sock_id: req.sock_id,
            ..NetSockRpcMsg::default()
        };
        resp.errno = self
            .local_request(owner, wait.op, req, &mut resp)
            .err()
            .unwrap_or(0);
        if let Ok(Some(V1ResponseSendState::Sent)) = send_or_defer_v1_response_or_fail_closed(
            slot_index,
            &mut self.sock_ipc_v1[idx],
            &mut self.resp_pending_v1[idx],
            resp,
        ) {
            self.note_v1_response_sent_handoff(idx, slot_index, &resp);
        }
        true
    }
}

use crate::dns_summary::{trace_dns_udp_payload_summary, trace_dns_udp_query_summary};
use abi::net::{
    NETWORK_BACKPRESSURE_QUEUE_KIND_RESPONSE_LANE, NETWORK_BACKPRESSURE_REASON_NONE,
    NETWORK_BACKPRESSURE_REASON_TX_QUEUE_FULL, NETWORK_BACKPRESSURE_REPORT_VERSION_V1,
    NETWORK_EVIDENCE_SOURCE_STRUCTURED_RUNTIME_EVENT, NETWORK_REPLAY_CURSOR_VERSION_V1,
    NETWORK_SOCKET_RECEIPT_PHASE_CLOSE, NETWORK_SOCKET_RECEIPT_PHASE_OPEN,
    NETWORK_SOCKET_RECEIPT_PHASE_RECV, NETWORK_SOCKET_RECEIPT_PHASE_SEND,
    NETWORK_SOCKET_RECEIPT_SOURCE_STRUCTURED_RUNTIME_EVENT, NETWORK_SOCKET_RECEIPT_VERSION_V1,
    NETWORK_SOCKET_REQUEST_CONSUMED_VERSION_V1, NETWORK_WAITSET_READINESS_REASON_RESPONSE_DEFERRED,
    NETWORK_WAITSET_READINESS_REASON_RESPONSE_SENT, NETWORK_WAITSET_READINESS_VERSION_V1,
    NetworkBackpressureReportV1, NetworkReplayCursorV1, NetworkSocketReceiptV1,
    NetworkSocketRequestConsumedV1, NetworkWaitsetReadinessV1, network_backpressure_report_seal_v1,
    network_replay_cursor_seal_v1, network_socket_payload_digest_v1,
    network_socket_receipt_seal_v1, network_socket_request_consumed_seal_v1,
    network_waitset_readiness_seal_v1,
};
use core::sync::atomic::{AtomicU64, AtomicUsize};
use kagiroi_compat_rt as lc;

const DEBUG_RING_WATCH: bool = option_env!("KAGIROI_NET_DEBUG_RING_WATCH").is_some();
const NETWORK_SOCKET_SLOT_INDEX: usize = abi::net::NET_XCHAN_V1_SLOT_NETWORK;
const APP_SOCKET_SLOT_INDEX: usize = abi::net::NET_XCHAN_V1_SLOT_USER_APP;
const DIAGNOSTICS_SLOT_INDEX: usize = abi::net::NET_XCHAN_V1_SLOT_DIAGNOSTICS;
const NETWORK_SOCKET_REPLAY_STREAM_ID: u64 = 0x4e45_5453_4f43_4b54;
static SOCK_EAGAIN_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static NETWORK_RESPONSE_HANDOFF_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static NETWORK_APP_SLOT_SCAN_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static NETWORK_TCP_OPEN_SCAN_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static NETWORK_TCP_OPEN_NOTFOUND_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static NETWORK_TCP_OPEN_BYPASS_PENDING_RESPONSE_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static NETWORK_V1_DYNAMIC_DISCOVERY_LOG_COUNT: AtomicUsize = AtomicUsize::new(0);
static NETWORK_SOCKET_RECEIPT_SEQ: AtomicU64 = AtomicU64::new(0);
static NETWORK_SOCKET_REQUEST_CONSUMED_SEQ: AtomicU64 = AtomicU64::new(0);
static NETWORK_BACKPRESSURE_REPORT_SEQ: AtomicU64 = AtomicU64::new(0);
static NETWORK_WAITSET_READINESS_SEQ: AtomicU64 = AtomicU64::new(0);
static DNS_PENDING_TRACE_ID_V1: core::sync::atomic::AtomicU64 =
    core::sync::atomic::AtomicU64::new(0);

#[derive(Clone, Copy)]
#[allow(
    dead_code,
    reason = "the acquire snapshot retains the complete ring authority frontier while namespace routing consumes only its owner fields"
)]
struct V1RingAuthoritySnapshot {
    latch: u32,
    head: u32,
    tail: u32,
    seq: u64,
    client_pid: u32,
    client_net_ns: u32,
    doorbell_ready: u32,
    heartbeat_doorbell_ready: u32,
}

#[inline(always)]
fn v1_ring_authority_snapshot(base: usize) -> V1RingAuthoritySnapshot {
    use abi::net::NetSockRingHeaderV1;
    let hdr = unsafe { &*(base as *const NetSockRingHeaderV1) };
    V1RingAuthoritySnapshot {
        latch: lc::net_socket::v1_u32_load(&hdr.reserved0, AtomicOrdering::Acquire),
        head: lc::net_socket::v1_u32_load(&hdr.head, AtomicOrdering::Acquire),
        tail: lc::net_socket::v1_u32_load(&hdr.tail, AtomicOrdering::Acquire),
        seq: lc::net_socket::v1_u64_load(&hdr.seq, AtomicOrdering::Acquire),
        client_pid: lc::net_socket::v1_u32_load(&hdr.client_pid, AtomicOrdering::Acquire),
        client_net_ns: lc::net_socket::v1_u32_load(
            &hdr.client_net_namespace,
            AtomicOrdering::Acquire,
        ),
        doorbell_ready: lc::net_socket::v1_u32_load(&hdr.doorbell_ready, AtomicOrdering::Acquire),
        heartbeat_doorbell_ready: lc::net_socket::v1_u32_load(
            &hdr.heartbeat_doorbell_ready,
            AtomicOrdering::Acquire,
        ),
    }
}

#[inline(always)]
fn v1_evidence_namespace_id(slot_index: usize) -> u32 {
    let req = v1_ring_authority_snapshot(lc::net_socket::req_base_uva_v1(slot_index));
    let resp = v1_ring_authority_snapshot(lc::net_socket::resp_base_uva_v1(slot_index));
    v1_evidence_namespace_id_from_snapshots(req, resp)
}

#[inline(always)]
fn v1_evidence_namespace_id_from_snapshots(
    req: V1RingAuthoritySnapshot,
    resp: V1RingAuthoritySnapshot,
) -> u32 {
    if req.client_pid != 0 {
        req.client_net_ns
    } else {
        resp.client_net_ns
    }
}

#[inline(always)]
fn should_trace_sock_recv(opcode_raw: u32) -> bool {
    matches!(
        abi::net::NetSockOpcode::from_raw(opcode_raw),
        Some(
            abi::net::NetSockOpcode::Bind
                | abi::net::NetSockOpcode::Close
                | abi::net::NetSockOpcode::Bind6
                | abi::net::NetSockOpcode::TcpOpen
                | abi::net::NetSockOpcode::TcpOpen6
        )
    )
}

#[inline(always)]
fn should_trace_sock_send(opcode_raw: u32, errno: i32) -> bool {
    if errno != 0 {
        // EAGAIN is expected for non-blocking Recv/TcpRecv polling; keep it sampled to avoid log spam.
        if errno == -(abi::errno::EAGAIN as i32) {
            let ticket = SOCK_EAGAIN_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
            return ticket <= 8 || ticket.is_power_of_two();
        }
        return true;
    }
    matches!(
        abi::net::NetSockOpcode::from_raw(opcode_raw),
        Some(
            abi::net::NetSockOpcode::Bind
                | abi::net::NetSockOpcode::Close
                | abi::net::NetSockOpcode::Bind6
                | abi::net::NetSockOpcode::TcpOpen
                | abi::net::NetSockOpcode::TcpOpen6
        )
    )
}

#[inline(always)]
fn send_v0_response_or_log(
    ipc: &mut lc::net_socket::NetSockServerIpc,
    resp: &NetSockRpcMsg,
) -> bool {
    match ipc.send_response(resp) {
        Ok(_) => {
            trace_sent_v0_response_with_receipt_binding(resp, None);
            true
        }
        Err(err) => {
            serial_println!("[NET][sock] send_response err={:?}", err);
            false
        }
    }
}

#[inline(always)]
fn fail_close_v1_response_lane(
    slot_index: usize,
    ipc: &mut lc::net_socket::NetSockServerIpcV1Slot,
    err: Error,
) -> Result<()> {
    ipc.fail_close_response_lane();
    serial_println!(
        "[NET][sock] send_response(v1) slot={} fail-closed err={:?}",
        slot_index,
        err
    );
    Err(err)
}

#[inline(always)]
fn v1_response_expected_owner(ipc: &lc::net_socket::NetSockServerIpcV1Slot) -> Option<(u32, u32)> {
    ipc.loaded_response_owner_snapshot()
}

#[inline(always)]
fn send_v1_pending_response_to_expected_owner(
    ipc: &mut lc::net_socket::NetSockServerIpcV1Slot,
    pending: &V1PendingResponse,
) -> Result<()> {
    match pending.expected_owner {
        Some((pid, net_ns)) => ipc
            .send_response_for_owner(&pending.msg, pid, net_ns)
            .map(|_| ()),
        None => ipc.send_response(&pending.msg).map(|_| ()),
    }
}

#[inline(always)]
fn retry_pending_v1_response_or_fail_closed(
    slot_index: usize,
    ipc: &mut lc::net_socket::NetSockServerIpcV1Slot,
    pending_slot: &mut Option<V1PendingResponse>,
) -> Result<Option<V1ResponseSendState>> {
    let pending_before = *pending_slot;
    match retry_pending_v1_response(pending_slot, |resp| {
        send_v1_pending_response_to_expected_owner(ipc, resp)
    }) {
        Ok(state) => {
            if let Some(resp) = pending_before {
                match state {
                    V1ResponseSendState::Sent => {
                        emit_network_response_bounded_queue_evidence(
                            slot_index,
                            &resp.msg,
                            resp.receipt_binding,
                        );
                        log_sent_v1_response(slot_index, &resp.msg);
                    }
                    V1ResponseSendState::DeferredWouldBlock => {
                        emit_network_response_deferred_evidence(slot_index, &resp.msg);
                    }
                    V1ResponseSendState::Idle => {}
                }
            }
            Ok(Some(state))
        }
        Err(Error::NotFound) => match ipc.response_owner_matches_loaded() {
            Ok(false) => {
                ipc.invalidate_resp_doorbell_cache();
                if let Some(resp) = pending_before {
                    emit_network_response_deferred_evidence(slot_index, &resp.msg);
                }
                Ok(Some(V1ResponseSendState::DeferredWouldBlock))
            }
            Ok(true) => {
                *pending_slot = None;
                serial_println!(
                    "[NET][sock] resend_response(v1) slot={} unexpected NotFound without owner handoff",
                    slot_index
                );
                let err = Error::IOError;
                let _ = fail_close_v1_response_lane(slot_index, ipc, err);
                Err(err)
            }
            Err(err) => {
                serial_println!(
                    "[NET][sock] resend_response(v1) slot={} owner check err={:?}",
                    slot_index,
                    err
                );
                let _ = fail_close_v1_response_lane(slot_index, ipc, err);
                Err(err)
            }
        },
        Err(err) => {
            serial_println!(
                "[NET][sock] resend_response(v1) slot={} err={:?}",
                slot_index,
                err
            );
            let _ = fail_close_v1_response_lane(slot_index, ipc, err);
            Err(err)
        }
    }
}

#[inline(always)]
fn send_or_defer_v1_response_or_fail_closed(
    slot_index: usize,
    ipc: &mut lc::net_socket::NetSockServerIpcV1Slot,
    pending_slot: &mut Option<V1PendingResponse>,
    resp: NetSockRpcMsg,
) -> Result<Option<V1ResponseSendState>> {
    send_or_defer_v1_response_with_receipt_binding_or_fail_closed(
        slot_index,
        ipc,
        pending_slot,
        resp,
        None,
    )
}

#[inline(always)]
fn send_or_defer_v1_response_with_receipt_binding_or_fail_closed(
    slot_index: usize,
    ipc: &mut lc::net_socket::NetSockServerIpcV1Slot,
    pending_slot: &mut Option<V1PendingResponse>,
    resp: NetSockRpcMsg,
    receipt_binding: Option<V1ResponseReceiptBinding>,
) -> Result<Option<V1ResponseSendState>> {
    let pending_response = match receipt_binding {
        Some(binding) => V1PendingResponse::with_receipt_binding(resp, binding),
        None => V1PendingResponse::new(resp),
    }
    .with_expected_owner(v1_response_expected_owner(ipc));
    match send_or_defer_v1_response(pending_slot, pending_response, |msg| {
        send_v1_pending_response_to_expected_owner(ipc, msg)
    }) {
        Ok(state) => {
            match state {
                V1ResponseSendState::Sent => {
                    emit_network_response_bounded_queue_evidence(
                        slot_index,
                        &resp,
                        receipt_binding,
                    );
                    log_sent_v1_response(slot_index, &resp);
                }
                V1ResponseSendState::DeferredWouldBlock => {
                    emit_network_response_deferred_evidence(slot_index, &resp);
                }
                V1ResponseSendState::Idle => {}
            }
            Ok(Some(state))
        }
        Err(Error::NotFound) => match ipc.response_owner_matches_loaded() {
            Ok(false) => {
                ipc.invalidate_resp_doorbell_cache();
                emit_network_response_deferred_evidence(slot_index, &resp);
                Ok(Some(V1ResponseSendState::DeferredWouldBlock))
            }
            Ok(true) => {
                *pending_slot = None;
                serial_println!(
                    "[NET][sock] send_response(v1) slot={} unexpected NotFound without owner handoff",
                    slot_index
                );
                let err = Error::IOError;
                let _ = fail_close_v1_response_lane(slot_index, ipc, err);
                Err(err)
            }
            Err(err) => {
                serial_println!(
                    "[NET][sock] send_response(v1) slot={} owner check err={:?}",
                    slot_index,
                    err
                );
                let _ = fail_close_v1_response_lane(slot_index, ipc, err);
                Err(err)
            }
        },
        Err(err) => {
            serial_println!(
                "[NET][sock] send_response(v1) slot={} err={:?}",
                slot_index,
                err
            );
            let _ = fail_close_v1_response_lane(slot_index, ipc, err);
            Err(err)
        }
    }
}

#[inline(always)]
pub(crate) fn trace_sent_v1_response(slot_index: usize, resp: &NetSockRpcMsg) {
    trace_sent_v1_response_with_receipt_binding(slot_index, resp, None);
}

#[inline(always)]
fn trace_sent_v1_response_with_receipt_binding(
    slot_index: usize,
    resp: &NetSockRpcMsg,
    receipt_binding: Option<V1ResponseReceiptBinding>,
) {
    emit_network_socket_receipt_for_sent_v1_response(slot_index, resp, receipt_binding);
    log_sent_v1_response(slot_index, resp);
}

#[inline(always)]
fn log_sent_v1_response(slot_index: usize, resp: &NetSockRpcMsg) {
    if option_env!("KAGIROI_GPU_PERF_MODE").is_none()
        && should_trace_sock_send(resp.opcode, resp.errno)
    {
        serial_println!(
            "[NET][sock] send(v1) mode=virtio source=networkos_service slot={} opcode={} req_id={} trace_id={} status={} errno={} sock_id={} payload_len={}",
            slot_index,
            resp.opcode,
            resp.req_id,
            resp.trace_id,
            if resp.errno == 0 { "ok" } else { "error" },
            resp.errno,
            resp.sock_id,
            resp.payload_len
        );
    }
}

#[inline(always)]
fn emit_network_socket_receipt_for_sent_v1_response(
    slot_index: usize,
    resp: &NetSockRpcMsg,
    receipt_binding: Option<V1ResponseReceiptBinding>,
) {
    let namespace_id = v1_evidence_namespace_id(slot_index);
    emit_network_socket_receipt_for_sent_response(namespace_id, resp, receipt_binding);
}

#[inline(always)]
fn trace_sent_v0_response_with_receipt_binding(
    resp: &NetSockRpcMsg,
    receipt_binding: Option<V1ResponseReceiptBinding>,
) {
    emit_network_socket_receipt_for_sent_response(0, resp, receipt_binding);
}

#[inline(always)]
fn emit_network_socket_receipt_for_sent_response(
    namespace_id: u32,
    resp: &NetSockRpcMsg,
    receipt_binding: Option<V1ResponseReceiptBinding>,
) {
    let Some(receipt) =
        network_socket_receipt_for_sent_response(namespace_id, resp, receipt_binding)
    else {
        return;
    };
    crate::trace::emit_network_socket_receipt(&receipt);
    emit_network_replay_cursor_for_socket_receipt(&receipt);
}

#[inline(always)]
fn network_socket_receipt_for_sent_response(
    namespace_id: u32,
    resp: &NetSockRpcMsg,
    receipt_binding: Option<V1ResponseReceiptBinding>,
) -> Option<NetworkSocketReceiptV1> {
    if resp.req_id == 0 || resp.trace_id == 0 {
        return None;
    }
    let Some(phase) = socket_receipt_phase_for_opcode(resp.opcode) else {
        return None;
    };
    let (payload_len, payload_digest) = if phase == NETWORK_SOCKET_RECEIPT_PHASE_SEND {
        match receipt_binding {
            Some(binding) => (binding.payload_len, binding.payload_digest),
            None => {
                let payload_len =
                    usize::from(resp.payload_len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16));
                (
                    payload_len as u32,
                    network_socket_payload_digest_v1(&resp.payload[..payload_len]),
                )
            }
        }
    } else {
        let payload_len = usize::from(resp.payload_len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16));
        (
            payload_len as u32,
            network_socket_payload_digest_v1(&resp.payload[..payload_len]),
        )
    };
    let sequence = NETWORK_SOCKET_RECEIPT_SEQ.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    Some(network_socket_receipt_seal_v1(NetworkSocketReceiptV1 {
        version: NETWORK_SOCKET_RECEIPT_VERSION_V1,
        phase,
        opcode: resp.opcode,
        errno: resp.errno,
        namespace_id,
        socket_id: resp.sock_id,
        local_port: resp.local_port,
        remote_port: socket_receipt_remote_port(resp),
        req_id: resp.req_id,
        trace_id: resp.trace_id,
        payload_len,
        source: NETWORK_EVIDENCE_SOURCE_STRUCTURED_RUNTIME_EVENT,
        sequence,
        payload_digest,
        event_digest: Default::default(),
        receipt_digest: Default::default(),
    }))
}

#[inline(always)]
fn network_socket_request_consumed_v1_witness(
    slot_index: usize,
    req: &NetSockRpcMsg,
    req_head: u32,
    req_tail: u32,
    client_pid: u32,
    client_net_ns: u32,
) -> NetworkSocketRequestConsumedV1 {
    let payload_len = usize::from(req.payload_len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16));
    let sequence = NETWORK_SOCKET_REQUEST_CONSUMED_SEQ.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    network_socket_request_consumed_seal_v1(NetworkSocketRequestConsumedV1 {
        version: NETWORK_SOCKET_REQUEST_CONSUMED_VERSION_V1,
        slot_index: slot_index as u32,
        opcode: req.opcode,
        namespace_id: client_net_ns,
        client_pid,
        socket_id: req.sock_id,
        local_port: req.local_port,
        remote_port: socket_request_remote_port(req),
        req_id: req.req_id,
        trace_id: req.trace_id,
        req_head,
        req_tail,
        payload_len: payload_len as u32,
        source: NETWORK_SOCKET_RECEIPT_SOURCE_STRUCTURED_RUNTIME_EVENT,
        sequence,
        payload_digest: network_socket_payload_digest_v1(&req.payload[..payload_len]),
        event_digest: Default::default(),
        witness_digest: Default::default(),
    })
}

#[inline(always)]
fn emit_network_socket_request_consumed_v1(
    slot_index: usize,
    req: &NetSockRpcMsg,
    req_head: u32,
    req_tail: u32,
    client_pid: u32,
    client_net_ns: u32,
) {
    let witness = network_socket_request_consumed_v1_witness(
        slot_index,
        req,
        req_head,
        req_tail,
        client_pid,
        client_net_ns,
    );
    crate::trace::emit_network_socket_request_consumed(&witness);
    trace_dns_query_consumed_v1(req);
}

#[inline(always)]
fn tcp_open_completion_request_witness(completion: &TcpOpenCompletion) -> NetSockRpcMsg {
    let mut req = NetSockRpcMsg {
        opcode: completion.opcode,
        req_id: completion.req_id,
        trace_id: completion.trace_id,
        dst_port: completion.dst_port,
        ..NetSockRpcMsg::default()
    };
    if completion.opcode == abi::net::NetSockOpcode::TcpOpen6 as u32 {
        req.payload_len = 18;
        req.payload[..16].copy_from_slice(&completion.dst_ip6.0);
        let port = completion.dst_port.to_be_bytes();
        req.payload[16] = port[0];
        req.payload[17] = port[1];
    } else {
        req.dst_ip = completion.dst_ip.0;
    }
    req
}

#[inline(always)]
fn emit_tcp_open_completion_request_consumed_v1(
    slot_index: usize,
    ipc: &lc::net_socket::NetSockServerIpcV1Slot,
    completion: &TcpOpenCompletion,
) {
    let req = tcp_open_completion_request_witness(completion);
    let (client_pid, client_net_ns) = ipc.request_owner_snapshot().unwrap_or((0, 0));
    let (req_head, req_tail) = match ipc.debug_req_snapshot_v1() {
        Ok(snap) => (snap.head, snap.tail),
        Err(_) => (0, 0),
    };
    emit_network_socket_request_consumed_v1(
        slot_index,
        &req,
        req_head,
        req_tail,
        client_pid,
        client_net_ns,
    );
}

#[inline(always)]
fn trace_dns_query_consumed_v1(req: &NetSockRpcMsg) {
    match abi::net::NetSockOpcode::from_raw(req.opcode) {
        Some(abi::net::NetSockOpcode::Send) if req.dst_port == 53 => {
            let payload_len =
                usize::from(req.payload_len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16));
            trace_dns_udp_query_summary(
                "netsock-v1-consumed4",
                req.local_port,
                req.dst_port,
                &req.payload[..payload_len],
            );
        }
        Some(abi::net::NetSockOpcode::Send6) => {
            let len = usize::from(req.payload_len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16));
            if len >= 18 {
                let dst_port = u16::from_be_bytes([req.payload[16], req.payload[17]]);
                if dst_port == 53 {
                    trace_dns_udp_query_summary(
                        "netsock-v1-consumed6",
                        req.local_port,
                        dst_port,
                        &req.payload[18..len],
                    );
                }
            }
        }
        _ => {}
    }
}

#[inline(always)]
fn send_request_receipt_binding(req: &NetSockRpcMsg) -> Option<V1ResponseReceiptBinding> {
    if socket_receipt_phase_for_opcode(req.opcode) != Some(NETWORK_SOCKET_RECEIPT_PHASE_SEND) {
        return None;
    }
    let payload_len = usize::from(req.payload_len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16));
    Some(V1ResponseReceiptBinding {
        payload_len: payload_len as u32,
        payload_digest: network_socket_payload_digest_v1(&req.payload[..payload_len]),
    })
}

#[cfg(test)]
mod receipt_binding_tests {
    use super::*;

    #[test]
    fn v0_send_response_receipt_uses_bound_request_payload() {
        let mut req = NetSockRpcMsg::new(abi::net::NetSockOpcode::Send);
        req.payload_len = 3;
        req.payload[..3].copy_from_slice(b"abc");
        let binding = send_request_receipt_binding(&req).expect("send binding");
        let mut resp = NetSockRpcMsg::new(abi::net::NetSockOpcode::Send);
        resp.errno = 0;
        resp.sock_id = 1;
        resp.local_port = 12087;
        resp.dst_port = 53;
        resp.req_id = 7;
        resp.trace_id = 9;

        let receipt =
            network_socket_receipt_for_sent_response(0, &resp, Some(binding)).expect("receipt");

        assert_eq!(receipt.namespace_id, 0);
        assert_eq!(receipt.phase, NETWORK_SOCKET_RECEIPT_PHASE_SEND);
        assert_eq!(receipt.opcode, abi::net::NetSockOpcode::Send as u32);
        assert_eq!(receipt.errno, 0);
        assert_eq!(receipt.payload_len, 3);
        assert_eq!(
            receipt.payload_digest,
            network_socket_payload_digest_v1(b"abc")
        );
        assert_ne!(
            receipt.payload_digest,
            network_socket_payload_digest_v1(b"")
        );
    }

    #[test]
    fn sent_response_receipt_rejects_zero_trace_identity() {
        let mut resp = NetSockRpcMsg::new(abi::net::NetSockOpcode::Send);
        resp.req_id = 1;
        resp.trace_id = 0;
        assert!(network_socket_receipt_for_sent_response(0, &resp, None).is_none());

        resp.req_id = 0;
        resp.trace_id = 1;
        assert!(network_socket_receipt_for_sent_response(0, &resp, None).is_none());
    }
}

#[inline(always)]
fn network_response_waitset_bits(reason_code: u16) -> u64 {
    if reason_code == NETWORK_WAITSET_READINESS_REASON_RESPONSE_SENT {
        abi::waitset::WAITSET_IPC_STOR
    } else {
        abi::waitset::WAITSET_TIMER0
    }
}

#[inline(always)]
fn emit_network_response_deferred_evidence(slot_index: usize, resp: &NetSockRpcMsg) {
    if resp.trace_id == 0 || resp.req_id == 0 {
        return;
    }
    let namespace_id = v1_evidence_namespace_id(slot_index);
    let waitset_bits =
        network_response_waitset_bits(NETWORK_WAITSET_READINESS_REASON_RESPONSE_DEFERRED);
    let sequence = NETWORK_BACKPRESSURE_REPORT_SEQ.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    let backpressure = network_backpressure_report_seal_v1(NetworkBackpressureReportV1 {
        version: NETWORK_BACKPRESSURE_REPORT_VERSION_V1,
        reason_code: NETWORK_BACKPRESSURE_REASON_TX_QUEUE_FULL,
        queue_kind: NETWORK_BACKPRESSURE_QUEUE_KIND_RESPONSE_LANE,
        namespace_id,
        socket_id: resp.sock_id,
        local_port: resp.local_port,
        remote_port: socket_receipt_remote_port(resp),
        req_id: resp.req_id,
        trace_id: resp.trace_id,
        observed_depth: 1,
        capacity: 1,
        waitset_bits,
        source: NETWORK_EVIDENCE_SOURCE_STRUCTURED_RUNTIME_EVENT,
        reserved0: 0,
        sequence,
        drop_range_digest: Default::default(),
        evidence_digest: Default::default(),
        report_digest: Default::default(),
    });
    crate::trace::emit_network_backpressure_report(&backpressure);

    let wait_sequence = NETWORK_WAITSET_READINESS_SEQ.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    let readiness = network_waitset_readiness_seal_v1(NetworkWaitsetReadinessV1 {
        version: NETWORK_WAITSET_READINESS_VERSION_V1,
        reason_code: NETWORK_WAITSET_READINESS_REASON_RESPONSE_DEFERRED,
        queue_kind: NETWORK_BACKPRESSURE_QUEUE_KIND_RESPONSE_LANE,
        namespace_id,
        socket_id: resp.sock_id,
        local_port: resp.local_port,
        remote_port: socket_receipt_remote_port(resp),
        req_id: resp.req_id,
        trace_id: resp.trace_id,
        waitset_bits,
        wake_reason: u32::from(NETWORK_WAITSET_READINESS_REASON_RESPONSE_DEFERRED),
        source: NETWORK_EVIDENCE_SOURCE_STRUCTURED_RUNTIME_EVENT,
        sequence: wait_sequence,
        evidence_digest: Default::default(),
        readiness_digest: Default::default(),
    });
    crate::trace::emit_network_waitset_readiness(&readiness);
}

#[inline(always)]
fn emit_network_response_bounded_queue_evidence(
    slot_index: usize,
    resp: &NetSockRpcMsg,
    receipt_binding: Option<V1ResponseReceiptBinding>,
) {
    if resp.trace_id == 0 || resp.req_id == 0 {
        return;
    }
    let reason_code = bounded_queue_backpressure_reason_code(resp.errno);
    if !should_emit_network_response_bounded_queue_evidence(resp, reason_code) {
        return;
    }
    emit_network_socket_receipt_for_sent_v1_response(slot_index, resp, receipt_binding);
    let namespace_id = v1_evidence_namespace_id(slot_index);
    let waitset_bits =
        network_response_waitset_bits(NETWORK_WAITSET_READINESS_REASON_RESPONSE_SENT);
    let sequence = NETWORK_BACKPRESSURE_REPORT_SEQ.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    let backpressure = network_backpressure_report_seal_v1(NetworkBackpressureReportV1 {
        version: NETWORK_BACKPRESSURE_REPORT_VERSION_V1,
        reason_code,
        queue_kind: NETWORK_BACKPRESSURE_QUEUE_KIND_RESPONSE_LANE,
        namespace_id,
        socket_id: resp.sock_id,
        local_port: resp.local_port,
        remote_port: socket_receipt_remote_port(resp),
        req_id: resp.req_id,
        trace_id: resp.trace_id,
        observed_depth: 1,
        capacity: 1,
        waitset_bits,
        source: NETWORK_EVIDENCE_SOURCE_STRUCTURED_RUNTIME_EVENT,
        reserved0: 0,
        sequence,
        drop_range_digest: Default::default(),
        evidence_digest: Default::default(),
        report_digest: Default::default(),
    });
    crate::trace::emit_network_backpressure_report(&backpressure);

    let wait_sequence = NETWORK_WAITSET_READINESS_SEQ.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    let readiness = network_waitset_readiness_seal_v1(NetworkWaitsetReadinessV1 {
        version: NETWORK_WAITSET_READINESS_VERSION_V1,
        reason_code: NETWORK_WAITSET_READINESS_REASON_RESPONSE_SENT,
        queue_kind: NETWORK_BACKPRESSURE_QUEUE_KIND_RESPONSE_LANE,
        namespace_id,
        socket_id: resp.sock_id,
        local_port: resp.local_port,
        remote_port: socket_receipt_remote_port(resp),
        req_id: resp.req_id,
        trace_id: resp.trace_id,
        waitset_bits,
        wake_reason: u32::from(NETWORK_WAITSET_READINESS_REASON_RESPONSE_SENT),
        source: NETWORK_EVIDENCE_SOURCE_STRUCTURED_RUNTIME_EVENT,
        sequence: wait_sequence,
        evidence_digest: Default::default(),
        readiness_digest: Default::default(),
    });
    crate::trace::emit_network_waitset_readiness(&readiness);
}

fn bounded_queue_backpressure_reason_code(errno: i32) -> u16 {
    if errno == -(abi::errno::EAGAIN as i32) {
        NETWORK_BACKPRESSURE_REASON_TX_QUEUE_FULL
    } else {
        NETWORK_BACKPRESSURE_REASON_NONE
    }
}

fn should_emit_network_response_bounded_queue_evidence(
    resp: &NetSockRpcMsg,
    reason_code: u16,
) -> bool {
    reason_code != NETWORK_BACKPRESSURE_REASON_NONE
        || socket_receipt_phase_for_opcode(resp.opcode).is_some()
}

#[inline(always)]
fn emit_network_replay_cursor_for_socket_receipt(receipt: &NetworkSocketReceiptV1) {
    if receipt.trace_id == 0 || receipt.sequence == 0 {
        return;
    }
    let cursor = network_replay_cursor_seal_v1(NetworkReplayCursorV1 {
        version: NETWORK_REPLAY_CURSOR_VERSION_V1,
        namespace_id: receipt.namespace_id,
        socket_id: receipt.socket_id,
        source: NETWORK_EVIDENCE_SOURCE_STRUCTURED_RUNTIME_EVENT,
        stream_id: NETWORK_SOCKET_REPLAY_STREAM_ID,
        first_seq: 1,
        next_seq: receipt.sequence.saturating_add(1),
        ack_frontier: receipt.sequence,
        last_global_seq: receipt.sequence,
        cursor_epoch: receipt.trace_id,
        dropped_range_count: 0,
        reserved0: 0,
        stream_root: receipt.receipt_digest,
        cursor_digest: Default::default(),
    });
    crate::trace::emit_network_replay_cursor(&cursor);
}

#[inline(always)]
fn socket_receipt_phase_for_opcode(opcode_raw: u32) -> Option<u32> {
    match abi::net::NetSockOpcode::from_raw(opcode_raw)? {
        abi::net::NetSockOpcode::Bind
        | abi::net::NetSockOpcode::Bind6
        | abi::net::NetSockOpcode::TcpOpen
        | abi::net::NetSockOpcode::TcpOpen6 => Some(NETWORK_SOCKET_RECEIPT_PHASE_OPEN),
        abi::net::NetSockOpcode::Send
        | abi::net::NetSockOpcode::Send6
        | abi::net::NetSockOpcode::TcpSend => Some(NETWORK_SOCKET_RECEIPT_PHASE_SEND),
        abi::net::NetSockOpcode::Recv
        | abi::net::NetSockOpcode::RecvAvailable
        | abi::net::NetSockOpcode::Recv6
        | abi::net::NetSockOpcode::TcpRecv
        | abi::net::NetSockOpcode::TcpRecvWait => Some(NETWORK_SOCKET_RECEIPT_PHASE_RECV),
        // Looking at the next bytes does not advance the recorded receive stream.
        abi::net::NetSockOpcode::TcpPeek | abi::net::NetSockOpcode::TcpPeekWait => None,
        abi::net::NetSockOpcode::Close | abi::net::NetSockOpcode::TcpClose => {
            Some(NETWORK_SOCKET_RECEIPT_PHASE_CLOSE)
        }
        _ => None,
    }
}

#[inline(always)]
fn socket_receipt_remote_port(resp: &NetSockRpcMsg) -> u16 {
    match abi::net::NetSockOpcode::from_raw(resp.opcode) {
        Some(
            abi::net::NetSockOpcode::Recv
            | abi::net::NetSockOpcode::RecvAvailable
            | abi::net::NetSockOpcode::Recv6,
        ) => resp.src_port,
        _ => resp.dst_port,
    }
}

#[inline(always)]
fn socket_request_remote_port(req: &NetSockRpcMsg) -> u16 {
    match abi::net::NetSockOpcode::from_raw(req.opcode) {
        Some(abi::net::NetSockOpcode::TcpOpen6 | abi::net::NetSockOpcode::Send6) => {
            let len = usize::from(req.payload_len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16));
            if len >= 18 {
                u16::from_be_bytes([req.payload[16], req.payload[17]])
            } else {
                0
            }
        }
        Some(
            abi::net::NetSockOpcode::Recv
            | abi::net::NetSockOpcode::RecvAvailable
            | abi::net::NetSockOpcode::Recv6,
        ) => req.src_port,
        _ => req.dst_port,
    }
}

#[inline(always)]
fn tcp_recv_response_capacity(requested_len: u16) -> usize {
    let requested = usize::from(requested_len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16));
    if requested == 0 {
        abi::net::NET_SOCK_MAX_PAYLOAD
    } else {
        requested
    }
}

#[inline(always)]
fn should_signal_v1_heartbeat(slot_index: usize, poll_counter: u64) -> bool {
    slot_index == NETWORK_SOCKET_SLOT_INDEX && (poll_counter & 0x7) == 0
}

fn tcp_open_request_can_bypass_pending_response(
    req: &NetSockRpcMsg,
    policy: NetNamespacePolicy,
) -> bool {
    match abi::net::NetSockOpcode::from_raw(req.opcode) {
        Some(abi::net::NetSockOpcode::TcpOpen) => {
            matches!(
                policy.route_ipv4(Ipv4Addr(req.dst_ip)),
                NamespaceRoute::External
            )
        }
        Some(abi::net::NetSockOpcode::TcpOpen6) => {
            let len = (req.payload_len as usize).min(abi::net::NET_SOCK_MAX_PAYLOAD);
            if len < 18 {
                return false;
            }
            let mut ip = [0u8; 16];
            ip.copy_from_slice(&req.payload[..16]);
            matches!(policy.route_ipv6(Ipv6Addr(ip)), NamespaceRoute::External)
        }
        _ => false,
    }
}

#[inline(always)]
fn should_replace_v1_wake_pid(current_wake_pid: u32, slot_index: usize) -> bool {
    current_wake_pid == 0 || slot_index == APP_SOCKET_SLOT_INDEX
}

#[inline(always)]
fn should_log_response_handoff(slot_index: usize) -> bool {
    if slot_index == APP_SOCKET_SLOT_INDEX {
        return true;
    }
    let ticket = NETWORK_RESPONSE_HANDOFF_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    ticket <= 16 || ticket.is_power_of_two()
}

impl VirtioNet {
    fn has_v1_ipc_slot(&self, slot_index: usize) -> bool {
        self.sock_ipc_v1
            .iter()
            .any(|slot| slot.slot_index() == slot_index)
    }

    fn discover_delayed_v1_ipc_slots(&mut self) {
        if self.boot_info.is_null() || self.sock_ipc_v1.len() >= abi::net::NET_XCHAN_V1_SLOT_COUNT {
            return;
        }
        for slot_index in 0..abi::net::NET_XCHAN_V1_SLOT_COUNT {
            if self.has_v1_ipc_slot(slot_index) {
                continue;
            }
            match NetSockServerIpcV1Slot::new(self.boot_info, slot_index) {
                Ok(ipc) => {
                    let idx = self.sock_ipc_v1.len();
                    self.sock_ipc_v1.push(ipc);
                    self.sock_state_v1.push(Box::new(NetSockState::new()));
                    self.resp_pending_v1.push(None);
                    serial_println!(
                        "[NET][sock] ipc(v1) dynamic init ok slot={} idx={}",
                        slot_index,
                        idx
                    );
                }
                Err(Error::NotFound) => {}
                Err(err) => {
                    let count = NETWORK_V1_DYNAMIC_DISCOVERY_LOG_COUNT
                        .fetch_add(1, AtomicOrdering::Relaxed);
                    if count < 16 || (count & 0x3ff) == 0 {
                        serial_println!(
                            "[NET][sock] ipc(v1) dynamic init skipped slot={} err={:?}",
                            slot_index,
                            err
                        );
                    }
                }
            }
        }
    }

    fn note_v1_response_sent_handoff(
        &mut self,
        idx: usize,
        slot_index: usize,
        resp: &NetSockRpcMsg,
    ) {
        let client_pid = self
            .sock_state_v1
            .get(idx)
            .map(|state| state.client_pid)
            .unwrap_or(0);
        if client_pid == 0 {
            return;
        }
        if should_replace_v1_wake_pid(self.wake_pid, slot_index) {
            self.wake_pid = client_pid;
        }
        if !should_log_response_handoff(slot_index) {
            return;
        }
        serial_println!(
            "[NET][sock] response_handoff(v1) slot={} client_pid={} req_id={} trace_id={} sock_id={} waitset_bits=0x{:x}",
            slot_index,
            client_pid,
            resp.req_id,
            resp.trace_id,
            resp.sock_id,
            abi::waitset::WAITSET_IPC_STOR
        );
    }

    fn sync_v1_slot_identity(&mut self, idx: usize, slot_index: usize) -> Result<()> {
        let Some((client_pid, client_net_ns)) = self.sock_ipc_v1[idx].request_owner_if_ready()?
        else {
            return Ok(());
        };
        let prev_pid = self.sock_state_v1[idx].client_pid;
        let prev_ns = self.sock_state_v1[idx].net_ns;
        if prev_pid != client_pid || prev_ns != client_net_ns {
            self.reset_v1_slot_state(idx, prev_pid, client_pid, prev_ns, client_net_ns);
            self.sock_ipc_v1[idx].reset_response_ring_for_client_handoff(client_pid, client_net_ns);
            self.sock_state_v1[idx].set_client_identity(client_pid, client_net_ns);
            serial_println!(
                "[NET][ns] v1 slot={} client_pid={} net_ns=0x{:x}",
                slot_index,
                client_pid,
                client_net_ns
            );
        }
        Ok(())
    }

    fn retry_dns_pending_v1_for_slot(
        &mut self,
        idx: usize,
        slot_index: usize,
        did_work: &mut bool,
    ) -> Result<bool> {
        let Some(pending) = self.dns_pending_v1.take() else {
            return Ok(false);
        };
        if pending.slot_pos != idx {
            self.dns_pending_v1 = Some(pending);
            return Ok(false);
        }

        match self.dns.phase {
            DnsPhase::Querying => {
                self.dns_pending_v1 = Some(pending);
                Ok(true)
            }
            DnsPhase::Done | DnsPhase::Failed | DnsPhase::Idle => {
                let mut resp = NetSockRpcMsg {
                    opcode: if pending.qtype == DNS_QTYPE_AAAA {
                        abi::net::NetSockOpcode::DnsResolve6 as u32
                    } else {
                        abi::net::NetSockOpcode::DnsResolve as u32
                    },
                    req_id: pending.req_id,
                    trace_id: DNS_PENDING_TRACE_ID_V1.load(AtomicOrdering::Acquire),
                    ..NetSockRpcMsg::default()
                };
                match self.dns.phase {
                    DnsPhase::Done => {
                        if pending.qtype == DNS_QTYPE_AAAA {
                            resp.payload[..16].copy_from_slice(&self.dns.result_ip6.0);
                            let ttl = self.dns.ttl.to_le_bytes();
                            resp.payload[16..20].copy_from_slice(&ttl);
                            resp.payload_len = 20;
                            resp.errno = 0;
                        } else {
                            resp.src_ip = self.dns.result_ip.0;
                            let ttl = self.dns.ttl.to_le_bytes();
                            resp.payload[..4].copy_from_slice(&ttl);
                            resp.payload_len = 4;
                            resp.errno = 0;
                        }
                    }
                    DnsPhase::Failed => {
                        resp.errno = -(abi::errno::ENOENT as i32);
                    }
                    DnsPhase::Idle => {
                        resp.errno = -(abi::errno::EAGAIN as i32);
                    }
                    DnsPhase::Querying => {}
                }

                let send_res = {
                    let pending_slot = &mut self.resp_pending_v1[idx];
                    let ipc = &mut self.sock_ipc_v1[idx];
                    send_or_defer_v1_response_or_fail_closed(slot_index, ipc, pending_slot, resp)
                };
                match send_res {
                    Ok(Some(V1ResponseSendState::Sent)) => {
                        self.note_v1_response_sent_handoff(idx, slot_index, &resp);
                        if matches!(self.dns.phase, DnsPhase::Done | DnsPhase::Failed) {
                            self.dns.phase = DnsPhase::Idle;
                        }
                        DNS_PENDING_TRACE_ID_V1.store(0, AtomicOrdering::Release);
                        *did_work = true;
                    }
                    Ok(Some(V1ResponseSendState::DeferredWouldBlock)) => {
                        if matches!(self.dns.phase, DnsPhase::Done | DnsPhase::Failed) {
                            self.dns.phase = DnsPhase::Idle;
                        }
                        DNS_PENDING_TRACE_ID_V1.store(0, AtomicOrdering::Release);
                        if self.dbg_poll_counter < 64 || (self.dbg_poll_counter & 0x3ff) == 0 {
                            serial_println!(
                                "[NET][dns] pending v1 send blocked slot={} req_id={}",
                                pending.slot_pos,
                                pending.req_id
                            );
                        }
                    }
                    Ok(Some(V1ResponseSendState::Idle)) => {}
                    Ok(None) => {
                        if let Err(err) = self.sync_v1_slot_identity(idx, slot_index) {
                            serial_println!(
                                "[NET][dns] v1 slot sync err slot={} err={:?}",
                                slot_index,
                                err
                            );
                        }
                    }
                    Err(_) => {
                        if matches!(self.dns.phase, DnsPhase::Done | DnsPhase::Failed) {
                            self.dns.phase = DnsPhase::Idle;
                        }
                        DNS_PENDING_TRACE_ID_V1.store(0, AtomicOrdering::Release);
                    }
                }
                Ok(true)
            }
        }
    }

    fn retry_tcp_open_pending_v1_for_slot(
        &mut self,
        idx: usize,
        slot_index: usize,
        did_work: &mut bool,
    ) -> Result<bool> {
        if self
            .resp_pending_v1
            .get(idx)
            .map(|pending| pending.is_some())
            .unwrap_or(false)
        {
            return Ok(false);
        }
        let Some(completion) = self.tcp_next_v1_open_completion(idx) else {
            return Ok(false);
        };
        serial_println!(
            "[NET][tcp] open_completion(v1) owner_slot={} tcp_slot={} opcode={} req_id={} trace_id={} errno={} sock_id={}",
            slot_index,
            completion.tcp_slot_index,
            completion.opcode,
            completion.req_id,
            completion.trace_id,
            completion.errno,
            completion.sock_id
        );
        let resp = NetSockRpcMsg {
            opcode: completion.opcode,
            req_id: completion.req_id,
            trace_id: completion.trace_id,
            sock_id: completion.sock_id,
            errno: completion.errno,
            ..NetSockRpcMsg::default()
        };
        emit_tcp_open_completion_request_consumed_v1(
            slot_index,
            &self.sock_ipc_v1[idx],
            &completion,
        );
        let send_res = {
            let pending_slot = &mut self.resp_pending_v1[idx];
            let ipc = &mut self.sock_ipc_v1[idx];
            send_or_defer_v1_response_or_fail_closed(slot_index, ipc, pending_slot, resp)
        };
        match send_res {
            Ok(Some(V1ResponseSendState::Sent)) => {
                if self.tcp_consume_v1_open_completion(completion) {
                    self.note_v1_response_sent_handoff(idx, slot_index, &resp);
                    *did_work = true;
                    return Ok(true);
                }
                Ok(false)
            }
            Ok(Some(V1ResponseSendState::DeferredWouldBlock)) => {
                if self.tcp_consume_v1_open_completion(completion) {
                    *did_work = true;
                    return Ok(true);
                }
                Ok(false)
            }
            Ok(Some(V1ResponseSendState::Idle)) => Ok(false),
            Ok(None) => {
                if let Err(err) = self.sync_v1_slot_identity(idx, slot_index) {
                    serial_println!(
                        "[NET][tcp] v1 slot sync err slot={} err={:?}",
                        slot_index,
                        err
                    );
                }
                Ok(false)
            }
            Err(err) => Err(err),
        }
    }

    fn retry_tcp_recv_pending_v1_for_slot(
        &mut self,
        idx: usize,
        slot_index: usize,
        did_work: &mut bool,
    ) -> Result<bool> {
        if self
            .resp_pending_v1
            .get(idx)
            .map(|pending| pending.is_some())
            .unwrap_or(false)
        {
            return Ok(false);
        }
        let Some(resp) = self.tcp_take_v1_recv_completion(idx) else {
            return Ok(false);
        };
        serial_println!(
            "[NET][tcp] recv_completion(v1) owner_slot={} req_id={} trace_id={} errno={} sock_id={} payload_len={}",
            slot_index,
            resp.req_id,
            resp.trace_id,
            resp.errno,
            resp.sock_id,
            resp.payload_len
        );
        let send_res = {
            let pending_slot = &mut self.resp_pending_v1[idx];
            let ipc = &mut self.sock_ipc_v1[idx];
            send_or_defer_v1_response_or_fail_closed(slot_index, ipc, pending_slot, resp)
        };
        match send_res {
            Ok(Some(V1ResponseSendState::Sent)) => {
                self.note_v1_response_sent_handoff(idx, slot_index, &resp);
                *did_work = true;
                Ok(true)
            }
            Ok(Some(V1ResponseSendState::DeferredWouldBlock)) => {
                *did_work = true;
                Ok(true)
            }
            Ok(Some(V1ResponseSendState::Idle)) => Ok(false),
            Ok(None) => {
                if let Err(err) = self.sync_v1_slot_identity(idx, slot_index) {
                    serial_println!(
                        "[NET][tcp] recv v1 slot sync err slot={} err={:?}",
                        slot_index,
                        err
                    );
                }
                Ok(false)
            }
            Err(err) => Err(err),
        }
    }

    pub(super) fn poll_net_socket_ipc(&mut self) -> bool {
        let Some(mut ipc) = self.sock_ipc.take() else {
            return self.poll_net_socket_ipc_v1();
        };
        let mut did_work = false;

        // opportunistic: load resp doorbell published by DisplayOS (if ready)
        let resp_doorbell = match ipc.try_load_resp_doorbell() {
            Ok(Some(doorbell)) => {
                self.v0_resp_doorbell_ready = true;
                Some(doorbell)
            }
            Ok(None) => {
                if self.v0_resp_doorbell_ready {
                    self.v0_resp_doorbell_ready = false;
                    if self.dbg_poll_counter < 64 || (self.dbg_poll_counter & 0x3ff) == 0 {
                        serial_println!(
                            "[NET][hb] v0 resp doorbell missing; allow v1 heartbeat iter={}",
                            self.dbg_poll_counter
                        );
                    }
                }
                None
            }
            Err(err) => {
                self.v0_resp_doorbell_ready = false;
                serial_println!(
                    "[NET][hb] v0 resp doorbell load err={:?} iter={}",
                    err,
                    self.dbg_poll_counter
                );
                None
            }
        };
        // Orchestrator health: NetworkOS self-heartbeat (best-effort, rate-limited)
        if (self.dbg_poll_counter & 0x7) == 0 {
            if let Some(doorbell) = resp_doorbell {
                let ok = libos_common::eventtx::event_signal(&doorbell).is_ok();
                if !ok && self.v0_resp_doorbell_ready {
                    self.v0_resp_doorbell_ready = false;
                }
                if self.dbg_poll_counter < 64 || (self.dbg_poll_counter & 0x3ff) == 0 {
                    serial_println!(
                        "[NET][hb] orch signal ok={} iter={}",
                        ok as u8,
                        self.dbg_poll_counter
                    );
                }
            }
        }

        // Drain all pending requests (best-effort).
        for _ in 0..32 {
            let mut req = NetSockRpcMsg::default();
            match ipc.try_recv_request(&mut req) {
                Ok(()) => {
                    did_work = true;
                }
                Err(Error::NotFound) => {
                    // req ring が non-empty に見えるのに NotFound が続く場合は可視化する（低頻度）。
                    if self.dbg_poll_counter < 64 || (self.dbg_poll_counter & 0x3ff) == 0 {
                        if let Ok(snap) = ipc.debug_req_snapshot() {
                            if snap.head != snap.tail {
                                serial_println!(
                                    "[NET][sock] req pending but pop NotFound head={} tail={} status=0x{:x} opcode={} req_id={}",
                                    snap.head,
                                    snap.tail,
                                    snap.head_status,
                                    snap.head_opcode,
                                    snap.head_req_id
                                );
                            }
                        }
                    }
                    break;
                }
                Err(err) => {
                    serial_println!("[NET][sock] recv_request err={:?}", err);
                    break;
                }
            }
            if should_trace_sock_recv(req.opcode) {
                serial_println!(
                    "[NET][sock] recv opcode={} req_id={} trace_id={} sock_id={} local_port={} dst_port={} payload_len={}",
                    req.opcode,
                    req.req_id,
                    req.trace_id,
                    req.sock_id,
                    req.local_port,
                    req.dst_port,
                    req.payload_len
                );
            }

            let mut resp = NetSockRpcMsg {
                opcode: req.opcode,
                req_id: req.req_id,
                trace_id: req.trace_id,
                sock_id: 0,
                errno: 0,
                payload_len: 0,
                ..NetSockRpcMsg::default()
            };

            if let Err(errno) = validate_request_trace_id(req.trace_id) {
                resp.errno = errno;
                if !send_v0_response_or_log(&mut ipc, &resp) {
                    break;
                }
                continue;
            }

            let Some(op) = abi::net::NetSockOpcode::from_raw(req.opcode) else {
                resp.errno = -(abi::errno::EINVAL as i32);
                if !send_v0_response_or_log(&mut ipc, &resp) {
                    break;
                }
                continue;
            };
            let receipt_binding = send_request_receipt_binding(&req);

            match op {
                abi::net::NetSockOpcode::Bind => match self.sock_state.alloc_socket(req.local_port)
                {
                    Ok(sock_id) => {
                        resp.sock_id = sock_id;
                        resp.local_port = self
                            .sock_state
                            .slot_mut_by_sock_id(sock_id)
                            .map(|slot| slot.local_port)
                            .unwrap_or(req.local_port);
                        resp.errno = 0;
                        match self.send_udp_probe_port(resp.local_port) {
                            Ok(_receipt) => {}
                            Err(error) => {
                                serial_println!("[NET][sock] bind knock tx err={:?}", error);
                            }
                        }
                    }
                    Err(errno) => {
                        resp.errno = errno;
                    }
                },
                abi::net::NetSockOpcode::Bind6 => {
                    match self.sock_state.alloc_socket_v6(req.local_port) {
                        Ok(sock_id) => {
                            resp.sock_id = sock_id;
                            resp.local_port = self
                                .sock_state
                                .slot_mut_by_sock_id(sock_id)
                                .map(|slot| slot.local_port)
                                .unwrap_or(req.local_port);
                            resp.errno = 0;
                        }
                        Err(errno) => {
                            resp.errno = errno;
                        }
                    }
                }
                abi::net::NetSockOpcode::Close => {
                    resp.errno = match self.sock_state.release_socket(req.sock_id) {
                        Ok(()) => 0,
                        Err(errno) => errno,
                    };
                }
                abi::net::NetSockOpcode::Send => {
                    let Some(slot) = self.sock_state.slot_mut_by_sock_id(req.sock_id) else {
                        resp.errno = -(abi::errno::ENOENT as i32);
                        if !send_v0_response_or_log(&mut ipc, &resp) {
                            break;
                        }
                        continue;
                    };
                    let len = (req.payload_len as usize).min(abi::net::NET_SOCK_MAX_PAYLOAD);
                    let payload = &req.payload[..len];
                    let src_port = slot.local_port;
                    let dst_ip = Ipv4Addr(req.dst_ip);
                    let dst_port = req.dst_port;
                    match self.sock_send_udp(src_port, dst_ip, dst_port, payload) {
                        Ok(_receipt) => {
                            resp.errno = 0;
                        }
                        Err(err) => {
                            resp.errno = map_tx_publication_error(err);
                        }
                    }
                }
                abi::net::NetSockOpcode::Send6 => {
                    let Some(slot) = self.sock_state.slot_mut_by_sock_id(req.sock_id) else {
                        resp.errno = -(abi::errno::ENOENT as i32);
                        if !send_v0_response_or_log(&mut ipc, &resp) {
                            break;
                        }
                        continue;
                    };
                    if !slot.ipv6 {
                        resp.errno = -(abi::errno::EINVAL as i32);
                        if !send_v0_response_or_log(&mut ipc, &resp) {
                            break;
                        }
                        continue;
                    }
                    let len = (req.payload_len as usize).min(abi::net::NET_SOCK_MAX_PAYLOAD);
                    if len < 18 {
                        resp.errno = -(abi::errno::EINVAL as i32);
                        if !send_v0_response_or_log(&mut ipc, &resp) {
                            break;
                        }
                        continue;
                    }
                    let mut ip = [0u8; 16];
                    ip.copy_from_slice(&req.payload[..16]);
                    let dst_ip = Ipv6Addr(ip);
                    let dst_port = u16::from_be_bytes([req.payload[16], req.payload[17]]);
                    let payload = &req.payload[18..len];
                    let src_port = slot.local_port;
                    match self.sock_send_udp6(src_port, dst_ip, dst_port, payload) {
                        Ok(_receipt) => {
                            resp.errno = 0;
                        }
                        Err(err) => {
                            resp.errno = map_tx_publication_error(err);
                        }
                    }
                }
                abi::net::NetSockOpcode::Recv => {
                    let Some(slot) = self.sock_state.slot_mut_by_sock_id(req.sock_id) else {
                        resp.errno = -(abi::errno::ENOENT as i32);
                        if !send_v0_response_or_log(&mut ipc, &resp) {
                            break;
                        }
                        continue;
                    };
                    if slot.ipv6 {
                        resp.errno = -(abi::errno::EINVAL as i32);
                        if !send_v0_response_or_log(&mut ipc, &resp) {
                            break;
                        }
                        continue;
                    }
                    if let Some(dat) = slot.rxq.pop_front() {
                        let data_len = dat.len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16) as usize;
                        resp.errno = 0;
                        resp.src_ip = dat.src_ip;
                        resp.src_port = dat.src_port;
                        resp.payload_len = data_len as u16;
                        resp.payload = dat.payload;
                        trace_dns_udp_payload_summary(
                            "netsock-v0-recv4",
                            dat.src_port,
                            slot.local_port,
                            &dat.payload[..data_len],
                        );
                    } else {
                        resp.errno = -(abi::errno::EAGAIN as i32);
                    }
                }
                abi::net::NetSockOpcode::RecvAvailable => {
                    let Some(slot) = self.sock_state.slot_mut_by_sock_id(req.sock_id) else {
                        resp.errno = -(abi::errno::ENOENT as i32);
                        if !send_v0_response_or_log(&mut ipc, &resp) {
                            break;
                        }
                        continue;
                    };
                    if slot.ipv6 {
                        resp.errno = -(abi::errno::EINVAL as i32);
                        if !send_v0_response_or_log(&mut ipc, &resp) {
                            break;
                        }
                        continue;
                    }
                    resp.errno = 0;
                    resp.local_port = slot.local_port;
                    resp.payload_len = slot
                        .rxq
                        .front()
                        .map(|dat| dat.len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16))
                        .unwrap_or(0);
                }
                abi::net::NetSockOpcode::Recv6 => {
                    let Some(slot) = self.sock_state.slot_mut_by_sock_id(req.sock_id) else {
                        resp.errno = -(abi::errno::ENOENT as i32);
                        if !send_v0_response_or_log(&mut ipc, &resp) {
                            break;
                        }
                        continue;
                    };
                    if !slot.ipv6 {
                        resp.errno = -(abi::errno::EINVAL as i32);
                        if !send_v0_response_or_log(&mut ipc, &resp) {
                            break;
                        }
                        continue;
                    }
                    if let Some(dat) = slot.rxq.pop_front() {
                        resp.errno = 0;
                        let data_len = dat.len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16) as usize;
                        resp.payload_len = (18 + data_len) as u16;
                        resp.payload[..16].copy_from_slice(&dat.src_ip6);
                        let port = dat.src_port.to_be_bytes();
                        resp.payload[16] = port[0];
                        resp.payload[17] = port[1];
                        resp.payload[18..18 + data_len].copy_from_slice(&dat.payload[..data_len]);
                        resp.src_port = dat.src_port;
                        trace_dns_udp_payload_summary(
                            "netsock-v0-recv6",
                            dat.src_port,
                            slot.local_port,
                            &dat.payload[..data_len],
                        );
                    } else {
                        resp.errno = -(abi::errno::EAGAIN as i32);
                    }
                }
                abi::net::NetSockOpcode::NetCfgGet => {
                    let size = mem::size_of::<abi::net::NetCfgV1>();
                    if size <= abi::net::NET_SOCK_MAX_PAYLOAD {
                        unsafe {
                            ptr::copy_nonoverlapping(
                                &self.net_cfg as *const abi::net::NetCfgV1 as *const u8,
                                resp.payload.as_mut_ptr(),
                                size,
                            );
                        }
                        resp.payload_len = size as u16;
                        resp.errno = 0;
                    } else {
                        resp.errno = -(abi::errno::EINVAL as i32);
                    }
                }
                abi::net::NetSockOpcode::NetCfgGetV2 => {
                    let size = mem::size_of::<abi::net::NetCfgV2>();
                    if size <= abi::net::NET_SOCK_MAX_PAYLOAD {
                        let cfg = self.net_cfg_v2();
                        unsafe {
                            ptr::copy_nonoverlapping(
                                &cfg as *const abi::net::NetCfgV2 as *const u8,
                                resp.payload.as_mut_ptr(),
                                size,
                            );
                        }
                        resp.payload_len = size as u16;
                        resp.errno = 0;
                    } else {
                        resp.errno = -(abi::errno::EINVAL as i32);
                    }
                }
                abi::net::NetSockOpcode::DiagQueueHealth => {
                    let size = mem::size_of::<abi::net::NetQueueHealthV1>();
                    if size <= abi::net::NET_SOCK_MAX_PAYLOAD {
                        let snapshot = self.queue_health_snapshot();
                        unsafe {
                            ptr::copy_nonoverlapping(
                                &snapshot as *const abi::net::NetQueueHealthV1 as *const u8,
                                resp.payload.as_mut_ptr(),
                                size,
                            );
                        }
                        resp.payload_len = size as u16;
                        resp.errno = 0;
                    } else {
                        resp.errno = -(abi::errno::EINVAL as i32);
                    }
                }
                abi::net::NetSockOpcode::NetCfgSetDnsOverride => {
                    let size = mem::size_of::<abi::net::NetDnsOverrideV1>();
                    if (req.payload_len as usize) < size {
                        resp.errno = -(abi::errno::EINVAL as i32);
                    } else {
                        let mut override_cfg = abi::net::NetDnsOverrideV1::default();
                        unsafe {
                            ptr::copy_nonoverlapping(
                                req.payload.as_ptr(),
                                &mut override_cfg as *mut _ as *mut u8,
                                size,
                            );
                        }
                        let ip = Ipv4Addr(override_cfg.ip);
                        if override_cfg.port == 0 || ip.0 == [0; 4] {
                            self.dns_override.active = false;
                            self.dns_override.ip = Ipv4Addr([0; 4]);
                            self.dns_override.port = 0;
                        } else {
                            self.dns_override.active = true;
                            self.dns_override.ip = ip;
                            self.dns_override.port = override_cfg.port;
                        }
                        self.dns_server_mac = None;
                        self.dns_last_arp = 0;
                        self.dns_pending_v1 = None;
                        resp.errno = 0;
                    }
                }
                abi::net::NetSockOpcode::DhcpStart => {
                    let now_ticks = self.now_ticks();
                    self.dns_override.active = false;
                    if matches!(self.dhcp.phase, DhcpPhase::Idle) {
                        self.dhcp_start(now_ticks);
                    }
                    if matches!(self.dhcp.phase, DhcpPhase::Bound) {
                        resp.errno = 0;
                    } else {
                        resp.errno = -(abi::errno::EAGAIN as i32);
                    }
                }
                abi::net::NetSockOpcode::DnsResolve | abi::net::NetSockOpcode::DnsResolve6 => {
                    let name_len = req.payload_len as usize;
                    if name_len == 0 || name_len > self.dns.name_buf.len() {
                        resp.errno = -(abi::errno::EINVAL as i32);
                    } else {
                        let name = &req.payload[..name_len];
                        let qtype = if matches!(op, abi::net::NetSockOpcode::DnsResolve6) {
                            DNS_QTYPE_AAAA
                        } else {
                            DNS_QTYPE_A
                        };
                        let same_name = self.dns.name_len == name_len
                            && self.dns.name_buf[..name_len] == name[..]
                            && self.dns.query_type == qtype;
                        if matches!(self.dns.phase, DnsPhase::Idle) || !same_name {
                            let now_ticks = self.now_ticks();
                            if let Err(err) = self.dns_start(now_ticks, name, qtype) {
                                resp.errno = match err {
                                    Error::NotFound => -(abi::errno::ENOENT as i32),
                                    Error::InvalidArgument => -(abi::errno::EINVAL as i32),
                                    _ => -(abi::errno::EACCES as i32),
                                };
                            } else {
                                resp.errno = -(abi::errno::EAGAIN as i32);
                            }
                        } else {
                            match self.dns.phase {
                                DnsPhase::Querying => {
                                    resp.errno = -(abi::errno::EAGAIN as i32);
                                }
                                DnsPhase::Done => {
                                    if qtype == DNS_QTYPE_AAAA {
                                        resp.payload[..16].copy_from_slice(&self.dns.result_ip6.0);
                                        let ttl = self.dns.ttl.to_le_bytes();
                                        resp.payload[16..20].copy_from_slice(&ttl);
                                        resp.payload_len = 20;
                                        resp.errno = 0;
                                    } else {
                                        resp.src_ip = self.dns.result_ip.0;
                                        let ttl = self.dns.ttl.to_le_bytes();
                                        resp.payload[..4].copy_from_slice(&ttl);
                                        resp.payload_len = 4;
                                        resp.errno = 0;
                                    }
                                    self.dns.phase = DnsPhase::Idle;
                                }
                                DnsPhase::Failed => {
                                    resp.errno = -(abi::errno::ENOENT as i32);
                                    self.dns.phase = DnsPhase::Idle;
                                }
                                DnsPhase::Idle => {}
                            }
                        }
                    }
                }
                abi::net::NetSockOpcode::TcpLocalBind
                | abi::net::NetSockOpcode::TcpLocalListen
                | abi::net::NetSockOpcode::TcpLocalAccept => {
                    resp.errno = -(abi::errno::EOPNOTSUPP as i32);
                }
                abi::net::NetSockOpcode::TcpOpen => {
                    let dst_ip = Ipv4Addr(req.dst_ip);
                    let dst_port = req.dst_port;
                    let (errno, sock_id) = self.tcp_open_request(
                        TcpOwner::V0,
                        abi::net::stream::SocketStreams::Rpc,
                        req.req_id,
                        req.trace_id,
                        dst_ip,
                        dst_port,
                    );
                    resp.errno = errno;
                    resp.sock_id = sock_id;
                }
                abi::net::NetSockOpcode::TcpOpen6 => {
                    let len = (req.payload_len as usize).min(abi::net::NET_SOCK_MAX_PAYLOAD);
                    if len < 18 {
                        resp.errno = -(abi::errno::EINVAL as i32);
                    } else {
                        let mut ip = [0u8; 16];
                        ip.copy_from_slice(&req.payload[..16]);
                        let dst_ip = Ipv6Addr(ip);
                        let dst_port = u16::from_be_bytes([req.payload[16], req.payload[17]]);
                        let (errno, sock_id) = self.tcp_open_request_v6(
                            TcpOwner::V0,
                            abi::net::stream::SocketStreams::Rpc,
                            req.req_id,
                            req.trace_id,
                            dst_ip,
                            dst_port,
                        );
                        resp.errno = errno;
                        resp.sock_id = sock_id;
                    }
                }
                abi::net::NetSockOpcode::TcpSend => {
                    let len = req.payload_len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16) as usize;
                    match self.tcp_send_request(TcpOwner::V0, req.sock_id, &req.payload[..len]) {
                        Ok(sent) => resp.payload_len = sent,
                        Err(errno) => resp.errno = errno,
                    }
                }
                abi::net::NetSockOpcode::TcpRecv
                | abi::net::NetSockOpcode::TcpRecvWait
                | abi::net::NetSockOpcode::TcpPeek
                | abi::net::NetSockOpcode::TcpPeekWait => {
                    use abi::net::NetSockOpcode::{TcpPeek, TcpPeekWait};
                    let peek = matches!(op, TcpPeek | TcpPeekWait);
                    let recv_cap = tcp_recv_response_capacity(req.payload_len);
                    match self.tcp_recv_request(
                        TcpOwner::V0,
                        req.sock_id,
                        &mut resp.payload[..recv_cap],
                        peek,
                    ) {
                        Ok(len) => {
                            resp.payload_len = len as u16;
                            resp.errno = 0;
                        }
                        Err(errno) => {
                            resp.errno = errno;
                        }
                    }
                }
                abi::net::NetSockOpcode::TcpShutdown => {
                    resp.errno = -(abi::errno::EOPNOTSUPP as i32);
                }
                abi::net::NetSockOpcode::TcpClose => {
                    resp.errno = self.tcp_close_request(TcpOwner::V0, req.sock_id);
                }
            }

            match ipc.send_response(&resp) {
                Ok(_) => {
                    trace_sent_v0_response_with_receipt_binding(&resp, receipt_binding);
                    if option_env!("KAGIROI_GPU_PERF_MODE").is_none()
                        && should_trace_sock_send(resp.opcode, resp.errno)
                    {
                        serial_println!(
                            "[NET][sock] send opcode={} req_id={} trace_id={} errno={} sock_id={} payload_len={}",
                            resp.opcode,
                            resp.req_id,
                            resp.trace_id,
                            resp.errno,
                            resp.sock_id,
                            resp.payload_len
                        );
                    }
                }
                Err(err) => {
                    serial_println!("[NET][sock] send_response err={:?}", err);
                    break;
                }
            }
        }

        self.sock_ipc = Some(ipc);

        let v1_work = self.poll_net_socket_ipc_v1();
        did_work || v1_work
    }
    fn poll_net_socket_ipc_v1(&mut self) -> bool {
        self.discover_delayed_v1_ipc_slots();
        if self.sock_ipc_v1.is_empty() || self.sock_state_v1.is_empty() {
            return false;
        }
        let mut did_work = false;
        let slots = core::cmp::min(self.sock_ipc_v1.len(), self.sock_state_v1.len());
        for idx in 0..slots {
            let slot_index = self.sock_ipc_v1[idx].slot_index();
            let log_doorbell_issue =
                self.dbg_poll_counter < 64 || (self.dbg_poll_counter & 0x3ff) == 0;
            {
                let ipc = &mut self.sock_ipc_v1[idx];
                if let Err(err) = ipc.ensure_req_doorbell_published() {
                    if log_doorbell_issue {
                        serial_println!(
                            "[NET][sock] req doorbell(v1) unavailable slot={} err={:?}",
                            slot_index,
                            err
                        );
                    }
                    // The request doorbell is an acceleration path from client to
                    // NetworkOS. Clients without signal rights still make progress
                    // through the shared request ring, so keep polling the slot and
                    // let response readiness/backpressure decide fail-closed status.
                }
            }
            if let Err(err) = self.sync_v1_slot_identity(idx, slot_index) {
                if log_doorbell_issue {
                    serial_println!(
                        "[NET][sock] v1 slot sync err slot={} err={:?}",
                        slot_index,
                        err
                    );
                }
                continue;
            }
            {
                let ipc = &mut self.sock_ipc_v1[idx];
                if let Err(err) = ipc.try_load_resp_doorbell() {
                    if log_doorbell_issue {
                        serial_println!(
                            "[NET][sock] resp doorbell(v1) unavailable slot={} err={:?}",
                            slot_index,
                            err
                        );
                    }
                    continue;
                } else {
                    // Orchestrator health: v1 network lane uses a dedicated heartbeat doorbell.
                    if should_signal_v1_heartbeat(slot_index, self.dbg_poll_counter) {
                        match ipc.try_load_heartbeat_doorbell() {
                            Ok(doorbell) => {
                                let ok = libos_common::eventtx::event_signal(&doorbell).is_ok();
                                if !ok {
                                    ipc.invalidate_heartbeat_doorbell_cache();
                                }
                                if self.dbg_poll_counter < 64
                                    || (self.dbg_poll_counter & 0x3ff) == 0
                                {
                                    serial_println!(
                                        "[NET][hb] orch signal(v1) ok={} iter={}",
                                        ok as u8,
                                        self.dbg_poll_counter
                                    );
                                }
                            }
                            Err(err) => {
                                if log_doorbell_issue {
                                    serial_println!(
                                        "[NET][hb] heartbeat doorbell(v1) err slot={} err={:?}",
                                        slot_index,
                                        err
                                    );
                                }
                            }
                        }
                    }
                }
            }
            match self.retry_dns_pending_v1_for_slot(idx, slot_index, &mut did_work) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(_) => continue,
            }
            match self.retry_tcp_open_pending_v1_for_slot(idx, slot_index, &mut did_work) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(_) => continue,
            }
            match self.retry_tcp_recv_pending_v1_for_slot(idx, slot_index, &mut did_work) {
                Ok(true) => continue,
                Ok(false) => {}
                Err(_) => continue,
            }
            {
                let pending_response = self.resp_pending_v1[idx].map(|pending| pending.msg);
                let resend = {
                    let pending_slot = &mut self.resp_pending_v1[idx];
                    let ipc = &mut self.sock_ipc_v1[idx];
                    retry_pending_v1_response_or_fail_closed(slot_index, ipc, pending_slot)
                };
                match resend {
                    Ok(Some(V1ResponseSendState::Idle)) => {}
                    Ok(Some(V1ResponseSendState::Sent)) => {
                        if let Some(resp) = pending_response {
                            self.note_v1_response_sent_handoff(idx, slot_index, &resp);
                        }
                        did_work = true;
                        continue;
                    }
                    Ok(Some(V1ResponseSendState::DeferredWouldBlock)) => {
                        let mut bypass_for_async_tcp_open = false;
                        let mut preview_req = NetSockRpcMsg::default();
                        if self.sock_ipc_v1[idx]
                            .peek_request_v1(&mut preview_req)
                            .is_ok()
                        {
                            let policy = NetNamespacePolicy::new(self.sock_state_v1[idx].net_ns);
                            bypass_for_async_tcp_open =
                                tcp_open_request_can_bypass_pending_response(&preview_req, policy);
                        }
                        if !bypass_for_async_tcp_open {
                            continue;
                        }
                        let count = NETWORK_TCP_OPEN_BYPASS_PENDING_RESPONSE_LOG_COUNT
                            .fetch_add(1, AtomicOrdering::Relaxed);
                        if count < 64 || (count & 0x3ff) == 0 {
                            serial_println!(
                                "[NET][sock] pending_response_bypass(v1) slot={} poll_counter={} opcode={} req_id={} trace_id={}",
                                slot_index,
                                self.dbg_poll_counter,
                                preview_req.opcode,
                                preview_req.req_id,
                                preview_req.trace_id
                            );
                        }
                    }
                    Ok(None) => {
                        if let Err(err) = self.sync_v1_slot_identity(idx, slot_index) {
                            if log_doorbell_issue {
                                serial_println!(
                                    "[NET][sock] v1 slot sync err slot={} err={:?}",
                                    slot_index,
                                    err
                                );
                            }
                        }
                        // No pending response means this slot can still contain new
                        // requests. The app lane may not expose a response owner until
                        // after NetworkOS drains the first bind request.
                    }
                    Err(_) => continue,
                }
            }
            self.sock_state_v1[idx].reap_datagrams();
            if self.resp_pending_v1[idx].is_none()
                && (self.retry_linger_close(idx, slot_index)
                    || self.retry_local_wait(idx, slot_index))
            {
                did_work = true;
                continue;
            }
            // Diagnose v1 network/app header visibility early during bringup.
            // Keep this low-frequency to avoid bloating serial.log.
            if DEBUG_RING_WATCH
                && (slot_index == NETWORK_SOCKET_SLOT_INDEX || slot_index == APP_SOCKET_SLOT_INDEX)
                && (self.dbg_poll_counter < 64 || (self.dbg_poll_counter & 0x3ff) == 0)
            {
                use abi::net::NetSockRingHeaderV1;
                let req_base = lc::net_socket::req_base_uva_v1(slot_index);
                let hdr = unsafe { &*(req_base as *const NetSockRingHeaderV1) };
                let latch = lc::net_socket::v1_u32_load(&hdr.reserved0, AtomicOrdering::Acquire);
                let head = lc::net_socket::v1_u32_load(&hdr.head, AtomicOrdering::Acquire);
                let tail = lc::net_socket::v1_u32_load(&hdr.tail, AtomicOrdering::Acquire);
                let client_pid =
                    lc::net_socket::v1_u32_load(&hdr.client_pid, AtomicOrdering::Acquire);
                let doorbell_ready =
                    lc::net_socket::v1_u32_load(&hdr.doorbell_ready, AtomicOrdering::Acquire);
                // Avoid UB/data-races: non-atomic header fields are only valid after the latch flips.
                let (magic, version, count, stride) = if latch == 1 {
                    (hdr.magic, hdr.version, hdr.entry_count, hdr.entry_stride)
                } else {
                    (0, 0, 0, 0)
                };
                serial_println!(
                    "[NET][sock][dbg] v1 req hdr slot={} iter={} latch={} magic=0x{:08x} ver={} count={} stride={} head={} tail={} client_pid={} doorbell_ready={}",
                    slot_index,
                    self.dbg_poll_counter,
                    latch,
                    magic,
                    version,
                    count,
                    stride,
                    head,
                    tail,
                    client_pid,
                    doorbell_ready
                );
            }

            // Mirror the visibility probe for the generic DiagnosticsOS slot to rule out
            // ring/DMA contamination or mismatched PFNs.
            if DEBUG_RING_WATCH
                && slot_index == DIAGNOSTICS_SLOT_INDEX
                && (self.dbg_poll_counter < 64 || (self.dbg_poll_counter & 0x3ff) == 0)
            {
                use abi::net::NetSockRingHeaderV1;
                let req_base = lc::net_socket::req_base_uva_v1(slot_index);
                let hdr = unsafe { &*(req_base as *const NetSockRingHeaderV1) };
                let latch = lc::net_socket::v1_u32_load(&hdr.reserved0, AtomicOrdering::Acquire);
                let head = lc::net_socket::v1_u32_load(&hdr.head, AtomicOrdering::Acquire);
                let tail = lc::net_socket::v1_u32_load(&hdr.tail, AtomicOrdering::Acquire);
                let client_pid =
                    lc::net_socket::v1_u32_load(&hdr.client_pid, AtomicOrdering::Acquire);
                let doorbell_ready =
                    lc::net_socket::v1_u32_load(&hdr.doorbell_ready, AtomicOrdering::Acquire);
                let (magic, version, count, stride) = if latch == 1 {
                    (hdr.magic, hdr.version, hdr.entry_count, hdr.entry_stride)
                } else {
                    (0, 0, 0, 0)
                };
                serial_println!(
                    "[NET][sock][dbg] v1 req hdr slot={} iter={} latch={} magic=0x{:08x} ver={} count={} stride={} head={} tail={} client_pid={} doorbell_ready={}",
                    slot_index,
                    self.dbg_poll_counter,
                    latch,
                    magic,
                    version,
                    count,
                    stride,
                    head,
                    tail,
                    client_pid,
                    doorbell_ready
                );
            }

            if DEBUG_RING_WATCH && slot_index == NETWORK_SOCKET_SLOT_INDEX {
                use abi::net::NetSockRingHeaderV1;
                use core::sync::atomic::AtomicBool;
                static V1_NETWORK_SLOT_LATCH1_LOGGED: AtomicBool = AtomicBool::new(false);
                let req_base = lc::net_socket::req_base_uva_v1(slot_index);
                let hdr = unsafe { &*(req_base as *const NetSockRingHeaderV1) };
                let latch = lc::net_socket::v1_u32_load(&hdr.reserved0, AtomicOrdering::Acquire);
                let client_pid =
                    lc::net_socket::v1_u32_load(&hdr.client_pid, AtomicOrdering::Acquire);
                if latch == 1 && !V1_NETWORK_SLOT_LATCH1_LOGGED.swap(true, AtomicOrdering::AcqRel) {
                    serial_println!(
                        "[NET][sock][dbg] v1 slot={} latch=1 head={} tail={} client_pid={}",
                        slot_index,
                        lc::net_socket::v1_u32_load(&hdr.head, AtomicOrdering::Acquire,),
                        lc::net_socket::v1_u32_load(&hdr.tail, AtomicOrdering::Acquire,),
                        client_pid
                    );
                }
            }

            if DEBUG_RING_WATCH && slot_index == APP_SOCKET_SLOT_INDEX {
                use abi::net::NetSockRingHeaderV1;
                use core::sync::atomic::AtomicBool;
                static V1_APP_SLOT_PENDING_LOGGED: AtomicBool = AtomicBool::new(false);
                let req_base = lc::net_socket::req_base_uva_v1(slot_index);
                let hdr = unsafe { &*(req_base as *const NetSockRingHeaderV1) };
                let latch = lc::net_socket::v1_u32_load(&hdr.reserved0, AtomicOrdering::Acquire);
                let head = lc::net_socket::v1_u32_load(&hdr.head, AtomicOrdering::Acquire);
                let tail = lc::net_socket::v1_u32_load(&hdr.tail, AtomicOrdering::Acquire);
                let client_pid =
                    lc::net_socket::v1_u32_load(&hdr.client_pid, AtomicOrdering::Acquire);
                if latch == 1
                    && head != tail
                    && !V1_APP_SLOT_PENDING_LOGGED.swap(true, AtomicOrdering::AcqRel)
                {
                    serial_println!(
                        "[NET][sock][dbg] v1 app slot pending slot={} iter={} head={} tail={} client_pid={} doorbell_ready={}",
                        slot_index,
                        self.dbg_poll_counter,
                        head,
                        tail,
                        client_pid,
                        lc::net_socket::v1_u32_load(&hdr.doorbell_ready, AtomicOrdering::Acquire)
                    );
                }
            }

            // Low-frequency visibility check for req ring header (helps diagnose cross-process sharing issues).
            if DEBUG_RING_WATCH
                && (slot_index == NETWORK_SOCKET_SLOT_INDEX || slot_index == APP_SOCKET_SLOT_INDEX)
                && (self.dbg_poll_counter < 32 || (self.dbg_poll_counter & 0x3ff) == 0)
            {
                if let Ok(snap) = self.sock_ipc_v1[idx].debug_req_snapshot_v1() {
                    serial_println!(
                        "[NET][sock] v1 req snap slot={} head={} tail={} head_status={} tail_status={} client_pid={}",
                        snap.slot,
                        snap.head,
                        snap.tail,
                        snap.head_status,
                        snap.tail_status,
                        snap.client_pid
                    );
                }
            }
            if DEBUG_RING_WATCH
                && slot_index == DIAGNOSTICS_SLOT_INDEX
                && (self.dbg_poll_counter < 32 || (self.dbg_poll_counter & 0x3ff) == 0)
            {
                if let Ok(snap) = self.sock_ipc_v1[idx].debug_req_snapshot_v1() {
                    serial_println!(
                        "[NET][sock] v1 req snap slot={} head={} tail={} head_status={} tail_status={} client_pid={}",
                        snap.slot,
                        snap.head,
                        snap.tail,
                        snap.head_status,
                        snap.tail_status,
                        snap.client_pid
                    );
                }
            }

            if slot_index == APP_SOCKET_SLOT_INDEX {
                if let Ok(snap) = self.sock_ipc_v1[idx].debug_req_snapshot_v1() {
                    let count =
                        NETWORK_APP_SLOT_SCAN_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
                    if count < 16 || (count & 0xfff) == 0 {
                        serial_println!(
                            "[NET][sock] app_slot_scan(v1) slot={} poll_counter={} head={} tail={} head_status={} head_opcode={} head_req_id={} head_trace_id={} tail_status={} client_pid={}",
                            snap.slot,
                            self.dbg_poll_counter,
                            snap.head,
                            snap.tail,
                            snap.head_status,
                            snap.head_opcode,
                            snap.head_req_id,
                            snap.head_trace_id,
                            snap.tail_status,
                            snap.client_pid
                        );
                    }
                    let tcp_open_opcode = abi::net::NetSockOpcode::TcpOpen as u32;
                    let tcp_open6_opcode = abi::net::NetSockOpcode::TcpOpen6 as u32;
                    if snap.head != snap.tail
                        && (snap.head_opcode == tcp_open_opcode
                            || snap.head_opcode == tcp_open6_opcode)
                    {
                        let count =
                            NETWORK_TCP_OPEN_SCAN_LOG_COUNT.fetch_add(1, AtomicOrdering::Relaxed);
                        if count < 128 || (count & 0x3ff) == 0 {
                            serial_println!(
                                "[NET][sock] tcp_open_scan(v1) slot={} poll_counter={} head={} tail={} head_status={} head_opcode={} head_req_id={} head_trace_id={} tail_status={} client_pid={}",
                                snap.slot,
                                self.dbg_poll_counter,
                                snap.head,
                                snap.tail,
                                snap.head_status,
                                snap.head_opcode,
                                snap.head_req_id,
                                snap.head_trace_id,
                                snap.tail_status,
                                snap.client_pid
                            );
                        }
                    }
                }
            }

            for _ in 0..32 {
                let mut req = NetSockRpcMsg::default();
                let (client_pid, client_net_ns) = (
                    self.sock_state_v1[idx].client_pid,
                    self.sock_state_v1[idx].net_ns,
                );
                let recv_res = {
                    let ipc = &mut self.sock_ipc_v1[idx];
                    ipc.try_recv_request_for_owner(&mut req, client_pid, client_net_ns)
                };
                match recv_res {
                    Ok(()) => {
                        did_work = true;
                        let (req_head, req_tail) =
                            match self.sock_ipc_v1[idx].debug_req_snapshot_v1() {
                                Ok(snap) => (snap.head, snap.tail),
                                Err(_) => (0, 0),
                            };
                        emit_network_socket_request_consumed_v1(
                            slot_index,
                            &req,
                            req_head,
                            req_tail,
                            client_pid,
                            client_net_ns,
                        );
                    }
                    Err(Error::NotFound) => {
                        // Diagnose "tail advanced but entry not visible" / ordering issues (low frequency).
                        if DEBUG_RING_WATCH
                            && (self.dbg_poll_counter < 128 || (self.dbg_poll_counter & 0x3ff) == 0)
                        {
                            if let Ok(snap) = self.sock_ipc_v1[idx].debug_req_snapshot_v1() {
                                if snap.head != snap.tail {
                                    serial_println!(
                                        "[NET][sock] v1 pending but pop NotFound slot={} head={} tail={} head_status={} head_opcode={} head_req_id={} head_trace_id={} tail_status={} client_pid={}",
                                        snap.slot,
                                        snap.head,
                                        snap.tail,
                                        snap.head_status,
                                        snap.head_opcode,
                                        snap.head_req_id,
                                        snap.head_trace_id,
                                        snap.tail_status,
                                        snap.client_pid
                                    );
                                }
                            }
                        }
                        if let Ok(snap) = self.sock_ipc_v1[idx].debug_req_snapshot_v1() {
                            let tcp_open_opcode = abi::net::NetSockOpcode::TcpOpen as u32;
                            let tcp_open6_opcode = abi::net::NetSockOpcode::TcpOpen6 as u32;
                            if snap.head != snap.tail
                                && (snap.head_opcode == tcp_open_opcode
                                    || snap.head_opcode == tcp_open6_opcode)
                            {
                                let count = NETWORK_TCP_OPEN_NOTFOUND_LOG_COUNT
                                    .fetch_add(1, AtomicOrdering::Relaxed);
                                if count < 128 || (count & 0x3ff) == 0 {
                                    serial_println!(
                                        "[NET][sock] v1 tcp_open pending but pop NotFound slot={} head={} tail={} head_status={} head_opcode={} head_req_id={} head_trace_id={} tail_status={} client_pid={} poll_counter={}",
                                        snap.slot,
                                        snap.head,
                                        snap.tail,
                                        snap.head_status,
                                        snap.head_opcode,
                                        snap.head_req_id,
                                        snap.head_trace_id,
                                        snap.tail_status,
                                        snap.client_pid,
                                        self.dbg_poll_counter
                                    );
                                }
                            }
                        }
                        break;
                    }
                    Err(err) => {
                        serial_println!(
                            "[NET][sock] recv_request(v1) slot={} err={:?}",
                            slot_index,
                            err
                        );
                        break;
                    }
                }
                if should_trace_sock_recv(req.opcode) {
                    serial_println!(
                        "[NET][sock] recv(v1) mode=virtio source=networkos_service slot={} opcode={} req_id={} trace_id={} sock_id={} local_port={} dst_port={} payload_len={}",
                        slot_index,
                        req.opcode,
                        req.req_id,
                        req.trace_id,
                        req.sock_id,
                        req.local_port,
                        req.dst_port,
                        req.payload_len
                    );
                }

                let mut resp = NetSockRpcMsg {
                    opcode: req.opcode,
                    req_id: req.req_id,
                    trace_id: req.trace_id,
                    sock_id: req.sock_id,
                    local_port: req.local_port,
                    dst_port: req.dst_port,
                    errno: 0,
                    payload_len: 0,
                    ..NetSockRpcMsg::default()
                };
                let mut send_resp = true;

                if let Err(errno) = validate_request_trace_id(req.trace_id) {
                    resp.errno = errno;
                    let send_res = {
                        let pending_slot = &mut self.resp_pending_v1[idx];
                        let ipc = &mut self.sock_ipc_v1[idx];
                        send_or_defer_v1_response_or_fail_closed(
                            slot_index,
                            ipc,
                            pending_slot,
                            resp,
                        )
                    };
                    match send_res {
                        Ok(Some(V1ResponseSendState::Sent)) => {
                            self.note_v1_response_sent_handoff(idx, slot_index, &resp);
                        }
                        Ok(Some(V1ResponseSendState::DeferredWouldBlock)) => break,
                        Ok(Some(V1ResponseSendState::Idle)) | Err(_) => break,
                        Ok(None) => {
                            if let Err(err) = self.sync_v1_slot_identity(idx, slot_index) {
                                serial_println!(
                                    "[NET][sock] v1 slot sync err slot={} err={:?}",
                                    slot_index,
                                    err
                                );
                            }
                            break;
                        }
                    }
                    continue;
                }

                let Some(op) = abi::net::NetSockOpcode::from_raw(req.opcode) else {
                    resp.errno = -(abi::errno::EINVAL as i32);
                    let send_res = {
                        let pending_slot = &mut self.resp_pending_v1[idx];
                        let ipc = &mut self.sock_ipc_v1[idx];
                        send_or_defer_v1_response_or_fail_closed(
                            slot_index,
                            ipc,
                            pending_slot,
                            resp,
                        )
                    };
                    match send_res {
                        Ok(Some(V1ResponseSendState::Sent)) => {
                            self.note_v1_response_sent_handoff(idx, slot_index, &resp);
                        }
                        Ok(Some(V1ResponseSendState::DeferredWouldBlock)) => break,
                        Ok(Some(V1ResponseSendState::Idle)) | Err(_) => break,
                        Ok(None) => {
                            if let Err(err) = self.sync_v1_slot_identity(idx, slot_index) {
                                serial_println!(
                                    "[NET][sock] v1 slot sync err slot={} err={:?}",
                                    slot_index,
                                    err
                                );
                            }
                            break;
                        }
                    }
                    continue;
                };
                let receipt_binding = send_request_receipt_binding(&req);
                let slot_net_ns = self.sock_state_v1[idx].net_ns;
                let policy = NetNamespacePolicy::new(slot_net_ns);
                use abi::net::NetSockOpcode as Op;
                match op {
                    Op::TcpLocalBind | Op::TcpLocalListen | Op::TcpLocalAccept => {
                        let owner = self.local_owner(idx);
                        resp.errno = self
                            .local_request(owner, op, &req, &mut resp)
                            .err()
                            .unwrap_or(0);
                        if op == Op::TcpLocalAccept
                            && req.local_port == 1
                            && resp.errno == -(abi::errno::EAGAIN as i32)
                        {
                            if self.local_waiters.len() < 4 * abi::net::NET_SOCK_STATE_MAX_SOCKETS {
                                self.local_waiters.push(LocalWait {
                                    owner,
                                    op,
                                    request: req,
                                });
                                send_resp = false;
                            }
                        }
                    }
                    Op::TcpOpen
                        if req.dst_ip == [127, 0, 0, 1]
                            && (policy.is_root_namespace()
                                || self.local_tcp.has_listener(slot_net_ns, req.dst_port)) =>
                    {
                        resp.errno = self
                            .local_request(self.local_owner(idx), op, &req, &mut resp)
                            .err()
                            .unwrap_or(0);
                    }
                    Op::TcpSend
                    | Op::TcpRecv
                    | Op::TcpRecvWait
                    | Op::TcpPeek
                    | Op::TcpPeekWait
                    | Op::TcpShutdown
                    | Op::TcpClose
                        if abi::net::is_local_tcp_socket(req.sock_id) =>
                    {
                        let owner = self.local_owner(idx);
                        resp.errno = self
                            .local_request(owner, op, &req, &mut resp)
                            .err()
                            .unwrap_or(0);
                        if matches!(op, Op::TcpRecvWait | Op::TcpPeekWait)
                            && resp.errno == -(abi::errno::EAGAIN as i32)
                            && self.local_waiters.len() < 4 * abi::net::NET_SOCK_STATE_MAX_SOCKETS
                        {
                            self.local_waiters.push(LocalWait {
                                owner,
                                op,
                                request: req,
                            });
                            send_resp = false;
                        }
                    }
                    abi::net::NetSockOpcode::Bind => {
                        let res = {
                            let state = &mut self.sock_state_v1[idx];
                            state.alloc_socket(req.local_port)
                        }
                        .and_then(|id| self.attach_datagram(idx, id, &req));
                        match res {
                            Ok(sock_id) => {
                                resp.sock_id = sock_id;
                                resp.local_port = self.sock_state_v1[idx]
                                    .slot_mut_by_sock_id(sock_id)
                                    .map(|slot| slot.local_port)
                                    .unwrap_or(req.local_port);
                                resp.errno = 0;
                                match self.send_udp_probe_port(resp.local_port) {
                                    Ok(_receipt) => {}
                                    Err(error) => {
                                        serial_println!(
                                            "[NET][sock] v1 bind knock tx err={:?}",
                                            error
                                        );
                                    }
                                }
                            }
                            Err(errno) => {
                                resp.errno = errno;
                            }
                        }
                    }
                    abi::net::NetSockOpcode::Bind6 => {
                        let res = {
                            let state = &mut self.sock_state_v1[idx];
                            state.alloc_socket_v6(req.local_port)
                        }
                        .and_then(|id| self.attach_datagram(idx, id, &req));
                        match res {
                            Ok(sock_id) => {
                                resp.sock_id = sock_id;
                                resp.local_port = self.sock_state_v1[idx]
                                    .slot_mut_by_sock_id(sock_id)
                                    .map(|slot| slot.local_port)
                                    .unwrap_or(req.local_port);
                                resp.errno = 0;
                            }
                            Err(errno) => {
                                resp.errno = errno;
                            }
                        }
                    }
                    abi::net::NetSockOpcode::Close => {
                        let state = &mut self.sock_state_v1[idx];
                        let epoch = if req.payload_len == 8 {
                            u64::from_le_bytes(req.payload[..8].try_into().unwrap())
                        } else {
                            0
                        };
                        resp.errno = match state.release_datagram(req.sock_id, epoch) {
                            Ok(()) => 0,
                            Err(errno) => errno,
                        };
                    }
                    abi::net::NetSockOpcode::Send => {
                        let len = (req.payload_len as usize).min(abi::net::NET_SOCK_MAX_PAYLOAD);
                        let payload = &req.payload[..len];
                        // sock_id 0: the implicit bind of a never-bound socket.
                        let send_socket = self.sock_state_v1[idx]
                            .send_socket(req.sock_id, false)
                            .and_then(|(id, created)| {
                                if created {
                                    self.attach_datagram(idx, id, &req)?;
                                }
                                Ok((id, created))
                            });
                        let Some(src_port) = ({
                            let state = &mut self.sock_state_v1[idx];
                            send_socket.ok().and_then(|(sock_id, _)| {
                                state.slot_mut_by_sock_id(sock_id).map(|s| s.local_port)
                            })
                        }) else {
                            resp.errno = match send_socket {
                                Err(errno) => errno,
                                Ok(_) => -(abi::errno::ENOENT as i32),
                            };
                            let send_res = {
                                let pending_slot = &mut self.resp_pending_v1[idx];
                                let ipc = &mut self.sock_ipc_v1[idx];
                                send_or_defer_v1_response_with_receipt_binding_or_fail_closed(
                                    slot_index,
                                    ipc,
                                    pending_slot,
                                    resp,
                                    receipt_binding,
                                )
                            };
                            match send_res {
                                Ok(Some(V1ResponseSendState::Sent)) => {
                                    self.note_v1_response_sent_handoff(idx, slot_index, &resp);
                                }
                                Ok(Some(V1ResponseSendState::DeferredWouldBlock)) => break,
                                Ok(Some(V1ResponseSendState::Idle)) | Err(_) => break,
                                Ok(None) => {
                                    if let Err(err) = self.sync_v1_slot_identity(idx, slot_index) {
                                        serial_println!(
                                            "[NET][sock] v1 slot sync err slot={} err={:?}",
                                            slot_index,
                                            err
                                        );
                                    }
                                    break;
                                }
                            }
                            continue;
                        };
                        resp.local_port = src_port;
                        resp.dst_port = req.dst_port;
                        let dst_ip = Ipv4Addr(req.dst_ip);
                        let dst_port = req.dst_port;
                        match policy.route_ipv4(dst_ip) {
                            NamespaceRoute::Deny => {
                                resp.errno = -(abi::errno::EPERM as i32);
                                serial_println!(
                                    "[NET][ns] deny slot={} op=send ns=0x{:x} dst={}.{}.{}.{}:{}",
                                    slot_index,
                                    policy.net_ns(),
                                    dst_ip.0[0],
                                    dst_ip.0[1],
                                    dst_ip.0[2],
                                    dst_ip.0[3],
                                    dst_port
                                );
                            }
                            NamespaceRoute::Loopback => {
                                let _ = {
                                    let state = &mut self.sock_state_v1[idx];
                                    state.ingest_udp4(dst_port, [127, 0, 0, 1], src_port, payload)
                                };
                                resp.errno = 0;
                            }
                            NamespaceRoute::External => {
                                match self.sock_send_udp(src_port, dst_ip, dst_port, payload) {
                                    Ok(_receipt) => {
                                        resp.errno = 0;
                                    }
                                    Err(err) => {
                                        resp.errno = map_tx_publication_error(err);
                                    }
                                }
                            }
                        }
                        if let Ok((sock_id, created)) = send_socket {
                            let (bound, port) = self.sock_state_v1[idx]
                                .finish_udp_send(sock_id, created, resp.errno);
                            if created {
                                resp.sock_id = bound;
                                resp.local_port = port;
                            }
                        }
                    }
                    abi::net::NetSockOpcode::Send6 => {
                        let len = (req.payload_len as usize).min(abi::net::NET_SOCK_MAX_PAYLOAD);
                        if len < 18 {
                            resp.errno = -(abi::errno::EINVAL as i32);
                        } else {
                            let opened = self.sock_state_v1[idx]
                                .send_socket(req.sock_id, true)
                                .and_then(|(id, created)| {
                                    if created {
                                        self.attach_datagram(idx, id, &req)
                                    } else {
                                        Ok(id)
                                    }
                                });
                            let src_port = opened
                                .ok()
                                .and_then(|id| self.sock_state_v1[idx].slot_mut_by_sock_id(id))
                                .filter(|s| s.ipv6)
                                .map(|s| s.local_port);
                            if let Some(src_port) = src_port {
                                resp.local_port = src_port;
                                let mut ip = [0u8; 16];
                                ip.copy_from_slice(&req.payload[..16]);
                                let dst_ip = Ipv6Addr(ip);
                                let dst_port =
                                    u16::from_be_bytes([req.payload[16], req.payload[17]]);
                                resp.dst_port = dst_port;
                                let payload = &req.payload[18..len];
                                match policy.route_ipv6(dst_ip) {
                                    NamespaceRoute::Deny => {
                                        resp.errno = -(abi::errno::EPERM as i32);
                                        serial_println!(
                                            "[NET][ns] deny slot={} op=send6 ns=0x{:x} dst_port={}",
                                            slot_index,
                                            policy.net_ns(),
                                            dst_port
                                        );
                                    }
                                    NamespaceRoute::Loopback => {
                                        let _ = {
                                            let state = &mut self.sock_state_v1[idx];
                                            state.ingest_udp6(
                                                dst_port,
                                                [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1],
                                                src_port,
                                                payload,
                                            )
                                        };
                                        resp.errno = 0;
                                    }
                                    NamespaceRoute::External => {
                                        match self
                                            .sock_send_udp6(src_port, dst_ip, dst_port, payload)
                                        {
                                            Ok(_receipt) => {
                                                resp.errno = 0;
                                            }
                                            Err(err) => {
                                                resp.errno = map_tx_publication_error(err);
                                            }
                                        }
                                    }
                                }
                            } else {
                                resp.errno = opened.err().unwrap_or(-(abi::errno::ENOENT as i32));
                            }
                            if req.sock_id == 0
                                && let Ok(id) = opened
                            {
                                let (bound, port) =
                                    self.sock_state_v1[idx].finish_udp_send(id, true, resp.errno);
                                resp.sock_id = bound;
                                resp.local_port = port;
                            }
                        }
                    }
                    abi::net::NetSockOpcode::Recv => {
                        let mut bad_ipv6 = false;
                        let dat = {
                            let state = &mut self.sock_state_v1[idx];
                            match state.slot_mut_by_sock_id(req.sock_id) {
                                Some(slot) if !slot.ipv6 => {
                                    let dat = slot.rxq.pop_front();
                                    Ok((slot.local_port, dat, !slot.rxq.is_empty()))
                                }
                                Some(_) => {
                                    bad_ipv6 = true;
                                    Err(())
                                }
                                None => Err(()),
                            }
                        };
                        let Ok(dat) = dat else {
                            resp.errno = if bad_ipv6 {
                                -(abi::errno::EINVAL as i32)
                            } else {
                                -(abi::errno::ENOENT as i32)
                            };
                            let send_res = {
                                let pending_slot = &mut self.resp_pending_v1[idx];
                                let ipc = &mut self.sock_ipc_v1[idx];
                                send_or_defer_v1_response_or_fail_closed(
                                    slot_index,
                                    ipc,
                                    pending_slot,
                                    resp,
                                )
                            };
                            match send_res {
                                Ok(Some(V1ResponseSendState::Sent)) => {
                                    self.note_v1_response_sent_handoff(idx, slot_index, &resp);
                                }
                                Ok(Some(V1ResponseSendState::DeferredWouldBlock)) => break,
                                Ok(Some(V1ResponseSendState::Idle)) | Err(_) => break,
                                Ok(None) => {
                                    if let Err(err) = self.sync_v1_slot_identity(idx, slot_index) {
                                        serial_println!(
                                            "[NET][sock] v1 slot sync err slot={} err={:?}",
                                            slot_index,
                                            err
                                        );
                                    }
                                    break;
                                }
                            }
                            continue;
                        };
                        let (local_port, dat, rx_ready_after) = dat;
                        resp.local_port = local_port;
                        if let Some(dat) = dat {
                            let data_len =
                                dat.len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16) as usize;
                            resp.errno = 0;
                            resp.src_ip = dat.src_ip;
                            resp.src_port = dat.src_port;
                            resp.payload_len = data_len as u16;
                            resp.payload = dat.payload;
                            trace_dns_udp_payload_summary(
                                "netsock-v1-recv4",
                                dat.src_port,
                                local_port,
                                &dat.payload[..data_len],
                            );
                        } else {
                            resp.errno = -(abi::errno::EAGAIN as i32);
                        }
                        let next_ready_sock_id = if rx_ready_after {
                            req.sock_id
                        } else {
                            abi::net::NET_SOCK_V1_RX_READY_NONE
                        };
                        let _ = self.sock_ipc_v1[idx].publish_rx_ready_sock_id(next_ready_sock_id);
                    }
                    abi::net::NetSockOpcode::RecvAvailable => {
                        let mut bad_ipv6 = false;
                        let available = {
                            let state = &mut self.sock_state_v1[idx];
                            match state.slot_mut_by_sock_id(req.sock_id) {
                                Some(slot) if !slot.ipv6 => Ok((
                                    slot.local_port,
                                    slot.rxq
                                        .front()
                                        .map(|dat| {
                                            dat.len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16)
                                        })
                                        .unwrap_or(0),
                                )),
                                Some(_) => {
                                    bad_ipv6 = true;
                                    Err(())
                                }
                                None => Err(()),
                            }
                        };
                        let Ok((local_port, available_len)) = available else {
                            resp.errno = if bad_ipv6 {
                                -(abi::errno::EINVAL as i32)
                            } else {
                                -(abi::errno::ENOENT as i32)
                            };
                            let send_res = {
                                let pending_slot = &mut self.resp_pending_v1[idx];
                                let ipc = &mut self.sock_ipc_v1[idx];
                                send_or_defer_v1_response_or_fail_closed(
                                    slot_index,
                                    ipc,
                                    pending_slot,
                                    resp,
                                )
                            };
                            match send_res {
                                Ok(Some(V1ResponseSendState::Sent)) => {
                                    self.note_v1_response_sent_handoff(idx, slot_index, &resp);
                                }
                                Ok(Some(V1ResponseSendState::DeferredWouldBlock)) => break,
                                Ok(Some(V1ResponseSendState::Idle)) | Err(_) => break,
                                Ok(None) => {
                                    if let Err(err) = self.sync_v1_slot_identity(idx, slot_index) {
                                        serial_println!(
                                            "[NET][sock] v1 slot sync err slot={} err={:?}",
                                            slot_index,
                                            err
                                        );
                                    }
                                    break;
                                }
                            }
                            continue;
                        };
                        resp.errno = 0;
                        resp.local_port = local_port;
                        resp.payload_len = available_len;
                        let next_ready_sock_id = if available_len != 0 {
                            req.sock_id
                        } else {
                            abi::net::NET_SOCK_V1_RX_READY_NONE
                        };
                        let _ = self.sock_ipc_v1[idx].publish_rx_ready_sock_id(next_ready_sock_id);
                    }
                    abi::net::NetSockOpcode::Recv6 => {
                        let dat = {
                            let state = &mut self.sock_state_v1[idx];
                            match state.slot_mut_by_sock_id(req.sock_id) {
                                Some(slot) if slot.ipv6 => {
                                    let dat = slot.rxq.pop_front();
                                    Ok((slot.local_port, dat, !slot.rxq.is_empty()))
                                }
                                Some(_) => Err(()),
                                None => Err(()),
                            }
                        };
                        let Ok(dat) = dat else {
                            resp.errno = -(abi::errno::ENOENT as i32);
                            let send_res = {
                                let pending_slot = &mut self.resp_pending_v1[idx];
                                let ipc = &mut self.sock_ipc_v1[idx];
                                send_or_defer_v1_response_or_fail_closed(
                                    slot_index,
                                    ipc,
                                    pending_slot,
                                    resp,
                                )
                            };
                            match send_res {
                                Ok(Some(V1ResponseSendState::Sent)) => {
                                    self.note_v1_response_sent_handoff(idx, slot_index, &resp);
                                }
                                Ok(Some(V1ResponseSendState::DeferredWouldBlock)) => break,
                                Ok(Some(V1ResponseSendState::Idle)) | Err(_) => break,
                                Ok(None) => {
                                    if let Err(err) = self.sync_v1_slot_identity(idx, slot_index) {
                                        serial_println!(
                                            "[NET][sock] v1 slot sync err slot={} err={:?}",
                                            slot_index,
                                            err
                                        );
                                    }
                                    break;
                                }
                            }
                            continue;
                        };
                        let (local_port, dat, rx_ready_after) = dat;
                        resp.local_port = local_port;
                        if let Some(dat) = dat {
                            resp.errno = 0;
                            let data_len =
                                dat.len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16) as usize;
                            resp.payload_len = (18 + data_len) as u16;
                            resp.payload[..16].copy_from_slice(&dat.src_ip6);
                            let port = dat.src_port.to_be_bytes();
                            resp.payload[16] = port[0];
                            resp.payload[17] = port[1];
                            resp.payload[18..18 + data_len]
                                .copy_from_slice(&dat.payload[..data_len]);
                            resp.src_port = dat.src_port;
                            trace_dns_udp_payload_summary(
                                "netsock-v1-recv6",
                                dat.src_port,
                                local_port,
                                &dat.payload[..data_len],
                            );
                        } else {
                            resp.errno = -(abi::errno::EAGAIN as i32);
                        }
                        let next_ready_sock_id = if rx_ready_after {
                            req.sock_id
                        } else {
                            abi::net::NET_SOCK_V1_RX_READY_NONE
                        };
                        let _ = self.sock_ipc_v1[idx].publish_rx_ready_sock_id(next_ready_sock_id);
                    }
                    abi::net::NetSockOpcode::NetCfgGet => {
                        if !policy.allows_control_plane() {
                            resp.errno = -(abi::errno::EPERM as i32);
                            serial_println!(
                                "[NET][ns] deny slot={} op=netcfg_get ns=0x{:x}",
                                slot_index,
                                policy.net_ns()
                            );
                        } else {
                            let size = mem::size_of::<abi::net::NetCfgV1>();
                            if size <= abi::net::NET_SOCK_MAX_PAYLOAD {
                                unsafe {
                                    ptr::copy_nonoverlapping(
                                        &self.net_cfg as *const abi::net::NetCfgV1 as *const u8,
                                        resp.payload.as_mut_ptr(),
                                        size,
                                    );
                                }
                                resp.payload_len = size as u16;
                                resp.errno = 0;
                            } else {
                                resp.errno = -(abi::errno::EINVAL as i32);
                            }
                        }
                    }
                    abi::net::NetSockOpcode::NetCfgGetV2 => {
                        if !policy.allows_control_plane() {
                            resp.errno = -(abi::errno::EPERM as i32);
                            serial_println!(
                                "[NET][ns] deny slot={} op=netcfg_get_v2 ns=0x{:x}",
                                slot_index,
                                policy.net_ns()
                            );
                        } else {
                            let size = mem::size_of::<abi::net::NetCfgV2>();
                            if size <= abi::net::NET_SOCK_MAX_PAYLOAD {
                                let cfg = self.net_cfg_v2();
                                unsafe {
                                    ptr::copy_nonoverlapping(
                                        &cfg as *const abi::net::NetCfgV2 as *const u8,
                                        resp.payload.as_mut_ptr(),
                                        size,
                                    );
                                }
                                resp.payload_len = size as u16;
                                resp.errno = 0;
                            } else {
                                resp.errno = -(abi::errno::EINVAL as i32);
                            }
                        }
                    }
                    abi::net::NetSockOpcode::DiagQueueHealth => {
                        let size = mem::size_of::<abi::net::NetQueueHealthV1>();
                        if size <= abi::net::NET_SOCK_MAX_PAYLOAD {
                            let snapshot = self.queue_health_snapshot();
                            unsafe {
                                ptr::copy_nonoverlapping(
                                    &snapshot as *const abi::net::NetQueueHealthV1 as *const u8,
                                    resp.payload.as_mut_ptr(),
                                    size,
                                );
                            }
                            resp.payload_len = size as u16;
                            resp.errno = 0;
                        } else {
                            resp.errno = -(abi::errno::EINVAL as i32);
                        }
                    }
                    abi::net::NetSockOpcode::NetCfgSetDnsOverride => {
                        if !policy.allows_control_plane() {
                            resp.errno = -(abi::errno::EPERM as i32);
                            serial_println!(
                                "[NET][ns] deny slot={} op=dns_override ns=0x{:x}",
                                slot_index,
                                policy.net_ns()
                            );
                        } else {
                            let size = mem::size_of::<abi::net::NetDnsOverrideV1>();
                            if (req.payload_len as usize) < size {
                                resp.errno = -(abi::errno::EINVAL as i32);
                            } else {
                                let mut override_cfg = abi::net::NetDnsOverrideV1::default();
                                unsafe {
                                    ptr::copy_nonoverlapping(
                                        req.payload.as_ptr(),
                                        &mut override_cfg as *mut _ as *mut u8,
                                        size,
                                    );
                                }
                                let ip = Ipv4Addr(override_cfg.ip);
                                if override_cfg.port == 0 || ip.0 == [0; 4] {
                                    self.dns_override.active = false;
                                    self.dns_override.ip = Ipv4Addr([0; 4]);
                                    self.dns_override.port = 0;
                                } else {
                                    self.dns_override.active = true;
                                    self.dns_override.ip = ip;
                                    self.dns_override.port = override_cfg.port;
                                }
                                self.dns_server_mac = None;
                                self.dns_last_arp = 0;
                                self.dns_pending_v1 = None;
                                resp.errno = 0;
                            }
                        }
                    }
                    abi::net::NetSockOpcode::DhcpStart => {
                        if !policy.allows_control_plane() {
                            resp.errno = -(abi::errno::EPERM as i32);
                            serial_println!(
                                "[NET][ns] deny slot={} op=dhcp ns=0x{:x}",
                                slot_index,
                                policy.net_ns()
                            );
                        } else {
                            let now_ticks = self.now_ticks();
                            self.dns_override.active = false;
                            if matches!(self.dhcp.phase, DhcpPhase::Idle) {
                                self.dhcp_start(now_ticks);
                            }
                            if matches!(self.dhcp.phase, DhcpPhase::Bound) {
                                resp.errno = 0;
                            } else {
                                resp.errno = -(abi::errno::EAGAIN as i32);
                            }
                        }
                    }
                    abi::net::NetSockOpcode::DnsResolve | abi::net::NetSockOpcode::DnsResolve6 => {
                        if !policy.allows_control_plane() {
                            resp.errno = -(abi::errno::EPERM as i32);
                            let op_label = if matches!(op, abi::net::NetSockOpcode::DnsResolve6) {
                                "dns_resolve6"
                            } else {
                                "dns_resolve"
                            };
                            serial_println!(
                                "[NET][ns] deny slot={} op={} ns=0x{:x}",
                                slot_index,
                                op_label,
                                policy.net_ns()
                            );
                        } else {
                            let name_len = req.payload_len as usize;
                            if name_len == 0 || name_len > self.dns.name_buf.len() {
                                resp.errno = -(abi::errno::EINVAL as i32);
                            } else if self.dns_pending_v1.is_some() {
                                resp.errno = -(abi::errno::EAGAIN as i32);
                            } else {
                                let name = &req.payload[..name_len];
                                let qtype = if matches!(op, abi::net::NetSockOpcode::DnsResolve6) {
                                    DNS_QTYPE_AAAA
                                } else {
                                    DNS_QTYPE_A
                                };
                                let same_name = self.dns.name_len == name_len
                                    && self.dns.name_buf[..name_len] == name[..]
                                    && self.dns.query_type == qtype;
                                if matches!(self.dns.phase, DnsPhase::Idle) || !same_name {
                                    let now_ticks = self.now_ticks();
                                    if let Err(err) = self.dns_start(now_ticks, name, qtype) {
                                        resp.errno = match err {
                                            Error::NotFound => -(abi::errno::ENOENT as i32),
                                            Error::InvalidArgument => -(abi::errno::EINVAL as i32),
                                            _ => -(abi::errno::EACCES as i32),
                                        };
                                    } else {
                                        match self.dns.phase {
                                            DnsPhase::Querying => {
                                                self.dns_pending_v1 = Some(DnsPendingV1 {
                                                    slot_pos: idx,
                                                    req_id: req.req_id,
                                                    qtype,
                                                });
                                                DNS_PENDING_TRACE_ID_V1
                                                    .store(req.trace_id, AtomicOrdering::Release);
                                                send_resp = false;
                                            }
                                            DnsPhase::Done => {
                                                if qtype == DNS_QTYPE_AAAA {
                                                    resp.payload[..16]
                                                        .copy_from_slice(&self.dns.result_ip6.0);
                                                    let ttl = self.dns.ttl.to_le_bytes();
                                                    resp.payload[16..20].copy_from_slice(&ttl);
                                                    resp.payload_len = 20;
                                                    resp.errno = 0;
                                                } else {
                                                    resp.src_ip = self.dns.result_ip.0;
                                                    let ttl = self.dns.ttl.to_le_bytes();
                                                    resp.payload[..4].copy_from_slice(&ttl);
                                                    resp.payload_len = 4;
                                                    resp.errno = 0;
                                                }
                                                self.dns.phase = DnsPhase::Idle;
                                            }
                                            DnsPhase::Failed => {
                                                resp.errno = -(abi::errno::ENOENT as i32);
                                                self.dns.phase = DnsPhase::Idle;
                                            }
                                            DnsPhase::Idle => {
                                                resp.errno = -(abi::errno::EAGAIN as i32);
                                            }
                                        }
                                    }
                                } else {
                                    match self.dns.phase {
                                        DnsPhase::Querying => {
                                            self.dns_pending_v1 = Some(DnsPendingV1 {
                                                slot_pos: idx,
                                                req_id: req.req_id,
                                                qtype,
                                            });
                                            DNS_PENDING_TRACE_ID_V1
                                                .store(req.trace_id, AtomicOrdering::Release);
                                            send_resp = false;
                                        }
                                        DnsPhase::Done => {
                                            if qtype == DNS_QTYPE_AAAA {
                                                resp.payload[..16]
                                                    .copy_from_slice(&self.dns.result_ip6.0);
                                                let ttl = self.dns.ttl.to_le_bytes();
                                                resp.payload[16..20].copy_from_slice(&ttl);
                                                resp.payload_len = 20;
                                                resp.errno = 0;
                                            } else {
                                                resp.src_ip = self.dns.result_ip.0;
                                                let ttl = self.dns.ttl.to_le_bytes();
                                                resp.payload[..4].copy_from_slice(&ttl);
                                                resp.payload_len = 4;
                                                resp.errno = 0;
                                            }
                                            self.dns.phase = DnsPhase::Idle;
                                        }
                                        DnsPhase::Failed => {
                                            resp.errno = -(abi::errno::ENOENT as i32);
                                            self.dns.phase = DnsPhase::Idle;
                                        }
                                        DnsPhase::Idle => {
                                            resp.errno = -(abi::errno::EAGAIN as i32);
                                        }
                                    }
                                }
                            }
                        }
                    }
                    abi::net::NetSockOpcode::TcpOpen => {
                        let dst_ip = Ipv4Addr(req.dst_ip);
                        let dst_port = req.dst_port;
                        match policy.route_ipv4(dst_ip) {
                            NamespaceRoute::Loopback => {
                                let state = &mut self.sock_state_v1[idx];
                                match state.tcp_loopback_alloc() {
                                    Ok(sock_id) => {
                                        resp.errno = 0;
                                        resp.sock_id = sock_id;
                                    }
                                    Err(errno) => {
                                        resp.errno = errno;
                                    }
                                }
                            }
                            NamespaceRoute::Deny => {
                                resp.errno = -(abi::errno::EPERM as i32);
                                serial_println!(
                                    "[NET][ns] deny slot={} op=tcp_open ns=0x{:x} dst={}.{}.{}.{}:{}",
                                    slot_index,
                                    policy.net_ns(),
                                    dst_ip.0[0],
                                    dst_ip.0[1],
                                    dst_ip.0[2],
                                    dst_ip.0[3],
                                    dst_port
                                );
                            }
                            NamespaceRoute::External => {
                                let (errno, sock_id) = self.tcp_open_request(
                                    TcpOwner::V1(idx),
                                    abi::net::stream::SocketStreams::from_open_tag(req.src_port),
                                    req.req_id,
                                    req.trace_id,
                                    dst_ip,
                                    dst_port,
                                );
                                serial_println!(
                                    "[NET][tcp] open_request(v1) owner_slot={} opcode={} req_id={} trace_id={} errno={} sock_id={} dst_family=4 dst_port={} route=external",
                                    slot_index,
                                    abi::net::NetSockOpcode::TcpOpen as u32,
                                    req.req_id,
                                    req.trace_id,
                                    errno,
                                    sock_id,
                                    dst_port
                                );
                                resp.errno = errno;
                                resp.sock_id = sock_id;
                                if errno == -(abi::errno::EAGAIN as i32) {
                                    let (client_pid, client_net_ns) = self.sock_ipc_v1[idx]
                                        .request_owner_snapshot()
                                        .unwrap_or((0, 0));
                                    let (req_head, req_tail) =
                                        match self.sock_ipc_v1[idx].debug_req_snapshot_v1() {
                                            Ok(snap) => (snap.head, snap.tail),
                                            Err(_) => (0, 0),
                                        };
                                    emit_network_socket_request_consumed_v1(
                                        slot_index,
                                        &req,
                                        req_head,
                                        req_tail,
                                        client_pid,
                                        client_net_ns,
                                    );
                                    send_resp = false;
                                }
                            }
                        }
                    }
                    abi::net::NetSockOpcode::TcpOpen6 => {
                        let len = (req.payload_len as usize).min(abi::net::NET_SOCK_MAX_PAYLOAD);
                        if len < 18 {
                            resp.errno = -(abi::errno::EINVAL as i32);
                        } else {
                            let mut ip = [0u8; 16];
                            ip.copy_from_slice(&req.payload[..16]);
                            let dst_ip = Ipv6Addr(ip);
                            let dst_port = u16::from_be_bytes([req.payload[16], req.payload[17]]);
                            match policy.route_ipv6(dst_ip) {
                                NamespaceRoute::Loopback => {
                                    let state = &mut self.sock_state_v1[idx];
                                    match state.tcp_loopback_alloc() {
                                        Ok(sock_id) => {
                                            resp.errno = 0;
                                            resp.sock_id = sock_id;
                                        }
                                        Err(errno) => {
                                            resp.errno = errno;
                                        }
                                    }
                                }
                                NamespaceRoute::Deny => {
                                    resp.errno = -(abi::errno::EPERM as i32);
                                    serial_println!(
                                        "[NET][ns] deny slot={} op=tcp_open6 ns=0x{:x} dst_port={}",
                                        slot_index,
                                        policy.net_ns(),
                                        dst_port
                                    );
                                }
                                NamespaceRoute::External => {
                                    let (errno, sock_id) = self.tcp_open_request_v6(
                                        TcpOwner::V1(idx),
                                        abi::net::stream::SocketStreams::from_open_tag(
                                            req.src_port,
                                        ),
                                        req.req_id,
                                        req.trace_id,
                                        dst_ip,
                                        dst_port,
                                    );
                                    serial_println!(
                                        "[NET][tcp] open_request(v1) owner_slot={} opcode={} req_id={} trace_id={} errno={} sock_id={} dst_family=6 dst_port={} route=external",
                                        slot_index,
                                        abi::net::NetSockOpcode::TcpOpen6 as u32,
                                        req.req_id,
                                        req.trace_id,
                                        errno,
                                        sock_id,
                                        dst_port
                                    );
                                    resp.errno = errno;
                                    resp.sock_id = sock_id;
                                    if errno == -(abi::errno::EAGAIN as i32) {
                                        let (client_pid, client_net_ns) = self.sock_ipc_v1[idx]
                                            .request_owner_snapshot()
                                            .unwrap_or((0, 0));
                                        let (req_head, req_tail) =
                                            match self.sock_ipc_v1[idx].debug_req_snapshot_v1() {
                                                Ok(snap) => (snap.head, snap.tail),
                                                Err(_) => (0, 0),
                                            };
                                        emit_network_socket_request_consumed_v1(
                                            slot_index,
                                            &req,
                                            req_head,
                                            req_tail,
                                            client_pid,
                                            client_net_ns,
                                        );
                                        send_resp = false;
                                    }
                                }
                            }
                        }
                    }
                    abi::net::NetSockOpcode::TcpSend => {
                        if !policy.allows_external() {
                            let len =
                                req.payload_len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16) as usize;
                            let state = &mut self.sock_state_v1[idx];
                            if state.is_tcp_loopback_sock_id(req.sock_id) {
                                resp.errno = match state
                                    .tcp_loopback_send(req.sock_id, &req.payload[..len])
                                {
                                    Ok(()) => 0,
                                    Err(errno) => errno,
                                };
                            } else {
                                resp.errno = -(abi::errno::EPERM as i32);
                                serial_println!(
                                    "[NET][ns] deny slot={} op=tcp_send ns=0x{:x} sock_id={}",
                                    slot_index,
                                    policy.net_ns(),
                                    req.sock_id
                                );
                            }
                        } else {
                            let len =
                                req.payload_len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16) as usize;
                            match self.tcp_send_request(
                                TcpOwner::V1(idx),
                                req.sock_id,
                                &req.payload[..len],
                            ) {
                                Ok(sent) => resp.payload_len = sent,
                                Err(errno) => resp.errno = errno,
                            }
                        }
                    }
                    abi::net::NetSockOpcode::TcpRecv
                    | abi::net::NetSockOpcode::TcpRecvWait
                    | abi::net::NetSockOpcode::TcpPeek
                    | abi::net::NetSockOpcode::TcpPeekWait => {
                        use abi::net::NetSockOpcode::{TcpPeek, TcpPeekWait};
                        let peek = matches!(op, TcpPeek | TcpPeekWait);
                        let wait_requested = matches!(
                            op,
                            abi::net::NetSockOpcode::TcpRecvWait
                                | abi::net::NetSockOpcode::TcpPeekWait
                        );
                        if !policy.allows_external() {
                            let state = &mut self.sock_state_v1[idx];
                            if state.is_tcp_loopback_sock_id(req.sock_id) {
                                let recv_cap = tcp_recv_response_capacity(req.payload_len);
                                match state.tcp_loopback_recv(
                                    req.sock_id,
                                    &mut resp.payload[..recv_cap],
                                    peek,
                                ) {
                                    Ok(len) => {
                                        resp.payload_len = len as u16;
                                        resp.errno = 0;
                                    }
                                    Err(errno) => {
                                        resp.errno = errno;
                                    }
                                }
                            } else {
                                resp.errno = -(abi::errno::EPERM as i32);
                                serial_println!(
                                    "[NET][ns] deny slot={} op=tcp_recv ns=0x{:x} sock_id={}",
                                    slot_index,
                                    policy.net_ns(),
                                    req.sock_id
                                );
                            }
                        } else {
                            let recv_cap = tcp_recv_response_capacity(req.payload_len);
                            match self.tcp_recv_request(
                                TcpOwner::V1(idx),
                                req.sock_id,
                                &mut resp.payload[..recv_cap],
                                peek,
                            ) {
                                Ok(len) => {
                                    resp.payload_len = len as u16;
                                    resp.errno = 0;
                                }
                                Err(errno)
                                    if wait_requested && errno == -(abi::errno::EAGAIN as i32) =>
                                {
                                    let arm_errno = self.tcp_arm_v1_recv_wait_request(
                                        TcpOwner::V1(idx),
                                        req.sock_id,
                                        req.req_id,
                                        req.trace_id,
                                        req.payload_len,
                                        peek,
                                    );
                                    if arm_errno == 0 {
                                        send_resp = false;
                                    } else {
                                        resp.errno = arm_errno;
                                    }
                                }
                                Err(errno) => {
                                    resp.errno = errno;
                                }
                            }
                        }
                    }
                    abi::net::NetSockOpcode::TcpShutdown => {
                        resp.errno = if !policy.allows_v1_rx_delivery() {
                            -(abi::errno::EPERM as i32)
                        } else {
                            self.tcp_shutdown_request(
                                TcpOwner::V1(idx),
                                req.sock_id,
                                i32::from_le_bytes(req.dst_ip),
                            )
                        };
                    }
                    abi::net::NetSockOpcode::TcpClose => {
                        if !policy.allows_external() {
                            let state = &mut self.sock_state_v1[idx];
                            if state.is_tcp_loopback_sock_id(req.sock_id) {
                                resp.errno = match state.tcp_loopback_close(req.sock_id) {
                                    Ok(()) => 0,
                                    Err(errno) => errno,
                                };
                            } else {
                                resp.errno = -(abi::errno::EPERM as i32);
                                serial_println!(
                                    "[NET][ns] deny slot={} op=tcp_close ns=0x{:x} sock_id={}",
                                    slot_index,
                                    policy.net_ns(),
                                    req.sock_id
                                );
                            }
                        } else {
                            resp.errno = match req.local_port {
                                0 => self.tcp_close_request(TcpOwner::V1(idx), req.sock_id),
                                abi::net::NET_SOCK_V1_TCP_CLOSE_RELEASE => {
                                    let (value, epoch) = close_metadata(&req);
                                    self.tcp_release_control(
                                        TcpOwner::V1(idx),
                                        req.sock_id,
                                        epoch,
                                        value.enabled() && value.seconds() == 0,
                                    )
                                }
                                _ => -(abi::errno::EINVAL as i32),
                            };
                        }
                    }
                }

                if send_resp && op == Op::TcpClose && resp.errno == 0 {
                    match self.defer_linger_close(idx, &req) {
                        Ok(deferred) => send_resp = !deferred,
                        Err(code) => resp.errno = code,
                    }
                }
                if send_resp {
                    let send_res = {
                        let pending_slot = &mut self.resp_pending_v1[idx];
                        let ipc = &mut self.sock_ipc_v1[idx];
                        send_or_defer_v1_response_with_receipt_binding_or_fail_closed(
                            slot_index,
                            ipc,
                            pending_slot,
                            resp,
                            receipt_binding,
                        )
                    };
                    match send_res {
                        Ok(Some(V1ResponseSendState::Sent)) => {
                            self.note_v1_response_sent_handoff(idx, slot_index, &resp);
                        }
                        Ok(Some(V1ResponseSendState::DeferredWouldBlock)) => break,
                        Ok(Some(V1ResponseSendState::Idle)) | Err(_) => break,
                        Ok(None) => {
                            if let Err(err) = self.sync_v1_slot_identity(idx, slot_index) {
                                serial_println!(
                                    "[NET][sock] v1 slot sync err slot={} err={:?}",
                                    slot_index,
                                    err
                                );
                            }
                            break;
                        }
                    }
                }
            }
        }
        did_work
    }

    fn reset_v1_slot_state(
        &mut self,
        slot_index: usize,
        prev_pid: u32,
        next_pid: u32,
        prev_ns: u32,
        next_ns: u32,
    ) {
        let old = LocalClient {
            pid: prev_pid,
            namespace: prev_ns,
            connection: 0,
        };
        self.local_tcp.release_client(old);
        self.local_streams.retain(|s| s.owner != old);
        self.linger_waiters.retain(|w| w.owner != old);
        self.local_waiters.retain(|w| w.owner != old);
        let mut cleared_dns = false;
        if let Some(pending) = self.dns_pending_v1 {
            if pending.slot_pos == slot_index {
                self.dns_pending_v1 = None;
                DNS_PENDING_TRACE_ID_V1.store(0, AtomicOrdering::Release);
                cleared_dns = true;
            }
        }
        let cleared_resp = self
            .resp_pending_v1
            .get_mut(slot_index)
            .map(|pending| pending.take().is_some())
            .unwrap_or(false);
        let mut cleared_tcp: u32 = 0;
        for idx in 0..self.tcp_slots.len() {
            if matches!(self.tcp_slots[idx].owner, TcpOwner::V1(owner_idx) if owner_idx == slot_index)
            {
                self.tcp_reset_slot(idx);
                cleared_tcp = cleared_tcp.saturating_add(1);
            }
        }
        if cleared_tcp != 0 || cleared_dns || cleared_resp {
            serial_println!(
                "[NET][ns] v1 slot={} reset tcp_slots={} dns_pending={} resp_pending={} prev_pid={} next_pid={} prev_ns=0x{:x} next_ns=0x{:x}",
                slot_index,
                cleared_tcp,
                cleared_dns as u8,
                cleared_resp as u8,
                prev_pid,
                next_pid,
                prev_ns,
                next_ns
            );
        }
    }

    pub(super) fn sock_send_udp(
        &mut self,
        src_port: u16,
        dst_ip: Ipv4Addr,
        dst_port: u16,
        payload: &[u8],
    ) -> TxPublicationResultV1 {
        trace_dns_udp_query_summary("netsock-send4", src_port, dst_port, payload);
        let dst_mac = if dst_ip == self.gateway_ip {
            self.gateway_mac.unwrap_or(MacAddr::BROADCAST)
        } else {
            MacAddr::BROADCAST
        };
        let mut buf = [0u8; TX_HDR_LEN + 1500];
        let payload_buf = &mut buf[TX_HDR_LEN..];
        let Some(wlen) = build_udp_datagram(UdpDatagramInput {
            out: payload_buf,
            src_mac: self.mac,
            dst_mac,
            src_ip: self.ip,
            dst_ip,
            src_port,
            dst_port,
            payload,
            ttl: 64,
        }) else {
            return Err(TxPublicationErrorV1::Rejected(Error::IOError));
        };
        self.send_frame(&payload_buf[..wlen], dst_mac)
    }

    pub(super) fn sock_send_udp6(
        &mut self,
        src_port: u16,
        dst_ip: Ipv6Addr,
        dst_port: u16,
        payload: &[u8],
    ) -> TxPublicationResultV1 {
        trace_dns_udp_query_summary("netsock-send6", src_port, dst_port, payload);
        let now = self.now_ticks();
        let Some(dst_mac) = self.ipv6_resolve_mac(dst_ip, now) else {
            return Err(TxPublicationErrorV1::Rejected(Error::WouldBlock));
        };
        let mut buf = [0u8; TX_HDR_LEN + 1500];
        let payload_buf = &mut buf[TX_HDR_LEN..];
        let Some(wlen) = build_udp_datagram_v6(UdpDatagramV6Input {
            out: payload_buf,
            src_mac: self.mac,
            dst_mac,
            src_ip: self.ip6,
            dst_ip,
            src_port,
            dst_port,
            payload,
            hop_limit: 64,
        }) else {
            return Err(TxPublicationErrorV1::Rejected(Error::IOError));
        };
        self.send_frame(&payload_buf[..wlen], dst_mac)
    }
}

fn map_sock_send_error(err: Error) -> i32 {
    match err {
        Error::WouldBlock | Error::IOError => -(abi::errno::EAGAIN as i32),
        Error::InvalidArgument => -(abi::errno::EINVAL as i32),
        Error::PermissionDenied => -(abi::errno::EACCES as i32),
        Error::NotFound => -(abi::errno::ENOENT as i32),
    }
}

pub(super) fn map_tx_publication_error(err: TxPublicationErrorV1) -> i32 {
    match err {
        TxPublicationErrorV1::Rejected(error) => map_sock_send_error(error),
        TxPublicationErrorV1::QueueContract(_) | TxPublicationErrorV1::Indeterminate { .. } => {
            -(abi::errno::EIO as i32)
        }
    }
}

fn validate_request_trace_id(trace_id: u64) -> core::result::Result<(), i32> {
    if trace_id == 0 {
        Err(-(abi::errno::EINVAL as i32))
    } else {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::{
        APP_SOCKET_SLOT_INDEX, DIAGNOSTICS_SLOT_INDEX, NETWORK_SOCKET_SLOT_INDEX,
        NetNamespacePolicy, V1RingAuthoritySnapshot, should_replace_v1_wake_pid,
        should_signal_v1_heartbeat, tcp_open_completion_request_witness,
        tcp_open_request_can_bypass_pending_response, tcp_recv_response_capacity,
        v1_evidence_namespace_id_from_snapshots,
    };
    use abi::net::NetSockOpcode;
    use kagiroi_compat_rt::net_socket::NetSockRpcMsg;

    #[test]
    fn linger_wait_finishes_at_ack_or_incarnation_change() {
        let wait = super::LingerWait {
            owner: super::LocalClient {
                pid: 101,
                namespace: 0,
                connection: 0,
            },
            socket: 2,
            epoch: 0,
            req_id: 1,
            trace_id: 3,
            start: 7,
            duration: super::SCHED_HZ,
        };
        let mut slot = super::TcpSlot::new();
        slot.in_use = true;
        slot.sock_id = 2;
        slot.owner = super::TcpOwner::V1(4);
        slot.conn.phase = super::TcpPhase::FinWait1;
        assert!(!wait.wire_finished(4, Some(&slot)));
        assert!(wait.wire_finished(5, Some(&slot)));
        assert!(super::LingerWait { epoch: 91, ..wait }.wire_finished(4, Some(&slot)));
        slot.conn.phase = super::TcpPhase::FinWait2;
        assert!(wait.wire_finished(4, Some(&slot)));
        assert!(wait.wire_finished(4, None));
        let zero = abi::net::stream::LingerValue([1, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(super::linger_duration(zero), None);
        assert_eq!(
            super::linger_duration(zero.updated([1, 0, 0, 0, 2, 0, 0, 0])),
            Some(2 * super::SCHED_HZ)
        );
    }

    #[test]
    fn tcp_recv_response_capacity_uses_request_bound_with_legacy_zero_fallback() {
        assert_eq!(tcp_recv_response_capacity(5), 5);
        assert_eq!(
            tcp_recv_response_capacity((abi::net::NET_SOCK_MAX_PAYLOAD + 128) as u16),
            abi::net::NET_SOCK_MAX_PAYLOAD
        );
        assert_eq!(
            tcp_recv_response_capacity(0),
            abi::net::NET_SOCK_MAX_PAYLOAD
        );
    }

    #[test]
    fn v1_heartbeat_signal_stays_on_network_slot_schedule_without_v0_gate() {
        assert!(should_signal_v1_heartbeat(NETWORK_SOCKET_SLOT_INDEX, 0));
        assert!(should_signal_v1_heartbeat(NETWORK_SOCKET_SLOT_INDEX, 8));
        assert!(!should_signal_v1_heartbeat(NETWORK_SOCKET_SLOT_INDEX, 3));
        assert!(!should_signal_v1_heartbeat(APP_SOCKET_SLOT_INDEX, 8));
    }

    #[test]
    fn v1_wake_pid_keeps_app_slot_handoff_priority_over_diagnostics_slot() {
        assert!(should_replace_v1_wake_pid(0, DIAGNOSTICS_SLOT_INDEX));
        assert!(should_replace_v1_wake_pid(5, APP_SOCKET_SLOT_INDEX));
        assert!(!should_replace_v1_wake_pid(4103, DIAGNOSTICS_SLOT_INDEX));
        assert!(!should_replace_v1_wake_pid(4103, NETWORK_SOCKET_SLOT_INDEX));
    }

    #[test]
    fn tcp_open_completion_request_witness_preserves_async_lineage() {
        let completion = super::TcpOpenCompletion {
            tcp_slot_index: 3,
            owner_slot_index: APP_SOCKET_SLOT_INDEX,
            opcode: NetSockOpcode::TcpOpen as u32,
            req_id: 17,
            trace_id: 17,
            dst_ip: super::Ipv4Addr([203, 0, 113, 9]),
            dst_ip6: super::Ipv6Addr::UNSPECIFIED,
            dst_port: 443,
            errno: 0,
            sock_id: 1,
        };

        let req = tcp_open_completion_request_witness(&completion);

        assert_eq!(req.opcode, NetSockOpcode::TcpOpen as u32);
        assert_eq!(req.req_id, 17);
        assert_eq!(req.trace_id, 17);
        assert_eq!(req.dst_ip, [203, 0, 113, 9]);
        assert_eq!(req.dst_port, 443);
        assert_eq!(req.payload_len, 0);
    }

    #[test]
    fn external_tcp_open_can_bypass_pending_response_backpressure() {
        let mut req = NetSockRpcMsg {
            opcode: NetSockOpcode::TcpOpen as u32,
            dst_ip: [10, 0, 2, 2],
            dst_port: 443,
            ..NetSockRpcMsg::default()
        };
        let root = NetNamespacePolicy::new(NetNamespacePolicy::ROOT_NAMESPACE);
        assert!(tcp_open_request_can_bypass_pending_response(&req, root));

        let non_root = NetNamespacePolicy::new(0x42);
        assert!(!tcp_open_request_can_bypass_pending_response(
            &req, non_root
        ));

        req.dst_ip = [127, 0, 0, 1];
        assert!(!tcp_open_request_can_bypass_pending_response(
            &req, non_root
        ));
    }

    #[test]
    fn only_well_formed_external_tcp_open6_can_bypass_pending_response_backpressure() {
        let mut req = NetSockRpcMsg {
            opcode: NetSockOpcode::TcpOpen6 as u32,
            payload_len: 18,
            ..NetSockRpcMsg::default()
        };
        req.payload[..16].copy_from_slice(&[
            0x2a, 0x06, 0x98, 0xc1, 0x31, 0x22, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00, 0x00,
            0x00, 0x01,
        ]);
        req.payload[16..18].copy_from_slice(&443u16.to_be_bytes());

        let root = NetNamespacePolicy::new(NetNamespacePolicy::ROOT_NAMESPACE);
        assert!(tcp_open_request_can_bypass_pending_response(&req, root));

        let non_root = NetNamespacePolicy::new(0x42);
        assert!(!tcp_open_request_can_bypass_pending_response(
            &req, non_root
        ));

        let mut malformed = req;
        malformed.payload_len = 17;
        assert!(!tcp_open_request_can_bypass_pending_response(
            &malformed, root
        ));
    }

    #[test]
    fn v1_evidence_namespace_prefers_request_owner_when_response_header_is_stale() {
        let req = V1RingAuthoritySnapshot {
            latch: 1,
            head: 0,
            tail: 1,
            seq: 0,
            client_pid: 5,
            client_net_ns: 1,
            doorbell_ready: 1,
            heartbeat_doorbell_ready: 1,
        };
        let resp = V1RingAuthoritySnapshot {
            latch: 1,
            head: 0,
            tail: 0,
            seq: 0,
            client_pid: 5,
            client_net_ns: 0,
            doorbell_ready: 1,
            heartbeat_doorbell_ready: 1,
        };

        assert_eq!(v1_evidence_namespace_id_from_snapshots(req, resp), 1);
    }
}
