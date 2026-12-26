use super::*;

#[path = "tcp_connection.rs"]
mod tcp_connection;

const TCP_MAX_RETRIES: u8 = 5;
const TCP_DYNAMIC_PORT_FIRST: u16 = 49_152;
/// A connection grows its receive ring only after it has carried this much:
/// the payload capacity of the large ring it would move to.
const BULK_FLOW_BYTES: usize = abi::net::stream::MAX_BYTES;

/// Walk the dynamic port range once per rotation. A clock sample seeds the
/// first connection only: simultaneous opens and a busy peer closing and
/// reopening a few seconds later must not select the same tuple.
fn allocate_tcp_source_port(next: &mut Option<u16>, slots: &[TcpSlot], now: u64) -> u16 {
    // At most one active port per fixed TCP slot, far fewer than the range.
    const _: () = assert!(TCP_MAX_SOCKETS < (u16::MAX - TCP_DYNAMIC_PORT_FIRST) as usize + 1);
    let cursor =
        next.get_or_insert_with(|| TCP_DYNAMIC_PORT_FIRST | (now as u16 & !TCP_DYNAMIC_PORT_FIRST));
    loop {
        let port = *cursor;
        *cursor = port.checked_add(1).unwrap_or(TCP_DYNAMIC_PORT_FIRST);
        if !slots
            .iter()
            .any(|slot| slot.in_use && slot.conn.local_port == port)
        {
            return port;
        }
    }
}

/// Peer sequence state needed to publish the third leg of the handshake.
/// It remains available if the TX queue is exhausted during SYN processing.
#[derive(Clone, Copy, Debug)]
pub(super) struct SynAck {
    seq: u32,
    ack: u32,
    window: u16,
    peer_shift: Option<u8>,
    mss: usize,
    received: u64,
}
impl SynAck {
    fn outgoing(self) -> (u32, u32) {
        (self.ack, self.seq.wrapping_add(1))
    }
    fn apply(self, conn: &mut TcpConn) {
        (conn.seq_next, conn.ack_next) = self.outgoing();
        conn.peer_seq = self.seq;
        conn.peer_window = u32::from(self.window);
        conn.peer_shift = self.peer_shift;
        conn.phase = TcpPhase::Established;
        conn.retries = 0;
        conn.last_error = None;
    }
}

impl TcpSlot {
    fn receive_capacity(&self) -> usize {
        self.receive_stream
            .as_ref()
            .map_or(stream_rx::CAPACITY, stream_rx::ReceiveStream::capacity)
    }
    fn consider_receive_growth(&mut self) {
        // The ring is independent of the wire encoding. A peer without the
        // window scale option still sees at most 65,535 bytes of credit, but
        // that credit stays open while a slower reader leaves bytes queued.
        //
        // Mapping the large ring costs this single-threaded service two
        // system calls per page. A connection that has not yet carried as
        // much as the large ring holds cannot repay that, and a page load
        // opens tens of such connections at once. Only a bulk flow grows.
        if !self.read_shutdown
            && !self.conn.fin_recv
            && self.received_in_order >= BULK_FLOW_BYTES
            && let Some(stream) = &mut self.receive_stream
        {
            stream.consider_growth(&mut self.receive_order);
        }
    }
    /// Receive credit for an outgoing segment: the wire field and the byte
    /// count it represents. A SYN is never scaled. An ACK coalesces sub-MSS
    /// credit so the published right edge never moves backwards.
    fn advertisement(&self, ack: u32, flags: u16) -> (u16, u32) {
        let free = VirtioNet::tcp_local_window(self);
        let negotiated = self.conn.peer_shift.is_some()
            || self.pending_syn_ack.is_some_and(|p| p.peer_shift.is_some());
        let available = if self.receive_stream.is_some() && flags & 0x10 != 0 {
            self.receive_window.offer(
                ack,
                free,
                self.receive_capacity(),
                receive_mss(self.is_v6),
                crate::proto::tcp::window_limit(negotiated),
            )
        } else {
            free
        };
        crate::proto::tcp::window_on_wire(available, flags & 2 == 0 && negotiated)
    }
    /// An ICMPv6 destination-unreachable named this connection's SYN: the
    /// open fails at once with the code's errno, as a Linux connect does,
    /// instead of retrying the SYN until the open times out.
    pub(super) fn fail_unreachable_v6(
        &mut self,
        remote: Ipv6Addr,
        remote_port: u16,
        local_port: u16,
        errno: u16,
    ) -> bool {
        if !self.in_use
            || !self.is_v6
            || self.conn.phase != TcpPhase::SynSent
            || self.remote_ip6 != remote
            || self.conn.remote_port != remote_port
            || self.conn.local_port != local_port
        {
            return false;
        }
        self.initial_syn_deferred_since = None;
        self.conn.phase = TcpPhase::Closed;
        self.conn.last_error = Some(crate::proto::tcp::TcpError::Unreachable(errno));
        true
    }
    fn fail_initial_syn(&mut self) {
        self.initial_syn_deferred_since = None;
        self.conn.phase = TcpPhase::Closed;
        self.conn.last_error = Some(crate::proto::tcp::TcpError::Timeout);
    }
    fn initial_syn_expired(&self, now: u64) -> bool {
        self.initial_syn_deferred_since.is_some_and(|start| {
            tcp_elapsed(now, start) >= (u64::from(TCP_MAX_RETRIES) + 1) * SCHED_HZ
        })
    }
    fn finish_initial_syn(&mut self, now: u64, result: TxPublicationResultV1) {
        match result {
            Ok(receipt) => {
                self.initial_syn_deferred_since = None;
                tcp_record_publication_clock_v1(&mut self.conn, now, Some(&receipt));
            }
            Err(TxPublicationErrorV1::Rejected(Error::WouldBlock)) => {
                // No descriptor was published. A shortage of TX descriptors is
                // flow control, not a failed handshake or a wire retransmission.
                self.initial_syn_deferred_since.get_or_insert(now);
            }
            Err(error) => {
                self.fail_initial_syn();
                serial_println!("[NET][tcp] initial syn tx err={:?}", error);
            }
        }
    }
    fn finish_syn_ack(&mut self, submitted: bool, now: u64) {
        if submitted && let Some(peer) = self.pending_syn_ack.take() {
            peer.apply(&mut self.conn);
            if self.receive_stream.as_ref().is_some_and(|s| s.duplex()) {
                self.send_window = Some(send_window::SendWindow::new(
                    self.conn.seq_next,
                    peer.seq,
                    u32::from(peer.window),
                    peer.mss,
                    now,
                ));
            }
        }
    }
    fn release_reader(&mut self, now: u64, max_age: u64, abortive: bool) {
        // The open description can retire before the peer's FIN. TCP still
        // owns the tuple and acknowledges the remaining peer sequence space.
        // Discard incoming data without accessing the closed application ring.
        self.read_shutdown = true;
        self.release = Some(ReleasedTcp {
            max_age,
            abortive,
            since: now,
            last_fin_attempt: now,
        });
    }

    fn window_update_due(&self, offered: u32) -> bool {
        !matches!(self.conn.phase, TcpPhase::SynSent | TcpPhase::Closed)
            && self.receive_window.update_due(self.conn.ack_next, offered)
    }
}

impl TcpSlot {
    pub(super) fn next_protocol_deadline(&self, now: u64) -> Option<u64> {
        if !self.in_use {
            return None;
        }
        if self.receive_window.ack_pending || self.pending_syn_ack.is_some() {
            return Some(now);
        }
        if self.initial_syn_deferred_since.is_some() {
            return Some(now.saturating_add(1));
        }
        let mut due = self.receive_window.ack_deadline();
        let mut include =
            |deadline| due = Some(due.map_or(deadline, |current| current.min(deadline)));
        if self.conn.phase == TcpPhase::SynSent || self.conn.send_inflight || self.conn.fin_sent {
            include(self.conn.last_tx_ticks.saturating_add(SCHED_HZ.max(1)));
        }
        if let (Some(window), Some(stream)) = (&self.send_window, &self.receive_stream)
            && let Some(deadline) = window.next_deadline(stream.queued_to_send(), now)
        {
            include(deadline);
        }
        if !self.read_shutdown
            && !self.conn.fin_recv
            && let Some(stream) = &self.receive_stream
        {
            // The peer may already be waiting for window credit and the reader
            // may still be asleep. Continue a partial bank without either event.
            if stream.needs_growth_tick(&self.receive_order) {
                include(now.saturating_add(1));
            }
            if stream.needs_legacy_credit_poll()
                && self
                    .receive_window
                    .next_credit(
                        self.conn.ack_next,
                        stream.capacity(),
                        receive_mss(self.is_v6),
                        self.conn.peer_shift.is_some(),
                    )
                    .is_some()
            {
                // V4 consumers predating threshold notifications signal full-to-space only.
                include(now.saturating_add(SCHED_HZ.div_ceil(250).max(1)));
            }
        }
        if let Some(release) = self.release {
            // The release tick already owns its FIN and drain retry cadence.
            include(release.since.saturating_add(release.max_age));
            if release.abortive
                || matches!(self.conn.phase, TcpPhase::Established | TcpPhase::CloseWait)
            {
                include(release.last_fin_attempt.saturating_add(SCHED_HZ.max(1)));
            }
        }
        due
    }
}

/// Last receive-window advertisement actually submitted to the NIC. TCP
/// sequence arithmetic is unambiguous within our bounded receive ring.
#[derive(Debug, Default)]
pub(super) struct ReceiveWindow {
    right_edge: Option<u32>,
    pub(super) ack_pending: bool,
    saw_data: bool,
    delayed_since: Option<u64>,
}

impl ReceiveWindow {
    fn defer_data_ack(&mut self, now: u64, eligible: bool) -> bool {
        let defer = eligible && self.saw_data && !self.ack_pending && self.delayed_since.is_none();
        self.saw_data = true;
        if defer {
            self.delayed_since = Some(now);
        }
        defer
    }
    fn ack_deadline(&self) -> Option<u64> {
        self.delayed_since
            .map(|start| start.saturating_add(SCHED_HZ.div_ceil(250).max(1)))
    }

    fn delayed_due(&self, now: u64) -> bool {
        self.delayed_since
            .is_some_and(|start| tcp_elapsed(now, start) >= SCHED_HZ.div_ceil(250).max(1))
    }

    /// `limit` is the largest window the wire field can express.
    fn offer(&self, ack: u32, free: u32, capacity: usize, mss: u16, limit: u32) -> u32 {
        let Some(edge) = self.right_edge else {
            return free;
        };
        let remaining = (edge.wrapping_sub(ack) as i32).max(0) as u32;
        let threshold = usize::from(mss).min(capacity / 2);
        // A ring with more room than the wire can express has no reader
        // credit to announce: its edge only follows the ACK number. One
        // delayed segment is then left to its paired ACK, not to an update.
        let (free, threshold) = if free > limit {
            (limit, threshold + 1)
        } else {
            (free, threshold)
        };
        if remaining == 0 || (free.saturating_sub(remaining) as usize) >= threshold {
            free
        } else {
            remaining.min(free)
        }
    }

    /// First recoverable amount of credit that produces an encodable window update.
    fn next_credit(&self, ack: u32, capacity: usize, mss: u16, scaled: bool) -> Option<usize> {
        let remaining = (self.right_edge?.wrapping_sub(ack) as i32).max(0) as usize;
        let quantum = if scaled {
            1 << crate::proto::tcp::LOCAL_WINDOW_SHIFT
        } else {
            1
        };
        let threshold = if remaining == 0 {
            quantum
        } else {
            let increment = usize::from(mss).min(capacity / 2);
            // The offered window must advance the last published right edge
            // even after rounding down for the negotiated wire representation.
            (remaining + increment).max((remaining / quantum + 1) * quantum)
        };
        (threshold <= capacity && threshold.div_ceil(quantum) <= usize::from(u16::MAX))
            .then_some(threshold)
    }

    fn update_due(&self, ack: u32, offered: u32) -> bool {
        self.ack_pending
            || self.right_edge.is_some_and(|edge| {
                offered != 0 && (ack.wrapping_add(u32::from(offered)).wrapping_sub(edge) as i32) > 0
            })
    }

    fn published(&mut self, ack: u32, window: u32) {
        self.right_edge = Some(ack.wrapping_add(u32::from(window)));
        self.ack_pending = false;
        self.delayed_since = None;
    }
}

pub(super) fn receive_mss(is_v6: bool) -> u16 {
    if is_v6 {
        crate::proto::tcp::IPV6_RECEIVE_MSS
    } else {
        crate::proto::tcp::IPV4_RECEIVE_MSS
    }
}

#[derive(Debug, PartialEq, Eq)]
enum TcpReleaseProgress {
    Wait,
    RetryFin,
    Retire,
}

impl ReleasedTcp {
    fn advance(
        &mut self,
        now: u64,
        phase: TcpPhase,
        awaiting_read_reply: bool,
    ) -> TcpReleaseProgress {
        // A peer may acknowledge our FIN without closing its half. Keep the
        // tuple for normal replies, bounded to one minute after release.
        if phase == TcpPhase::Closed || tcp_elapsed(now, self.since) >= self.max_age {
            return if awaiting_read_reply {
                TcpReleaseProgress::Wait
            } else {
                TcpReleaseProgress::Retire
            };
        }
        if matches!(phase, TcpPhase::Established | TcpPhase::CloseWait)
            && tcp_elapsed(now, self.last_fin_attempt) >= SCHED_HZ
        {
            self.last_fin_attempt = now;
            return TcpReleaseProgress::RetryFin;
        }
        TcpReleaseProgress::Wait
    }
}

fn seq_ge(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) >= 0
}

fn seq_le(a: u32, b: u32) -> bool {
    (a.wrapping_sub(b) as i32) <= 0
}

fn seq_between(start: u32, end: u32, value: u32) -> bool {
    seq_ge(value, start) && seq_le(value, end)
}

struct TcpSendSegmentRawInput<'a> {
    is_v6: bool,
    local_port: u16,
    remote_ip: Ipv4Addr,
    remote_ip6: Ipv6Addr,
    remote_port: u16,
    window: u16,
    seq: u32,
    ack: u32,
    flags: u16,
    payload: &'a [u8],
}

struct TcpAllocSlotInput {
    direct: abi::net::stream::SocketStreams,
    owner: TcpOwner,
    req_id: u64,
    trace_id: u64,
    dst_ip: Ipv4Addr,
    dst_ip6: Ipv6Addr,
    dst_port: u16,
    now_ticks: u64,
    is_v6: bool,
}

struct TcpIngestSlotInput<'a> {
    idx: usize,
    src_ip: Ipv4Addr,
    src_ip6: Ipv6Addr,
    src_port: u16,
    seq: u32,
    ack: u32,
    flags: u16,
    window: u16,
    options: &'a [u8],
    payload: &'a [u8],
}

fn tcp_v1_ingress_ready(
    owner: TcpOwner,
    sock_id: u32,
    delivered_len: usize,
) -> Option<TcpIngressReady> {
    if delivered_len == 0 || sock_id == 0 {
        return None;
    }
    tcp_v1_recv_readiness(owner, sock_id)
}

fn tcp_v1_recv_readiness(owner: TcpOwner, sock_id: u32) -> Option<TcpIngressReady> {
    if sock_id == 0 {
        return None;
    }
    match owner {
        TcpOwner::V1(slot_index) => Some(TcpIngressReady {
            slot_index,
            sock_id,
        }),
        #[cfg(feature = "codex-host-callback")]
        TcpOwner::Callback => None,
        TcpOwner::V0 | TcpOwner::Connection { .. } => None,
    }
}

fn tcp_owner_v1_slot_index(owner: TcpOwner) -> Option<usize> {
    match owner {
        TcpOwner::V1(slot_index) => Some(slot_index),
        #[cfg(feature = "codex-host-callback")]
        TcpOwner::Callback => None,
        TcpOwner::V0 | TcpOwner::Connection { .. } => None,
    }
}

// The byte-stream receive window is independent of any one IPC reply.
// Reserve for one complete TLS record plus its framing, only on live sockets.
const TCP_RECEIVE_CAPACITY: usize = 16 * 1024 + 512;

fn reserve_tcp_receive_window(slot: &mut TcpSlot) -> bool {
    if slot.recv_buf.len() >= TCP_RECEIVE_CAPACITY {
        return true;
    }
    if slot
        .recv_buf
        .try_reserve_exact(TCP_RECEIVE_CAPACITY)
        .is_err()
    {
        return false;
    }
    slot.recv_buf.resize(TCP_RECEIVE_CAPACITY, 0);
    true
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct TcpRecvDrainReport {
    copied: usize,
    recv_len_before: usize,
    recv_len_after: usize,
}

fn tcp_buffer_in_order_payload(
    slot: &mut TcpSlot,
    seq: u32,
    payload: &[u8],
) -> (usize, Option<u32>) {
    if slot.read_shutdown {
        slot.conn.ack_next = seq.wrapping_add(payload.len() as u32);
        return (payload.len(), None);
    }
    if let Some(stream) = slot.receive_stream.as_mut() {
        let (copied, reader) = stream.write(payload);
        if copied == 0 {
            return (0, None);
        }
        slot.conn.recv_len = stream.capacity() - stream.space();
        slot.conn.ack_next = seq.wrapping_add(copied as u32);
        return (copied, reader);
    }
    let available = slot.recv_buf.len().saturating_sub(slot.conn.recv_len);
    let copy_len = payload.len().min(available);
    if copy_len == 0 {
        return (0, None);
    }
    let capacity = slot.recv_buf.len();
    let tail = (slot.recv_head + slot.conn.recv_len) % capacity;
    let (first, second) =
        abi::net::stream::spans(capacity, tail, copy_len).expect("bounded TCP receive window");
    let (prefix, suffix) = payload[..copy_len].split_at(first.len());
    slot.recv_buf[first].copy_from_slice(prefix);
    slot.recv_buf[second].copy_from_slice(suffix);
    slot.conn.recv_len += copy_len;
    slot.conn.ack_next = seq.wrapping_add(copy_len as u32);
    (copy_len, None)
}

fn tcp_receive_limit(slot: &TcpSlot) -> usize {
    let free = VirtioNet::tcp_local_window(slot) as usize;
    slot.receive_window.right_edge.map_or(free, |edge| {
        free.min((edge.wrapping_sub(slot.conn.ack_next) as i32).max(0) as usize)
    })
}

fn tcp_stage_bytes(slot: &mut TcpSlot, offset: usize, bytes: &[u8]) -> bool {
    if slot.read_shutdown {
        return true;
    }
    if let Some(stream) = &mut slot.receive_stream {
        return stream.stage_at(offset, bytes);
    }
    let capacity = slot.recv_buf.len();
    let Some(end) = offset.checked_add(bytes.len()) else {
        return false;
    };
    if capacity == 0 || end > capacity.saturating_sub(slot.conn.recv_len) {
        return false;
    }
    let start = (slot.recv_head + slot.conn.recv_len + offset) % capacity;
    let (first, second) = abi::net::stream::spans(capacity, start, bytes.len())
        .expect("bounded private receive window");
    let (a, b) = bytes.split_at(first.len());
    slot.recv_buf[first].copy_from_slice(a);
    slot.recv_buf[second].copy_from_slice(b);
    true
}

fn tcp_receive_payload(slot: &mut TcpSlot, seq: u32, payload: &[u8]) -> (usize, Option<u32>) {
    let result = tcp_accept_payload(slot, seq, payload);
    // Every byte counted here advanced the acknowledgement: the connection
    // carried it in order, whichever side opened it.
    slot.received_in_order = slot.received_in_order.saturating_add(result.0);
    result
}

fn tcp_accept_payload(slot: &mut TcpSlot, seq: u32, payload: &[u8]) -> (usize, Option<u32>) {
    if slot.conn.fin_recv || payload.is_empty() {
        return (0, None);
    }
    slot.consider_receive_growth();
    let next = slot.conn.ack_next;
    let limit = tcp_receive_limit(slot);
    let limit = slot
        .receive_order
        .fin()
        .map_or(limit, |fin| limit.min(fin.wrapping_sub(next) as usize));
    let ahead = seq.wrapping_sub(next) as i32;
    let (offset, data) = if ahead > 0 {
        (ahead as usize, payload)
    } else if let Some((_, data)) = tcp_payload_view_at_ack(seq, next, payload) {
        (0, data)
    } else {
        return (0, None);
    };
    let accepted = data.len().min(limit.saturating_sub(offset));
    if accepted < data.len()
        && let Some(stream) = &mut slot.receive_stream
    {
        stream.rejected(data.len() - accepted);
    }
    if accepted == 0 {
        return (0, None);
    }
    let bytes = &data[..accepted];
    if offset == 0 && !slot.receive_order.has_gaps() {
        return tcp_buffer_in_order_payload(slot, next, bytes);
    }
    // A consumer may free space while these holes are filled. Its observation
    // cannot expose these bytes until the producer publishes a continuous prefix.
    let mut order = core::mem::take(&mut slot.receive_order);
    let coverage_bytes = if slot.receive_stream.is_some() {
        slot.receive_capacity()
    } else {
        usize::from(u16::MAX) + 1
    };
    let stored = order.store(offset, bytes, coverage_bytes, |at, data| {
        tcp_stage_bytes(slot, at, data)
    });
    if !stored && let Some(stream) = &mut slot.receive_stream {
        stream.rejected(bytes.len());
    }
    let prefix = if stored { order.prefix() } else { 0 };
    let (published, reader) = if prefix == 0 {
        (0, None)
    } else if slot.read_shutdown {
        (prefix, None)
    } else if let Some(stream) = &mut slot.receive_stream {
        let result = stream.publish_staged(prefix);
        slot.conn.recv_len = stream.capacity() - stream.space();
        result
    } else {
        slot.conn.recv_len += prefix;
        (prefix, None)
    };
    if published != 0 {
        order.published(published);
        slot.conn.ack_next = next.wrapping_add(published as u32);
    }
    slot.receive_order = order;
    (published, reader)
}

fn tcp_payload_view_at_ack<'a>(
    seq: u32,
    ack_next: u32,
    payload: &'a [u8],
) -> Option<(u32, &'a [u8])> {
    if payload.is_empty() {
        return None;
    }
    let already_acked = ack_next.wrapping_sub(seq) as i32;
    if already_acked < 0 {
        return None;
    }
    let offset = already_acked as usize;
    if offset >= payload.len() {
        return None;
    }
    Some((ack_next, &payload[offset..]))
}

fn tcp_fin_seq(seq: u32, payload_len: usize) -> u32 {
    seq.wrapping_add(payload_len as u32)
}

fn tcp_peek_prefix(slot: &TcpSlot, out: &mut [u8]) -> usize {
    let len = slot.conn.recv_len.min(slot.recv_buf.len()).min(out.len());
    let first = len.min(slot.recv_buf.len() - slot.recv_head);
    out[..first].copy_from_slice(&slot.recv_buf[slot.recv_head..slot.recv_head + first]);
    out[first..len].copy_from_slice(&slot.recv_buf[..len - first]);
    len
}

fn tcp_drain_recv_buffer_report(slot: &mut TcpSlot, out: &mut [u8]) -> TcpRecvDrainReport {
    let recv_len_before = slot.conn.recv_len;
    let len = tcp_peek_prefix(slot, out);
    if len == 0 {
        return TcpRecvDrainReport {
            copied: 0,
            recv_len_before,
            recv_len_after: slot.conn.recv_len,
        };
    }
    let capacity = slot.recv_buf.len();
    slot.conn.recv_len -= len;
    slot.recv_head = if slot.conn.recv_len == 0 {
        0
    } else {
        (slot.recv_head + len) % capacity
    };

    // A reader draining a nearly full window can use more space on its next
    // flight. Keep idle sockets small and cap the advertised unscaled window.
    if recv_len_before >= capacity - capacity / 4
        && capacity < u16::MAX as usize
        && !slot.recv_growth_failed
    {
        let grown = (capacity * 2).min(u16::MAX as usize);
        if slot.recv_buf.try_reserve_exact(grown - capacity).is_ok() {
            slot.recv_buf.rotate_left(slot.recv_head);
            slot.recv_head = 0;
            slot.recv_buf.resize(grown, 0);
        } else {
            slot.recv_growth_failed = true;
        }
    }
    TcpRecvDrainReport {
        copied: len,
        recv_len_before,
        recv_len_after: slot.conn.recv_len,
    }
}

fn tcp_drain_recv_buffer(slot: &mut TcpSlot, out: &mut [u8]) -> usize {
    tcp_drain_recv_buffer_report(slot, out).copied
}

fn tcp_empty_recv_result(phase: TcpPhase, fin_recv: bool) -> core::result::Result<usize, i32> {
    if matches!(
        phase,
        TcpPhase::CloseWait | TcpPhase::Closing | TcpPhase::LastAck
    ) || fin_recv
    {
        Ok(0)
    } else {
        Err(-(abi::errno::EAGAIN as i32))
    }
}

fn tcp_conn_v1_recv_ready_after_drain(conn: &TcpConn) -> bool {
    conn.recv_len != 0
        || matches!(
            conn.phase,
            TcpPhase::CloseWait | TcpPhase::Closing | TcpPhase::LastAck
        )
        || conn.fin_recv
}

fn tcp_closed_recv_errno(slot: &TcpSlot) -> i32 {
    match slot.conn.last_error {
        Some(error) => -i32::from(error.errno()),
        None => -(abi::errno::ECONNRESET as i32),
    }
}

fn tcp_open_closed_errno(slot: &TcpSlot) -> i32 {
    tcp_closed_recv_errno(slot)
}

fn tcp_record_publication_clock_v1(
    conn: &mut TcpConn,
    now_ticks: u64,
    publication: Option<&TxPublicationReceiptV1>,
) -> bool {
    if publication.is_none() {
        return false;
    }
    conn.last_tx_ticks = now_ticks;
    true
}

fn tcp_record_retransmit_publication_v1(
    conn: &mut TcpConn,
    now_ticks: u64,
    publication: Option<&TxPublicationReceiptV1>,
) {
    if tcp_record_publication_clock_v1(conn, now_ticks, publication) {
        conn.retries = conn.retries.saturating_add(1);
    }
}

fn tcp_slot_matches_open_request(
    slot: &TcpSlot,
    owner: TcpOwner,
    req_id: u64,
    trace_id: u64,
    dst_ip: Ipv4Addr,
    dst_ip6: Ipv6Addr,
    dst_port: u16,
    is_v6: bool,
) -> bool {
    slot.in_use
        && slot.owner == owner
        && slot.is_v6 == is_v6
        && slot.release.is_none()
        && ((slot.open_req_id == Some(req_id)
            && (!matches!(owner, TcpOwner::V1(_)) || slot.open_trace_id == trace_id))
            || slot.completed_open == Some((req_id, trace_id)))
        && slot.open_dst_ip == dst_ip
        && slot.remote_ip6 == dst_ip6
        && slot.open_dst_port == dst_port
}

fn tcp_slot_matches_open_dst(
    slot: &TcpSlot,
    owner: TcpOwner,
    dst_ip: Ipv4Addr,
    dst_ip6: Ipv6Addr,
    dst_port: u16,
    is_v6: bool,
) -> bool {
    // V0 polls by destination with a fresh request ID. V1 receives a
    // completion for its particular request and can open this peer in parallel.
    owner == TcpOwner::V0
        && slot.in_use
        && slot.owner == owner
        && slot.is_v6 == is_v6
        && slot.open_req_id.is_some()
        && slot.open_dst_ip == dst_ip
        && slot.remote_ip6 == dst_ip6
        && slot.open_dst_port == dst_port
}

fn finish_tcp_open(slot: &mut TcpSlot) {
    if let (TcpOwner::V1(_), Some(request)) = (slot.owner, slot.open_req_id) {
        slot.completed_open = Some((request, slot.open_trace_id));
    }
    slot.open_req_id = None;
    slot.open_trace_id = 0;
    slot.conn.last_error = None;
}

fn tcp_v1_open_completion_from_slot(
    tcp_slot_index: usize,
    slot: &TcpSlot,
) -> Option<TcpOpenCompletion> {
    let TcpOwner::V1(owner_slot_index) = slot.owner else {
        return None;
    };
    let req_id = slot.open_req_id?;
    let trace_id = slot.open_trace_id;
    let opcode = if slot.is_v6 {
        abi::net::NetSockOpcode::TcpOpen6 as u32
    } else {
        abi::net::NetSockOpcode::TcpOpen as u32
    };
    match slot.conn.phase {
        TcpPhase::Established => Some(TcpOpenCompletion {
            tcp_slot_index,
            owner_slot_index,
            opcode,
            req_id,
            trace_id,
            dst_ip: slot.open_dst_ip,
            dst_ip6: slot.remote_ip6,
            dst_port: slot.open_dst_port,
            errno: 0,
            sock_id: slot.sock_id,
        }),
        TcpPhase::Closed => Some(TcpOpenCompletion {
            tcp_slot_index,
            owner_slot_index,
            opcode,
            req_id,
            trace_id,
            dst_ip: slot.open_dst_ip,
            dst_ip6: slot.remote_ip6,
            dst_port: slot.open_dst_port,
            errno: tcp_open_closed_errno(slot),
            sock_id: 0,
        }),
        _ => None,
    }
}

fn tcp_slot_has_recv_wait_for_owner(slot: &TcpSlot, owner_slot_index: usize) -> bool {
    slot.in_use
        && matches!(slot.owner, TcpOwner::V1(idx) if idx == owner_slot_index)
        && slot.recv_wait_req_id.is_some()
}

fn tcp_recv_wait_response_capacity(requested_len: u16) -> usize {
    let requested = usize::from(requested_len.min(abi::net::NET_SOCK_MAX_PAYLOAD as u16));
    if requested == 0 {
        abi::net::NET_SOCK_MAX_PAYLOAD
    } else {
        requested
    }
}

fn tcp_slot_recv_wait_completion(slot: &mut TcpSlot) -> Option<NetSockRpcMsg> {
    let req_id = slot.recv_wait_req_id?;
    let trace_id = slot.recv_wait_trace_id;
    let sock_id = slot.sock_id;
    let recv_cap = tcp_recv_wait_response_capacity(slot.recv_wait_capacity);
    let phase = slot.conn.phase;

    let mut resp = NetSockRpcMsg {
        opcode: if slot.recv_wait_peek {
            abi::net::NetSockOpcode::TcpPeekWait
        } else {
            abi::net::NetSockOpcode::TcpRecvWait
        } as u32,
        req_id,
        trace_id,
        sock_id,
        errno: 0,
        payload_len: 0,
        ..NetSockRpcMsg::default()
    };

    if slot.release.is_some() {
        resp.errno = -(abi::errno::ENOTCONN as i32);
    } else if slot.conn.recv_len == 0 {
        if phase == TcpPhase::Closed {
            resp.errno = if slot.conn.fin_recv && slot.conn.last_error.is_none() {
                0
            } else {
                tcp_closed_recv_errno(slot)
            };
        } else {
            match tcp_empty_recv_result(phase, slot.conn.fin_recv) {
                Ok(0) => {}
                Ok(_) => {}
                Err(errno) if errno == -(abi::errno::EAGAIN as i32) => return None,
                Err(errno) => resp.errno = errno,
            }
        }
    } else {
        let len = if slot.recv_wait_peek {
            tcp_peek_prefix(slot, &mut resp.payload[..recv_cap])
        } else {
            tcp_drain_recv_buffer(slot, &mut resp.payload[..recv_cap])
        };
        resp.payload_len = len as u16;
    }

    slot.recv_wait_req_id = None;
    slot.recv_wait_trace_id = 0;
    slot.recv_wait_capacity = 0;
    slot.recv_wait_peek = false;
    Some(resp)
}

/// The TCP packet an ICMPv6 destination-unreachable quotes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Icmp6UnreachableTcp {
    source: Ipv6Addr,
    remote: Ipv6Addr,
    local_port: u16,
    remote_port: u16,
    errno: u16,
}

impl Icmp6UnreachableTcp {
    /// `icmp` is the whole ICMPv6 message: type, code, checksum, four unused
    /// bytes, then the start of the packet that was sent (its IPv6 header and
    /// at least the TCP ports).
    fn parse(icmp: &[u8]) -> Option<Self> {
        const IPPROTO_TCP_LOCAL: u8 = 6;
        if icmp.first() != Some(&crate::proto::ipv6::ICMPV6_TYPE_DEST_UNREACH) {
            return None;
        }
        let sent = icmp.get(8..)?;
        if sent.len() < 40 + 4 || sent[0] >> 4 != 6 || sent[6] != IPPROTO_TCP_LOCAL {
            return None;
        }
        let mut source = [0u8; 16];
        let mut remote = [0u8; 16];
        source.copy_from_slice(&sent[8..24]);
        remote.copy_from_slice(&sent[24..40]);
        Some(Self {
            source: Ipv6Addr(source),
            remote: Ipv6Addr(remote),
            local_port: u16::from_be_bytes([sent[40], sent[41]]),
            remote_port: u16::from_be_bytes([sent[42], sent[43]]),
            errno: crate::proto::tcp::unreachable_errno(icmp[1]),
        })
    }
}

impl VirtioNet {
    fn tcp_publish_writable(&mut self, index: usize) {
        let slot = &self.tcp_slots[index];
        let Some(owner) = tcp_owner_v1_slot_index(slot.owner) else {
            return;
        };
        let writable = slot.release.is_none()
            && matches!(slot.conn.phase, TcpPhase::Established | TcpPhase::CloseWait)
            && !slot.conn.send_inflight
            && slot.conn.peer_window != 0;
        if slot.published_writable == Some(writable) {
            return;
        }
        let Some(client) = self.sock_state_v1.get(owner) else {
            return;
        };
        let Some(ipc) = self.sock_ipc_v1.get_mut(owner) else {
            return;
        };
        if client.client_pid == 0
            || ipc.response_owner_matches(client.client_pid, client.net_ns) != Ok(true)
        {
            return;
        }
        if let Ok(changed) = ipc.publish_tcp_writable(slot.sock_id, writable) {
            self.tcp_slots[index].published_writable = Some(writable);
            if changed
                && writable
                && let Ok(bell) = ipc.try_load_resp_doorbell()
            {
                let _ = libos_common::eventtx::event_signal(&bell);
            }
        }
    }

    fn tcp_publish_v1_recv_ready_update(&mut self, idx: usize, source: &str) {
        let (owner_slot_index, sock_id, ready, local_port, remote_port) = {
            let slot = &self.tcp_slots[idx];
            let Some(owner_slot_index) = tcp_owner_v1_slot_index(slot.owner) else {
                return;
            };
            (
                owner_slot_index,
                slot.sock_id,
                slot.release.is_none() && tcp_conn_v1_recv_ready_after_drain(&slot.conn),
                slot.conn.local_port,
                slot.conn.remote_port,
            )
        };
        let published_sock_id = if ready {
            sock_id
        } else {
            abi::net::NET_SOCK_V1_RX_READY_NONE
        };
        let namespace_id = self
            .sock_state_v1
            .get(owner_slot_index)
            .map(|state| state.net_ns)
            .unwrap_or(0);
        let ok = self
            .sock_ipc_v1
            .get_mut(owner_slot_index)
            .is_some_and(|ipc| {
                ipc.publish_tcp_readable(sock_id, ready).is_ok()
                    && ipc.publish_rx_ready_sock_id(published_sock_id).is_ok()
            });
        if ok {
            let (reason_code, waitset_bits) = if ready {
                (
                    abi::net::NETWORK_WAITSET_READINESS_REASON_RX_READY_PUBLISHED,
                    abi::waitset::WAITSET_IPC_STOR,
                )
            } else {
                (
                    abi::net::NETWORK_WAITSET_READINESS_REASON_RX_READY_CLEARED,
                    0,
                )
            };
            emit_network_rx_ready_waitset_readiness(
                namespace_id,
                owner_slot_index,
                sock_id,
                local_port,
                remote_port,
                reason_code,
                waitset_bits,
            );
        }
        if option_env!("KAGIROI_NET_TRACE_PAYLOAD") != Some("1") {
            return;
        }
        serial_println!(
            "[NET][tcp] recv_ready_update(v1) source={} slot={} sock_id={} ready={} published_sock_id={} ok={} role=networkos_tcp_recv_ready_update acceptance_eligible=0 direct_merge=0 release_proof=0",
            source,
            owner_slot_index,
            sock_id,
            ready as u8,
            published_sock_id,
            ok as u8
        );
    }

    fn tcp_emit_recv_window_update(
        &mut self,
        idx: usize,
        report: TcpRecvDrainReport,
        source: &str,
    ) {
        if report.copied == 0 {
            return;
        }
        let (sock_id, local_port, remote_port, seq, ack, window) = {
            let slot = &self.tcp_slots[idx];
            (
                slot.sock_id,
                slot.conn.local_port,
                slot.conn.remote_port,
                slot.conn.seq_next,
                slot.conn.ack_next,
                Self::tcp_local_window(slot),
            )
        };
        let send_ok = match self.tcp_send_segment_from_slot(idx, seq, ack, 0x10, &[]) {
            Ok(_receipt) => true,
            Err(error) => {
                serial_println!(
                    "[NET][tcp] recv_window_update tx err={:?} sock_id={}",
                    error,
                    sock_id
                );
                false
            }
        };
        if option_env!("KAGIROI_NET_TRACE_PAYLOAD") != Some("1") {
            return;
        }
        serial_println!(
            "[NET][tcp] recv_window_update(v1) source={} sock_id={} local_port={} remote_port={} copied={} recv_len_before={} recv_len_after={} window={} seq={} ack={} send_ok={} role=networkos_tcp_recv_window_update acceptance_eligible=0 direct_merge=0 release_proof=0",
            source,
            sock_id,
            local_port,
            remote_port,
            report.copied,
            report.recv_len_before,
            report.recv_len_after,
            window,
            seq,
            ack,
            send_ok as u8
        );
    }

    fn tcp_local_window(slot: &TcpSlot) -> u32 {
        if slot.read_shutdown {
            return slot.receive_capacity() as u32;
        }
        if let Some(stream) = &slot.receive_stream {
            return stream.space() as u32;
        }
        let avail = slot
            .recv_buf
            .len()
            .saturating_sub(slot.conn.recv_len)
            .min(u16::MAX as usize);
        avail as u32
    }

    fn tcp_send_segment_raw(&mut self, input: TcpSendSegmentRawInput<'_>) -> TxPublicationResultV1 {
        let TcpSendSegmentRawInput {
            is_v6,
            local_port,
            remote_ip,
            remote_ip6,
            remote_port,
            window,
            seq,
            ack,
            flags,
            payload,
        } = input;
        let dst_mac = if is_v6 {
            let now = self.now_ticks();
            match self.ipv6_resolve_mac(remote_ip6, now) {
                Some(mac) => mac,
                None => return Err(TxPublicationErrorV1::Rejected(Error::WouldBlock)),
            }
        } else {
            self.gateway_mac.unwrap_or(MacAddr::BROADCAST)
        };
        let mut frame = [0u8; TX_HDR_LEN + 1600];
        let payload_buf = &mut frame[TX_HDR_LEN..];
        let wlen = if is_v6 {
            build_tcp_segment_v6(TcpSegmentV6Input {
                out: payload_buf,
                src_mac: self.mac,
                dst_mac,
                src_ip: self.ip6,
                dst_ip: remote_ip6,
                src_port: local_port,
                dst_port: remote_port,
                seq,
                ack,
                flags,
                window,
                payload,
                hop_limit: 64,
            })
        } else {
            build_tcp_segment(TcpSegmentInput {
                out: payload_buf,
                src_mac: self.mac,
                dst_mac,
                src_ip: self.ip,
                dst_ip: remote_ip,
                src_port: local_port,
                dst_port: remote_port,
                seq,
                ack,
                flags,
                window,
                payload,
                ttl: 64,
            })
        };
        let Some(wlen) = wlen else {
            return Err(TxPublicationErrorV1::Rejected(Error::IOError));
        };
        self.send_frame(&payload_buf[..wlen], dst_mac)
    }

    fn tcp_send_segment_from_slot(
        &mut self,
        slot_idx: usize,
        seq: u32,
        ack: u32,
        flags: u16,
        payload: &[u8],
    ) -> TxPublicationResultV1 {
        let (local_port, remote_ip, remote_ip6, remote_port, is_v6) = {
            let slot = &self.tcp_slots[slot_idx];
            let conn = &slot.conn;
            (
                conn.local_port,
                conn.remote_ip,
                slot.remote_ip6,
                conn.remote_port,
                slot.is_v6,
            )
        };
        let (window, advertised) = self.tcp_slots[slot_idx].advertisement(ack, flags);
        let sent = self.tcp_send_segment_raw(TcpSendSegmentRawInput {
            is_v6,
            local_port,
            remote_ip,
            remote_ip6,
            remote_port,
            window,
            seq,
            ack,
            flags,
            payload,
        });
        let slot = &mut self.tcp_slots[slot_idx];
        if flags & 0x10 != 0 {
            if sent.is_ok()
                && (ack == slot.conn.ack_next
                    || slot
                        .pending_syn_ack
                        .is_some_and(|p| p.outgoing() == (seq, ack)))
            {
                slot.receive_window.published(ack, advertised);
            } else if sent.is_err() && flags == 0x10 && slot.conn.phase != TcpPhase::SynSent {
                // Only a submitted ACK can retire the pending update.
                slot.receive_window.ack_pending = true;
            }
        }
        sent
    }

    fn tcp_clear_readable(&mut self, idx: usize) {
        let slot = &self.tcp_slots[idx];
        if let Some(owner) = tcp_owner_v1_slot_index(slot.owner)
            && let Some(ipc) = self.sock_ipc_v1.get_mut(owner)
        {
            let _ = ipc.publish_tcp_readable(slot.sock_id, false);
        }
    }

    pub(super) fn tcp_reset_slot(&mut self, idx: usize) {
        self.tcp_clear_readable(idx);
        self.tcp_slots[idx] = TcpSlot::new();
    }

    fn tcp_owner_policy(&self, owner: TcpOwner) -> NetNamespacePolicy {
        match owner {
            #[cfg(feature = "codex-host-callback")]
            TcpOwner::Callback => NetNamespacePolicy::new(NetNamespacePolicy::ROOT_NAMESPACE),
            TcpOwner::V0 => NetNamespacePolicy::new(NetNamespacePolicy::ROOT_NAMESPACE),
            TcpOwner::V1(slot_index) => self
                .sock_state_v1
                .get(slot_index)
                .map(|state| NetNamespacePolicy::new(state.net_ns))
                .unwrap_or_else(|| NetNamespacePolicy::new(u32::MAX)),
            TcpOwner::Connection { namespace, .. } => NetNamespacePolicy::new(namespace),
        }
    }

    fn tcp_find_slot_by_owner_sock(&self, owner: TcpOwner, sock_id: u32) -> Option<usize> {
        if sock_id == 0 {
            return None;
        }
        self.tcp_slots
            .iter()
            .enumerate()
            .find(|(_, slot)| {
                slot.in_use
                    && slot.release.is_none()
                    && slot.owner == owner
                    && slot.sock_id == sock_id
            })
            .map(|(idx, _)| idx)
    }

    fn tcp_find_slot_by_open(
        &self,
        owner: TcpOwner,
        req_id: u64,
        trace_id: u64,
        dst_ip: Ipv4Addr,
        dst_ip6: Ipv6Addr,
        dst_port: u16,
        is_v6: bool,
    ) -> Option<usize> {
        if req_id == 0 {
            return None;
        }
        self.tcp_slots
            .iter()
            .enumerate()
            .find(|(_, slot)| {
                tcp_slot_matches_open_request(
                    slot, owner, req_id, trace_id, dst_ip, dst_ip6, dst_port, is_v6,
                )
            })
            .map(|(idx, _)| idx)
    }

    fn tcp_find_slot_by_open_dst(
        &self,
        owner: TcpOwner,
        dst_ip: Ipv4Addr,
        dst_ip6: Ipv6Addr,
        dst_port: u16,
        is_v6: bool,
    ) -> Option<usize> {
        self.tcp_slots
            .iter()
            .enumerate()
            .find(|(_, slot)| {
                tcp_slot_matches_open_dst(slot, owner, dst_ip, dst_ip6, dst_port, is_v6)
            })
            .map(|(idx, _)| idx)
    }

    /// An ICMPv6 destination-unreachable (`icmp`: the whole ICMPv6 message)
    /// for a TCP SYN this side sent: the waiting open fails at once.
    /// Returns whether a connection was named.
    pub(super) fn tcp_icmp6_unreachable(&mut self, icmp: &[u8]) -> bool {
        let Some(quoted) = Icmp6UnreachableTcp::parse(icmp) else {
            return false;
        };
        if quoted.source != self.ip6 && quoted.source != self.ip6_ll {
            return false;
        }
        let named = self.tcp_slots.iter_mut().any(|slot| {
            slot.fail_unreachable_v6(
                quoted.remote,
                quoted.remote_port,
                quoted.local_port,
                quoted.errno,
            )
        });
        if named {
            serial_println!(
                "[NET][tcp6] open failed on icmpv6 unreachable errno={} port={}",
                quoted.errno,
                quoted.remote_port
            );
        }
        named
    }

    fn tcp_poll_open_slot(&mut self, idx: usize) -> (i32, u32) {
        let slot = &mut self.tcp_slots[idx];
        if slot.completed_open.is_some() {
            return (0, slot.sock_id);
        }
        let phase = slot.conn.phase;
        if matches!(phase, TcpPhase::Established) {
            finish_tcp_open(slot);
            return (0, self.tcp_slots[idx].sock_id);
        }
        if matches!(phase, TcpPhase::Closed) {
            let errno = tcp_open_closed_errno(&self.tcp_slots[idx]);
            self.tcp_reset_slot(idx);
            return (errno, 0);
        }
        (-(abi::errno::EAGAIN as i32), 0)
    }

    pub(super) fn tcp_next_v1_open_completion(
        &self,
        owner_slot_index: usize,
    ) -> Option<TcpOpenCompletion> {
        self.tcp_slots
            .iter()
            .enumerate()
            .filter_map(|(idx, slot)| tcp_v1_open_completion_from_slot(idx, slot))
            .find(|completion| completion.owner_slot_index == owner_slot_index)
    }

    pub(super) fn tcp_consume_v1_open_completion(&mut self, completion: TcpOpenCompletion) -> bool {
        let idx = completion.tcp_slot_index;
        let Some(slot) = self.tcp_slots.get_mut(idx) else {
            return false;
        };
        if slot.open_req_id != Some(completion.req_id)
            || slot.open_trace_id != completion.trace_id
            || !matches!(slot.owner, TcpOwner::V1(owner_idx) if owner_idx == completion.owner_slot_index)
        {
            return false;
        }
        match slot.conn.phase {
            TcpPhase::Established => {
                finish_tcp_open(slot);
                true
            }
            TcpPhase::Closed => {
                self.tcp_reset_slot(idx);
                true
            }
            _ => false,
        }
    }

    pub(super) fn tcp_arm_v1_recv_wait_request(
        &mut self,
        owner: TcpOwner,
        sock_id: u32,
        req_id: u64,
        trace_id: u64,
        requested_len: u16,
        peek: bool,
    ) -> i32 {
        let Some(idx) = self.tcp_find_slot_by_owner_sock(owner, sock_id) else {
            return -(abi::errno::ENOENT as i32);
        };
        if self.tcp_slots[idx].receive_stream.is_some() {
            return -(abi::errno::EOPNOTSUPP as i32);
        }
        let phase = self.tcp_slots[idx].conn.phase;
        if !matches!(
            phase,
            TcpPhase::Established
                | TcpPhase::FinWait1
                | TcpPhase::FinWait2
                | TcpPhase::CloseWait
                | TcpPhase::Closing
                | TcpPhase::LastAck
        ) {
            return -(abi::errno::ENOENT as i32);
        }
        if self.tcp_slots[idx].recv_wait_req_id.is_some() {
            return -(abi::errno::EAGAIN as i32);
        }
        self.tcp_slots[idx].recv_wait_req_id = Some(req_id);
        self.tcp_slots[idx].recv_wait_trace_id = trace_id;
        self.tcp_slots[idx].recv_wait_capacity = requested_len;
        self.tcp_slots[idx].recv_wait_peek = peek;
        0
    }

    pub(super) fn tcp_take_v1_recv_completion(
        &mut self,
        owner_slot_index: usize,
    ) -> Option<NetSockRpcMsg> {
        let idx = self
            .tcp_slots
            .iter()
            .enumerate()
            .find(|(_, slot)| tcp_slot_has_recv_wait_for_owner(slot, owner_slot_index))
            .map(|(idx, _)| idx)?;

        let recv_len_before = self.tcp_slots[idx].conn.recv_len;
        let resp = tcp_slot_recv_wait_completion(&mut self.tcp_slots[idx])?;
        let report = TcpRecvDrainReport {
            copied: usize::from(resp.payload_len),
            recv_len_before,
            recv_len_after: self.tcp_slots[idx].conn.recv_len,
        };
        if resp.errno == 0 && resp.opcode != abi::net::NetSockOpcode::TcpPeekWait as u32 {
            self.tcp_emit_recv_window_update(idx, report, "recv_wait_completion");
            self.tcp_publish_v1_recv_ready_update(idx, "recv_wait_completion");
        }
        Some(resp)
    }

    fn tcp_find_slot_by_tuple_v4(
        &self,
        src_ip: Ipv4Addr,
        src_port: u16,
        dst_port: u16,
    ) -> Option<usize> {
        self.tcp_slots
            .iter()
            .enumerate()
            .find(|(_, slot)| {
                slot.in_use
                    && !slot.is_v6
                    && slot.conn.local_port == dst_port
                    && slot.conn.remote_ip == src_ip
                    && slot.conn.remote_port == src_port
            })
            .map(|(idx, _)| idx)
    }

    fn tcp_find_slot_by_tuple_v6(
        &self,
        src_ip: Ipv6Addr,
        src_port: u16,
        dst_port: u16,
    ) -> Option<usize> {
        self.tcp_slots
            .iter()
            .enumerate()
            .find(|(_, slot)| {
                slot.in_use
                    && slot.is_v6
                    && slot.conn.local_port == dst_port
                    && slot.remote_ip6 == src_ip
                    && slot.conn.remote_port == src_port
            })
            .map(|(idx, _)| idx)
    }

    fn tcp_alloc_slot(&mut self, input: TcpAllocSlotInput) -> Option<usize> {
        let TcpAllocSlotInput {
            direct,
            owner,
            req_id,
            trace_id,
            dst_ip,
            dst_ip6,
            dst_port,
            now_ticks,
            is_v6,
        } = input;
        for (idx, slot) in self.tcp_slots.iter_mut().enumerate() {
            if slot.in_use || self.local_streams.iter().any(|stream| stream.bank == idx) {
                continue;
            }
            *slot = TcpSlot::new();
            let channel = tcp_owner_v1_slot_index(owner)
                .and_then(|index| self.sock_ipc_v1.get(index))
                .map(|ipc| ipc.slot_index());
            // A network connection's socket keeps both rings here (stage B4-2c).
            let private = matches!(owner, TcpOwner::Connection { .. });
            slot.receive_stream = if private {
                stream_rx::open_private()
            } else if direct != abi::net::stream::SocketStreams::Rpc {
                stream_rx::open_for_free_slot(
                    idx,
                    channel,
                    req_id,
                    trace_id,
                    direct == abi::net::stream::SocketStreams::Duplex,
                    None,
                )
            } else {
                None
            };
            if (private || direct != abi::net::stream::SocketStreams::Rpc)
                && slot.receive_stream.is_none()
            {
                return None;
            }
            if private {
                // The private rings are the stream's whole receive window.
            } else if slot.receive_stream.is_some() {
                serial_println!(
                    "[NET][tcp] SharedData RX slot={} bytes={}",
                    idx,
                    stream_rx::CAPACITY
                );
            } else if !reserve_tcp_receive_window(slot) {
                return None;
            }
            slot.in_use = true;
            slot.owner = owner;
            slot.sock_id = (idx as u32) + 1;
            slot.open_req_id = Some(req_id);
            slot.open_trace_id = trace_id;
            slot.open_dst_ip = dst_ip;
            slot.open_dst_port = dst_port;
            slot.is_v6 = is_v6;
            slot.remote_ip6 = dst_ip6;
            self.tcp_open_start(idx, now_ticks, dst_ip, dst_ip6, dst_port, is_v6);
            return Some(idx);
        }
        None
    }

    pub(super) fn tcp_open_start(
        &mut self,
        slot_idx: usize,
        now_ticks: u64,
        dst_ip: Ipv4Addr,
        dst_ip6: Ipv6Addr,
        dst_port: u16,
        is_v6: bool,
    ) {
        let init_seq = (now_ticks as u32).wrapping_add(0x1000);
        let local_port =
            allocate_tcp_source_port(&mut self.next_tcp_source_port, &self.tcp_slots, now_ticks);
        {
            let slot = &mut self.tcp_slots[slot_idx];
            slot.conn = TcpConn::new();
            slot.received_in_order = 0;
            slot.conn.phase = TcpPhase::SynSent;
            slot.conn.local_port = local_port;
            slot.conn.remote_ip = dst_ip;
            slot.conn.remote_port = dst_port;
            slot.is_v6 = is_v6;
            slot.remote_ip6 = dst_ip6;
            slot.conn.seq_next = init_seq;
            slot.conn.ack_next = 0;
            slot.conn.peer_seq = 0;
            slot.conn.peer_window = u32::from(TCP_DEFAULT_WINDOW);
            slot.conn.recv_window = TCP_DEFAULT_WINDOW;
            slot.conn.retries = 0;
            slot.conn.last_error = None;
        }
        self.tcp_try_initial_syn(slot_idx, now_ticks);
    }

    fn tcp_try_initial_syn(&mut self, idx: usize, now: u64) {
        let slot = &self.tcp_slots[idx];
        if slot.initial_syn_expired(now) {
            self.tcp_slots[idx].fail_initial_syn();
            return;
        }
        let (is_v6, dst_ip6, seq) = (slot.is_v6, slot.remote_ip6, slot.conn.seq_next);
        let routed = if is_v6 {
            self.ipv6_resolve_mac(dst_ip6, now).is_some()
        } else {
            self.ensure_gateway_mac(now)
        };
        if routed {
            let result = self.tcp_send_segment_from_slot(idx, seq, 0, 0x02, &[]);
            self.tcp_slots[idx].finish_initial_syn(now, result);
        }
    }

    pub(super) fn tcp_open_request(
        &mut self,
        owner: TcpOwner,
        direct: abi::net::stream::SocketStreams,
        req_id: u64,
        trace_id: u64,
        dst_ip: Ipv4Addr,
        dst_port: u16,
    ) -> (i32, u32) {
        #[cfg(feature = "codex-host-callback")]
        if dst_ip == callback::GATEWAY && dst_port == 1457 {
            let permitted = matches!(owner,TcpOwner::V1(i) if self.sock_ipc_v1.get(i).is_some_and(|s|
                s.slot_index()==abi::net::NET_XCHAN_V1_SLOT_NETWORK) && self.sock_state_v1.get(i).is_some_and(|s|
                s.client_pid==libos_common::spawn_policy::DISPLAYOS_PID))
                && self
                    .callback
                    .listener
                    .is_some_and(|(owner, id)| self.local_tcp.exact_listener(owner, id, 1455));
            if !permitted {
                return (-(abi::errno::EACCES as i32), 0);
            }
        }
        #[cfg(feature = "codex-host-callback")]
        if dst_ip == callback::GATEWAY
            && callback::PORTS.contains(&dst_port)
            && owner != TcpOwner::Callback
        {
            return (-(abi::errno::EACCES as i32), 0);
        }
        if let Some(idx) = self.tcp_find_slot_by_open(
            owner,
            req_id,
            trace_id,
            dst_ip,
            Ipv6Addr::UNSPECIFIED,
            dst_port,
            false,
        ) {
            return self.tcp_poll_open_slot(idx);
        }
        if let Some(idx) =
            self.tcp_find_slot_by_open_dst(owner, dst_ip, Ipv6Addr::UNSPECIFIED, dst_port, false)
        {
            self.tcp_slots[idx].open_req_id = Some(req_id);
            self.tcp_slots[idx].open_trace_id = trace_id;
            return self.tcp_poll_open_slot(idx);
        }
        let now_ticks = self.now_ticks();
        if self
            .tcp_alloc_slot(TcpAllocSlotInput {
                direct,
                owner,
                req_id,
                trace_id,
                dst_ip,
                dst_ip6: Ipv6Addr::UNSPECIFIED,
                dst_port,
                now_ticks,
                is_v6: false,
            })
            .is_some()
        {
            return (-(abi::errno::EAGAIN as i32), 0);
        }
        (-(abi::errno::EBUSY as i32), 0)
    }

    pub(super) fn tcp_open_request_v6(
        &mut self,
        owner: TcpOwner,
        direct: abi::net::stream::SocketStreams,
        req_id: u64,
        trace_id: u64,
        dst_ip: Ipv6Addr,
        dst_port: u16,
    ) -> (i32, u32) {
        if let Some(idx) = self.tcp_find_slot_by_open(
            owner,
            req_id,
            trace_id,
            Ipv4Addr([0; 4]),
            dst_ip,
            dst_port,
            true,
        ) {
            return self.tcp_poll_open_slot(idx);
        }
        if let Some(idx) =
            self.tcp_find_slot_by_open_dst(owner, Ipv4Addr([0; 4]), dst_ip, dst_port, true)
        {
            self.tcp_slots[idx].open_req_id = Some(req_id);
            self.tcp_slots[idx].open_trace_id = trace_id;
            return self.tcp_poll_open_slot(idx);
        }
        let now_ticks = self.now_ticks();
        if self
            .tcp_alloc_slot(TcpAllocSlotInput {
                direct,
                owner,
                req_id,
                trace_id,
                dst_ip: Ipv4Addr([0; 4]),
                dst_ip6: dst_ip,
                dst_port,
                now_ticks,
                is_v6: true,
            })
            .is_some()
        {
            return (-(abi::errno::EAGAIN as i32), 0);
        }
        (-(abi::errno::EBUSY as i32), 0)
    }

    pub(super) fn tcp_send_request(
        &mut self,
        owner: TcpOwner,
        sock_id: u32,
        payload: &[u8],
    ) -> core::result::Result<u16, i32> {
        let Some(idx) = self.tcp_find_slot_by_owner_sock(owner, sock_id) else {
            return Err(-(abi::errno::ENOENT as i32));
        };
        if self.tcp_slots[idx]
            .receive_stream
            .as_ref()
            .is_some_and(|s| s.duplex())
        {
            return Err(-(abi::errno::EOPNOTSUPP as i32));
        }
        self.tcp_send_now(idx, payload)
    }

    fn tcp_send_now(&mut self, idx: usize, payload: &[u8]) -> core::result::Result<u16, i32> {
        let phase = self.tcp_slots[idx].conn.phase;
        if !matches!(phase, TcpPhase::Established | TcpPhase::CloseWait) {
            return Err(-(abi::errno::ENOENT as i32));
        }
        if self.tcp_slots[idx].conn.send_inflight {
            return Err(-(abi::errno::EAGAIN as i32));
        }
        let peer_window = self.tcp_slots[idx].conn.peer_window as usize;
        let mut len = payload.len().min(self.tcp_slots[idx].conn.send_buf.len());
        if peer_window == 0 {
            return Err(-(abi::errno::EAGAIN as i32));
        }
        if len > peer_window {
            len = peer_window;
        }
        if len == 0 {
            return Err(-(abi::errno::EINVAL as i32));
        }
        let now = self.now_ticks();
        let before_send = self.tcp_slots[idx].conn;
        let (seq, ack) = {
            let conn = &mut self.tcp_slots[idx].conn;
            conn.send_buf[..len].copy_from_slice(&payload[..len]);
            conn.send_len = len as u16;
            conn.send_seq = conn.seq_next;
            conn.seq_next = conn.seq_next.wrapping_add(len as u32);
            conn.send_inflight = true;
            conn.retries = 0;
            (conn.send_seq, conn.ack_next)
        };
        match self.tcp_send_segment_from_slot(idx, seq, ack, 0x18, &payload[..len]) {
            Ok(receipt) => {
                tcp_record_publication_clock_v1(&mut self.tcp_slots[idx].conn, now, Some(&receipt));
                self.tcp_publish_writable(idx);
                Ok(len as u16)
            }
            Err(error) => {
                self.tcp_slots[idx].conn = before_send;
                serial_println!("[NET][tcp] send request tx err={:?}", error);
                Err(-(abi::errno::EAGAIN as i32))
            }
        }
    }

    pub(super) fn tcp_recv_request(
        &mut self,
        owner: TcpOwner,
        sock_id: u32,
        out: &mut [u8],
        peek: bool,
    ) -> core::result::Result<usize, i32> {
        let Some(idx) = self.tcp_find_slot_by_owner_sock(owner, sock_id) else {
            return Err(-(abi::errno::ENOENT as i32));
        };
        if self.tcp_slots[idx].receive_stream.is_some() {
            return Err(-(abi::errno::EOPNOTSUPP as i32));
        }
        let phase = self.tcp_slots[idx].conn.phase;
        if phase == TcpPhase::Closed && self.tcp_slots[idx].conn.recv_len == 0 {
            let slot = &self.tcp_slots[idx];
            return if slot.conn.fin_recv && slot.conn.last_error.is_none() {
                Ok(0)
            } else {
                Err(tcp_closed_recv_errno(slot))
            };
        }
        if !matches!(
            phase,
            TcpPhase::Closed
                | TcpPhase::Established
                | TcpPhase::FinWait1
                | TcpPhase::FinWait2
                | TcpPhase::CloseWait
                | TcpPhase::Closing
                | TcpPhase::LastAck
        ) {
            return Err(-(abi::errno::ENOENT as i32));
        }
        if self.tcp_slots[idx].conn.recv_len == 0 {
            return tcp_empty_recv_result(phase, self.tcp_slots[idx].conn.fin_recv);
        }
        if peek {
            return Ok(tcp_peek_prefix(&self.tcp_slots[idx], out));
        }
        let report = tcp_drain_recv_buffer_report(&mut self.tcp_slots[idx], out);
        self.tcp_emit_recv_window_update(idx, report, "recv_request");
        self.tcp_publish_v1_recv_ready_update(idx, "recv_request");
        Ok(report.copied)
    }

    pub(super) fn tcp_close_request(&mut self, owner: TcpOwner, sock_id: u32) -> i32 {
        let Some(idx) = self.tcp_find_slot_by_owner_sock(owner, sock_id) else {
            return -(abi::errno::ENOENT as i32);
        };
        self.tcp_start_or_poll_close(idx)
    }

    pub(super) fn tcp_shutdown_request(&mut self, owner: TcpOwner, id: u32, how: i32) -> i32 {
        let (read, write) = match how {
            0 => (true, false),
            1 => (false, true),
            2 => (true, true),
            _ => return -(abi::errno::EINVAL as i32),
        };
        let Some(idx) = self.tcp_find_slot_by_owner_sock(owner, id) else {
            return -(abi::errno::ENOTCONN as i32);
        };
        let slot = &mut self.tcp_slots[idx];
        let Some(stream) = slot.receive_stream.as_mut().filter(|s| s.duplex()) else {
            return -(abi::errno::EOPNOTSUPP as i32);
        };
        if matches!(slot.conn.phase, TcpPhase::SynSent | TcpPhase::Closed) || slot.release.is_some()
        {
            return -(abi::errno::ENOTCONN as i32);
        }
        if write && !slot.write_shutdown {
            if !stream.seal_sender() {
                return -(abi::errno::EIO as i32);
            }
            slot.write_shutdown = true;
        }
        if read && !slot.read_shutdown {
            stream.finish();
            slot.read_shutdown = true;
        }
        0
    }

    pub(super) fn tcp_release_request(&mut self, owner: TcpOwner, sock_id: u32) -> i32 {
        let Some(idx) = self.tcp_find_slot_by_owner_sock(owner, sock_id) else {
            return -(abi::errno::ENOENT as i32);
        };
        let abortive = self.tcp_slots[idx]
            .receive_stream
            .as_ref()
            .is_some_and(|ring| {
                let value = ring.close_linger();
                value.enabled() && value.seconds() == 0
            });
        self.tcp_begin_release(idx, abortive)
    }
    pub(super) fn tcp_release_control(
        &mut self,
        owner: TcpOwner,
        id: u32,
        epoch: u64,
        abortive: bool,
    ) -> i32 {
        let Some(idx) = id.checked_sub(1).map(|i| i as usize) else {
            return -(abi::errno::ENOENT as i32);
        };
        let matches = self.tcp_slots.get(idx).is_some_and(|s| {
            s.in_use
                && s.owner == owner
                && s.sock_id == id
                && (epoch == 0
                    || s.receive_stream
                        .as_ref()
                        .is_some_and(|r| r.epoch() == epoch))
        });
        if !matches {
            // Only an already-revoked, generation-bound open description may
            // acknowledge a late explicit close without touching a reused slot.
            return if epoch != 0 {
                0
            } else {
                -(abi::errno::ENOENT as i32)
            };
        }
        if self.tcp_slots[idx].release.is_some() {
            return 0;
        }
        self.tcp_begin_release(idx, abortive)
    }
    fn tcp_abort_release(&mut self, idx: usize) {
        let conn = &self.tcp_slots[idx].conn;
        if conn.phase == TcpPhase::Closed
            || self
                .tcp_send_segment_from_slot(idx, conn.seq_next, conn.ack_next, 0x14, &[])
                .is_ok()
        {
            self.tcp_reset_slot(idx);
        }
    }

    fn tcp_begin_release(&mut self, idx: usize, abortive: bool) -> i32 {
        let phase = self.tcp_slots[idx].conn.phase;
        if self.tcp_slots[idx].open_req_id.is_some() || phase == TcpPhase::SynSent {
            return -(abi::errno::EBUSY as i32);
        }
        let now = self.now_ticks();
        let max_age = self.tcp_slots[idx]
            .receive_stream
            .as_ref()
            .and_then(|ring| socket::linger_duration(ring.close_linger()))
            .unwrap_or(0)
            .max(60 * SCHED_HZ);
        self.tcp_slots[idx].release_reader(now, max_age, abortive);
        // Stop publication on this identity; the tuple stays live for peer
        // ACKs and retransmission after the Linux descriptor is gone.
        self.tcp_publish_writable(idx);
        self.tcp_clear_readable(idx);
        if abortive {
            self.tcp_abort_release(idx);
            return 0;
        }
        if matches!(phase, TcpPhase::Established | TcpPhase::CloseWait) {
            self.tcp_start_or_poll_close(idx);
        }
        0
    }

    fn tcp_start_or_poll_close(&mut self, idx: usize) -> i32 {
        let phase = self.tcp_slots[idx].conn.phase;
        if matches!(phase, TcpPhase::Closed) {
            self.tcp_reset_slot(idx);
            return 0;
        }
        if self.tcp_slots[idx]
            .receive_stream
            .as_ref()
            .is_some_and(|s| {
                s.duplex() && (s.queued_to_send() != 0 || self.tcp_slots[idx].conn.send_inflight)
            })
        {
            return -(abi::errno::EAGAIN as i32);
        }
        if matches!(phase, TcpPhase::CloseWait) {
            let now = self.now_ticks();
            let before_send = self.tcp_slots[idx].conn;
            let (seq, ack) = {
                let conn = &mut self.tcp_slots[idx].conn;
                conn.fin_sent = true;
                conn.fin_seq = conn.seq_next;
                conn.seq_next = conn.seq_next.wrapping_add(1);
                conn.retries = 0;
                conn.phase = TcpPhase::LastAck;
                (conn.fin_seq, conn.ack_next)
            };
            match self.tcp_send_segment_from_slot(idx, seq, ack, 0x11, &[]) {
                Ok(receipt) => {
                    tcp_record_publication_clock_v1(
                        &mut self.tcp_slots[idx].conn,
                        now,
                        Some(&receipt),
                    );
                }
                Err(error) => {
                    self.tcp_slots[idx].conn = before_send;
                    serial_println!("[NET][tcp] close-wait fin tx err={:?}", error);
                }
            }
            return -(abi::errno::EAGAIN as i32);
        }
        if !self.tcp_slots[idx].conn.fin_sent {
            let now = self.now_ticks();
            let before_send = self.tcp_slots[idx].conn;
            let (seq, ack) = {
                let conn = &mut self.tcp_slots[idx].conn;
                conn.fin_sent = true;
                conn.fin_seq = conn.seq_next;
                conn.seq_next = conn.seq_next.wrapping_add(1);
                conn.retries = 0;
                conn.phase = TcpPhase::FinWait1;
                (conn.fin_seq, conn.ack_next)
            };
            match self.tcp_send_segment_from_slot(idx, seq, ack, 0x11, &[]) {
                Ok(receipt) => {
                    tcp_record_publication_clock_v1(
                        &mut self.tcp_slots[idx].conn,
                        now,
                        Some(&receipt),
                    );
                }
                Err(error) => {
                    self.tcp_slots[idx].conn = before_send;
                    serial_println!("[NET][tcp] fin tx err={:?}", error);
                }
            }
            return -(abi::errno::EAGAIN as i32);
        }
        -(abi::errno::EAGAIN as i32)
    }

    fn tcp_progress_released_slot(&mut self, idx: usize, now: u64) {
        let slot = &mut self.tcp_slots[idx];
        let Some(release) = &mut slot.release else {
            return;
        };
        match release.advance(now, slot.conn.phase, slot.recv_wait_req_id.is_some()) {
            TcpReleaseProgress::Retire => self.tcp_reset_slot(idx),
            TcpReleaseProgress::RetryFin => {
                self.tcp_start_or_poll_close(idx);
            }
            TcpReleaseProgress::Wait => {}
        }
    }

    fn drive_stream_writer(&mut self, idx: usize, now: u64) {
        let mut bytes = [0u8; crate::proto::tcp::IPV4_RECEIVE_MSS as usize];
        // Give other sockets service even while this producer is backlogged.
        for _ in 0..self.tx.size {
            let slot = &mut self.tcp_slots[idx];
            if !matches!(slot.conn.phase, TcpPhase::Established | TcpPhase::CloseWait) {
                return;
            }
            let (Some(window), Some(stream)) = (&slot.send_window, &mut slot.receive_stream) else {
                return;
            };
            let mut queued = stream.queued_to_send();
            if queued == 0 {
                if stream.arm_send() {
                    return;
                }
                queued = stream.queued_to_send();
            }
            let segment = match window.plan(queued, now) {
                Ok(Some(segment)) => segment,
                Ok(None) => return,
                Err(()) => {
                    stream.fail(abi::errno::ETIMEDOUT as u32);
                    slot.conn.phase = TcpPhase::Closed;
                    slot.conn.last_error = Some(crate::proto::tcp::TcpError::Timeout);
                    return;
                }
            };
            if stream.peek_send_at(segment.offset, &mut bytes[..segment.len]) != segment.len {
                stream.fail(abi::errno::EIO as u32);
                slot.conn.phase = TcpPhase::Closed;
                slot.conn.last_error = Some(crate::proto::tcp::TcpError::Reset);
                return;
            }
            let ack = slot.conn.ack_next;
            if self
                .tcp_send_segment_from_slot(idx, segment.sequence, ack, 0x18, &bytes[..segment.len])
                .is_err()
            {
                return;
            }
            let slot = &mut self.tcp_slots[idx];
            let window = slot.send_window.as_mut().expect("same active slot");
            let retransmitted = window.published(segment, now);
            if retransmitted != 0
                && let Some(stream) = &mut slot.receive_stream
            {
                stream.retransmitted(retransmitted);
            }
            slot.conn.seq_next = window.next_seq();
        }
    }

    pub(super) fn tcp_tick(&mut self, now_ticks: u64) {
        stream_rx::begin_tick();
        for idx in 0..self.tcp_slots.len() {
            if !self.tcp_slots[idx].in_use {
                continue;
            }
            let slot = &self.tcp_slots[idx];
            if slot
                .release
                .as_ref()
                .is_some_and(|released| released.abortive)
            {
                self.tcp_abort_release(idx);
                continue;
            }
            if slot.release.is_none()
                && slot.receive_stream.as_ref().is_some_and(|ring| {
                    if !ring.reader_gone() {
                        return false;
                    }
                    let value = ring.close_linger();
                    value.enabled() && value.seconds() == 0
                })
            {
                self.tcp_begin_release(idx, true);
                continue;
            }
            self.drive_stream_writer(idx, now_ticks);
            let slot = &mut self.tcp_slots[idx];
            slot.consider_receive_growth();
            if let Some(stream) = slot.receive_stream.as_mut() {
                if stream.reader_gone() && slot.release.is_none() {
                    let (owner, id) = (slot.owner, slot.sock_id);
                    self.tcp_release_request(owner, id);
                } else {
                    let receiving = matches!(
                        slot.conn.phase,
                        TcpPhase::Established | TcpPhase::FinWait1 | TcpPhase::FinWait2
                    ) && !slot.conn.fin_recv;
                    let ack = slot.conn.ack_next;
                    let offered = if receiving {
                        let free = if slot.read_shutdown {
                            stream.capacity() as u32
                        } else {
                            let threshold = slot.receive_window.next_credit(
                                ack,
                                stream.capacity(),
                                receive_mss(slot.is_v6),
                                slot.conn.peer_shift.is_some(),
                            );
                            stream.watch_space(threshold) as u32
                        };
                        slot.receive_window.offer(
                            ack,
                            free,
                            stream.capacity(),
                            receive_mss(slot.is_v6),
                            crate::proto::tcp::window_limit(slot.conn.peer_shift.is_some()),
                        )
                    } else {
                        0
                    };
                    let (_, offered) =
                        crate::proto::tcp::window_on_wire(offered, slot.conn.peer_shift.is_some());
                    if slot.window_update_due(offered)
                        || (receiving && slot.receive_window.delayed_due(now_ticks))
                    {
                        let seq = slot.conn.seq_next;
                        let _ = self.tcp_send_segment_from_slot(idx, seq, ack, 0x10, &[]);
                    }
                }
            }
            let slot = &self.tcp_slots[idx];
            if slot.receive_stream.is_none()
                && slot.receive_window.ack_pending
                && slot.conn.phase != TcpPhase::SynSent
            {
                let (seq, ack) = (slot.conn.seq_next, slot.conn.ack_next);
                let _ = self.tcp_send_segment_from_slot(idx, seq, ack, 0x10, &[]);
            }
            let slot = &self.tcp_slots[idx];
            if slot.write_shutdown
                && slot.release.is_none()
                && matches!(slot.conn.phase, TcpPhase::Established | TcpPhase::CloseWait)
                && slot
                    .receive_stream
                    .as_ref()
                    .is_some_and(|s| s.queued_to_send() == 0)
            {
                self.tcp_start_or_poll_close(idx);
            }
            self.tcp_tick_slot(idx, now_ticks);
            let slot = &mut self.tcp_slots[idx];
            if slot.conn.phase == TcpPhase::Closed
                && let Some(error) = slot.conn.last_error
                && let Some(stream) = slot.receive_stream.as_mut()
            {
                stream.fail(u32::from(error.errno()));
            }
            self.tcp_progress_released_slot(idx, now_ticks);
            if self.tcp_slots[idx].in_use {
                self.tcp_slots[idx].publish_tcp_info();
                self.tcp_publish_writable(idx);
            }
        }
    }

    fn tcp_complete_handshake(&mut self, idx: usize, now: u64) {
        let Some(peer) = self.tcp_slots[idx].pending_syn_ack else {
            return;
        };
        if tcp_elapsed(now, peer.received) >= (u64::from(TCP_MAX_RETRIES) + 1) * SCHED_HZ {
            let slot = &mut self.tcp_slots[idx];
            slot.pending_syn_ack = None;
            slot.conn.phase = TcpPhase::Closed;
            slot.conn.last_error = Some(crate::proto::tcp::TcpError::Timeout);
            return;
        }
        let (seq, ack) = peer.outgoing();
        let submitted = self
            .tcp_send_segment_from_slot(idx, seq, ack, 0x10, &[])
            .is_ok();
        self.tcp_slots[idx].finish_syn_ack(submitted, now);
        if submitted {
            serial_println!("[NET][tcp] connect ok");
        }
    }

    fn tcp_tick_slot(&mut self, idx: usize, now_ticks: u64) {
        let rto = SCHED_HZ.max(1);
        let phase = self.tcp_slots[idx].conn.phase;
        match phase {
            TcpPhase::SynSent => {
                if self.tcp_slots[idx].pending_syn_ack.is_some() {
                    self.tcp_complete_handshake(idx, now_ticks);
                    return;
                }
                if self.tcp_slots[idx].initial_syn_deferred_since.is_some() {
                    self.tcp_try_initial_syn(idx, now_ticks);
                    return;
                }
                let last_tx = self.tcp_slots[idx].conn.last_tx_ticks;
                if tcp_elapsed(now_ticks, last_tx) < rto {
                    return;
                }
                let ready = if self.tcp_slots[idx].is_v6 {
                    self.ipv6_resolve_mac(self.tcp_slots[idx].remote_ip6, now_ticks)
                        .is_some()
                } else {
                    self.ensure_gateway_mac(now_ticks)
                };
                if !ready {
                    let owner_slot = tcp_owner_v1_slot_index(self.tcp_slots[idx].owner);
                    tcp_record_retransmit_publication_v1(
                        &mut self.tcp_slots[idx].conn,
                        now_ticks,
                        None,
                    );
                    if let Some(owner_slot) = owner_slot {
                        serial_println!(
                            "[NET][tcp] open_tick(v1) phase=synsent_route_unresolved tcp_slot={} owner_slot={} opcode={} req_id={} trace_id={} retries={} closed={} now_ticks={}",
                            idx,
                            owner_slot,
                            if self.tcp_slots[idx].is_v6 {
                                abi::net::NetSockOpcode::TcpOpen6 as u32
                            } else {
                                abi::net::NetSockOpcode::TcpOpen as u32
                            },
                            self.tcp_slots[idx].open_req_id.unwrap_or(0),
                            self.tcp_slots[idx].open_trace_id,
                            self.tcp_slots[idx].conn.retries,
                            matches!(self.tcp_slots[idx].conn.phase, TcpPhase::Closed) as u8,
                            now_ticks
                        );
                    }
                    return;
                }
                if self.tcp_slots[idx].conn.retries >= TCP_MAX_RETRIES {
                    self.tcp_slots[idx].conn.phase = TcpPhase::Closed;
                    self.tcp_slots[idx].conn.last_error =
                        Some(crate::proto::tcp::TcpError::Timeout);
                    return;
                }
                let seq_next = self.tcp_slots[idx].conn.seq_next;
                match self.tcp_send_segment_from_slot(idx, seq_next, 0, 0x02, &[]) {
                    Ok(receipt) => {
                        tcp_record_retransmit_publication_v1(
                            &mut self.tcp_slots[idx].conn,
                            now_ticks,
                            Some(&receipt),
                        );
                    }
                    Err(error) => {
                        serial_println!("[NET][tcp] syn retry tx err={:?}", error);
                    }
                }
            }
            TcpPhase::Established
            | TcpPhase::FinWait1
            | TcpPhase::FinWait2
            | TcpPhase::CloseWait
            | TcpPhase::Closing
            | TcpPhase::LastAck => {
                let last_tx = self.tcp_slots[idx].conn.last_tx_ticks;
                if self.tcp_slots[idx].conn.send_inflight && tcp_elapsed(now_ticks, last_tx) >= rto
                {
                    let ready = if self.tcp_slots[idx].is_v6 {
                        self.ipv6_resolve_mac(self.tcp_slots[idx].remote_ip6, now_ticks)
                            .is_some()
                    } else {
                        self.ensure_gateway_mac(now_ticks)
                    };
                    if !ready {
                        return;
                    }
                    if self.tcp_slots[idx].conn.retries >= TCP_MAX_RETRIES {
                        serial_println!(
                            "[NET][tcp] send timeout ticks={} ms={}",
                            now_ticks,
                            Self::ticks_to_ms(now_ticks)
                        );
                        self.tcp_slots[idx].conn.send_inflight = false;
                    } else {
                        let (seq, ack, payload) = {
                            let conn = &self.tcp_slots[idx].conn;
                            let len = conn.send_len as usize;
                            let payload = conn.send_buf[..len].to_vec();
                            (conn.send_seq, conn.ack_next, payload)
                        };
                        match self.tcp_send_segment_from_slot(idx, seq, ack, 0x18, &payload) {
                            Ok(receipt) => {
                                tcp_record_retransmit_publication_v1(
                                    &mut self.tcp_slots[idx].conn,
                                    now_ticks,
                                    Some(&receipt),
                                );
                            }
                            Err(error) => {
                                serial_println!("[NET][tcp] data retry tx err={:?}", error);
                            }
                        }
                    }
                }
                if self.tcp_slots[idx].conn.fin_sent
                    && tcp_elapsed(now_ticks, last_tx) >= rto
                    && self.tcp_slots[idx].conn.retries < TCP_MAX_RETRIES
                {
                    let ready = if self.tcp_slots[idx].is_v6 {
                        self.ipv6_resolve_mac(self.tcp_slots[idx].remote_ip6, now_ticks)
                            .is_some()
                    } else {
                        self.ensure_gateway_mac(now_ticks)
                    };
                    if !ready {
                        return;
                    }
                    let (seq, ack) = {
                        let conn = &self.tcp_slots[idx].conn;
                        (conn.fin_seq, conn.ack_next)
                    };
                    match self.tcp_send_segment_from_slot(idx, seq, ack, 0x11, &[]) {
                        Ok(receipt) => {
                            tcp_record_retransmit_publication_v1(
                                &mut self.tcp_slots[idx].conn,
                                now_ticks,
                                Some(&receipt),
                            );
                        }
                        Err(error) => {
                            serial_println!("[NET][tcp] fin retry tx err={:?}", error);
                        }
                    }
                }
            }
            TcpPhase::Closed => {}
        }
    }

    pub(super) fn tcp_ingest(&mut self, input: TcpIngestInput<'_>) -> Option<TcpIngressReady> {
        let TcpIngestInput {
            src_ip,
            src_port,
            dst_port,
            seq,
            ack,
            flags,
            window,
            options,
            payload,
        } = input;
        let Some(idx) = self.tcp_find_slot_by_tuple_v4(src_ip, src_port, dst_port) else {
            return None;
        };
        if !self
            .tcp_owner_policy(self.tcp_slots[idx].owner)
            .allows_v1_rx_delivery()
        {
            return None;
        }
        self.tcp_ingest_slot(TcpIngestSlotInput {
            idx,
            src_ip,
            src_ip6: Ipv6Addr::UNSPECIFIED,
            src_port,
            seq,
            ack,
            flags,
            window,
            options,
            payload,
        })
    }

    pub(super) fn tcp_ingest_v6(&mut self, input: TcpIngestV6Input<'_>) -> Option<TcpIngressReady> {
        let TcpIngestV6Input {
            src_ip,
            src_port,
            dst_port,
            seq,
            ack,
            flags,
            window,
            options,
            payload,
        } = input;
        let Some(idx) = self.tcp_find_slot_by_tuple_v6(src_ip, src_port, dst_port) else {
            return None;
        };
        if !self
            .tcp_owner_policy(self.tcp_slots[idx].owner)
            .allows_v1_rx_delivery()
        {
            return None;
        }
        self.tcp_ingest_slot(TcpIngestSlotInput {
            idx,
            src_ip: Ipv4Addr([0; 4]),
            src_ip6: src_ip,
            src_port,
            seq,
            ack,
            flags,
            window,
            options,
            payload,
        })
    }

    fn tcp_ingest_slot(&mut self, input: TcpIngestSlotInput<'_>) -> Option<TcpIngressReady> {
        let idx = input.idx;
        let ready = self.tcp_process_segment(input);
        self.tcp_slots[idx].publish_tcp_info();
        ready
    }
    fn tcp_process_segment(&mut self, input: TcpIngestSlotInput<'_>) -> Option<TcpIngressReady> {
        let TcpIngestSlotInput {
            idx,
            src_ip,
            src_ip6,
            src_port,
            seq,
            ack,
            flags,
            window,
            options,
            payload,
        } = input;
        let phase = self.tcp_slots[idx].conn.phase;
        // Until the first SYN is submitted, this tuple has no wire handshake to answer.
        if phase == TcpPhase::Closed || self.tcp_slots[idx].initial_syn_deferred_since.is_some() {
            return None;
        }
        if self.tcp_slots[idx].is_v6 {
            if src_ip6 != self.tcp_slots[idx].remote_ip6
                || src_port != self.tcp_slots[idx].conn.remote_port
            {
                return None;
            }
        } else if src_ip != self.tcp_slots[idx].conn.remote_ip
            || src_port != self.tcp_slots[idx].conn.remote_port
        {
            return None;
        }
        // A peer FIN can arrive after the consumer cursor was revoked but
        // before the asynchronous close request or the next socket tick.
        let slot = &mut self.tcp_slots[idx];
        if !slot.read_shutdown
            && slot
                .receive_stream
                .as_ref()
                .is_some_and(|s| s.reader_gone())
        {
            slot.read_shutdown = true;
        }
        if flags & 0x04 != 0 {
            serial_println!("[NET][tcp] reset");
            self.tcp_slots[idx].conn.phase = TcpPhase::Closed;
            self.tcp_slots[idx].conn.last_error = Some(crate::proto::tcp::TcpError::Reset);
            if let Some(stream) = &mut self.tcp_slots[idx].receive_stream {
                stream.fail(abi::errno::ECONNRESET as u32);
            }
            return None;
        }
        if phase == TcpPhase::SynSent {
            if flags & 0x17 == 0x12 && ack == self.tcp_slots[idx].conn.seq_next.wrapping_add(1) {
                let now = self.now_ticks();
                let mss = send_window::peer_mss(options, self.tcp_slots[idx].is_v6);
                self.tcp_slots[idx].pending_syn_ack.get_or_insert(SynAck {
                    peer_shift: send_window::peer_shift(options),
                    mss,
                    seq,
                    ack,
                    window,
                    received: now,
                });
                self.tcp_complete_handshake(idx, now);
            }
            return None;
        }
        if flags & 2 != 0 {
            // A repeated SYN-ACK is still an unscaled handshake segment.
            // Preserve the negotiated window and acknowledge the current prefix.
            let conn = &self.tcp_slots[idx].conn;
            if flags & 0x10 != 0 && seq == conn.peer_seq {
                let _ =
                    self.tcp_send_segment_from_slot(idx, conn.seq_next, conn.ack_next, 0x10, &[]);
            }
            return None;
        }
        let window = u32::from(window) << self.tcp_slots[idx].conn.peer_shift.unwrap_or(0);
        self.tcp_slots[idx].conn.peer_window = window;
        let mut ingress_ready = None;
        if flags & 0x10 != 0 {
            if self.tcp_slots[idx].send_window.is_some() {
                let now = self.now_ticks();
                let slot = &mut self.tcp_slots[idx];
                let n = slot.send_window.as_mut().expect("duplex slot").acknowledge(
                    seq,
                    ack,
                    window,
                    payload.is_empty() && flags & 0x17 == 0x10,
                    now,
                );
                if n > 0
                    && let Some(stream) = &mut slot.receive_stream
                    && !stream.sent(n)
                {
                    stream.fail(abi::errno::EIO as u32);
                    slot.conn.phase = TcpPhase::Closed;
                    slot.conn.last_error = Some(crate::proto::tcp::TcpError::Reset);
                    return None;
                }
            }
            let (send_seq, send_len, seq_next, fin_seq, fin_sent) = {
                let conn = &self.tcp_slots[idx].conn;
                (
                    conn.send_seq,
                    conn.send_len,
                    conn.seq_next,
                    conn.fin_seq,
                    conn.fin_sent,
                )
            };
            let send_end = send_seq.wrapping_add(send_len as u32);
            if self.tcp_slots[idx].conn.send_inflight
                && seq_between(send_seq, seq_next, ack)
                && seq_ge(ack, send_end)
            {
                let conn = &mut self.tcp_slots[idx].conn;
                conn.send_inflight = false;
                conn.send_len = 0;
                conn.retries = 0;
            }
            if fin_sent
                && seq_between(fin_seq, seq_next, ack)
                && seq_ge(ack, fin_seq.wrapping_add(1))
            {
                let phase = {
                    let conn = &mut self.tcp_slots[idx].conn;
                    conn.fin_sent = false;
                    conn.phase
                };
                match phase {
                    TcpPhase::FinWait1 => {
                        self.tcp_slots[idx].conn.phase = TcpPhase::FinWait2;
                    }
                    TcpPhase::LastAck | TcpPhase::Closing => {
                        self.tcp_slots[idx].conn.phase = TcpPhase::Closed;
                    }
                    _ => {}
                }
            }
        }
        // A persist/keepalive probe may have no payload and sequence
        // RCV.NXT-1. Reply with the current ACK and window even if still zero.
        if flags & 0x17 == 0x10
            && payload.is_empty()
            && self.tcp_slots[idx].receive_stream.is_some()
            && seq == self.tcp_slots[idx].conn.ack_next.wrapping_sub(1)
        {
            let conn = &self.tcp_slots[idx].conn;
            let _ = self.tcp_send_segment_from_slot(idx, conn.seq_next, conn.ack_next, 0x10, &[]);
        }
        let payload_len = payload.len();
        let ack_before = self.tcp_slots[idx].conn.ack_next;
        if flags & 0x01 != 0 && !self.tcp_slots[idx].conn.fin_recv {
            let window = tcp_receive_limit(&self.tcp_slots[idx]);
            self.tcp_slots[idx].receive_order.observe_fin(
                ack_before,
                tcp_fin_seq(seq, payload_len),
                window,
            );
        }
        if payload_len > 0 {
            let had_gaps = self.tcp_slots[idx].receive_order.has_gaps();
            let (copy_len, reader) = tcp_receive_payload(&mut self.tcp_slots[idx], seq, payload);
            if self.wake_pid == 0
                && let Some(pid) = reader
            {
                // Finish the NIC receipt and ACK before offering the remainder of this turn.
                self.wake_pid = pid;
            }
            if copy_len > 0 {
                let (seq_next, ack_next) = {
                    let conn = &self.tcp_slots[idx].conn;
                    (conn.seq_next, conn.ack_next)
                };
                // Preserve quick ACKs for the handshake, short control records,
                // gaps, FIN, short copies, and flow-control exhaustion. When
                // consecutive large segments arrive, one cumulative ACK covers
                // a pair. Any outbound ACK can satisfy the pending deadline.
                let delay = if self.tcp_slots[idx].receive_stream.is_some() {
                    let now = self.now_ticks();
                    let slot = &mut self.tcp_slots[idx];
                    let mss = usize::from(receive_mss(slot.is_v6));
                    let eligible = !had_gaps
                        && seq == ack_before
                        && flags & 0x03 == 0
                        && copy_len == payload_len
                        && copy_len >= mss.div_ceil(2)
                        && Self::tcp_local_window(slot) as usize >= mss;
                    slot.receive_window.defer_data_ack(now, eligible)
                } else {
                    false
                };
                if delay {
                    ingress_ready = tcp_v1_ingress_ready(
                        self.tcp_slots[idx].owner,
                        self.tcp_slots[idx].sock_id,
                        copy_len,
                    );
                } else {
                    match self.tcp_send_segment_from_slot(idx, seq_next, ack_next, 0x10, &[]) {
                        Ok(_receipt) => {
                            if option_env!("KAGIROI_NET_TRACE_PAYLOAD") == Some("1") {
                                serial_println!("[NET][tcp] rx ok len={}", copy_len);
                            }
                            ingress_ready = tcp_v1_ingress_ready(
                                self.tcp_slots[idx].owner,
                                self.tcp_slots[idx].sock_id,
                                copy_len,
                            );
                        }
                        Err(_) => {
                            // Both backings already contain these bytes; preserve the
                            // application wake and retry the cumulative ACK next poll.
                            self.tcp_slots[idx].receive_window.ack_pending = true;
                            ingress_ready = tcp_v1_ingress_ready(
                                self.tcp_slots[idx].owner,
                                self.tcp_slots[idx].sock_id,
                                copy_len,
                            );
                        }
                    }
                }
            } else {
                let (seq_next, ack_next) = {
                    let conn = &self.tcp_slots[idx].conn;
                    (conn.seq_next, conn.ack_next)
                };
                if let Err(error) =
                    self.tcp_send_segment_from_slot(idx, seq_next, ack_next, 0x10, &[])
                {
                    self.tcp_slots[idx].receive_window.ack_pending = true;
                    serial_println!("[NET][tcp] duplicate payload ack tx err={:?}", error);
                }
            }
        }
        let ready_fin = !self.tcp_slots[idx].conn.fin_recv
            && self.tcp_slots[idx].receive_order.fin() == Some(self.tcp_slots[idx].conn.ack_next);
        if ready_fin || flags & 0x01 != 0 {
            if ready_fin {
                let (seq_next, ack_next, phase) = {
                    let conn = &mut self.tcp_slots[idx].conn;
                    conn.ack_next = conn.ack_next.wrapping_add(1);
                    conn.fin_recv = true;
                    conn.fin_recv_seq = conn.ack_next;
                    (conn.seq_next, conn.ack_next, conn.phase)
                };
                if let Err(error) =
                    self.tcp_send_segment_from_slot(idx, seq_next, ack_next, 0x10, &[])
                {
                    self.tcp_slots[idx].receive_window.ack_pending = true;
                    serial_println!("[NET][tcp] fin ack tx err={:?}", error);
                }
                if let Some(stream) = &mut self.tcp_slots[idx].receive_stream {
                    stream.finish();
                }
                match phase {
                    TcpPhase::Established => {
                        self.tcp_slots[idx].conn.phase = TcpPhase::CloseWait;
                    }
                    TcpPhase::FinWait1 => {
                        self.tcp_slots[idx].conn.phase = TcpPhase::Closing;
                    }
                    TcpPhase::FinWait2 => {
                        serial_println!("[NET][tcp] close ok");
                        self.tcp_slots[idx].conn.phase = TcpPhase::Closed;
                    }
                    TcpPhase::Closing => {
                        if !self.tcp_slots[idx].conn.fin_sent {
                            self.tcp_slots[idx].conn.phase = TcpPhase::Closed;
                        }
                    }
                    _ => {}
                }
                if tcp_conn_v1_recv_ready_after_drain(&self.tcp_slots[idx].conn) {
                    ingress_ready = tcp_v1_recv_readiness(
                        self.tcp_slots[idx].owner,
                        self.tcp_slots[idx].sock_id,
                    );
                }
            } else {
                let (seq_next, ack_next) = {
                    let conn = &self.tcp_slots[idx].conn;
                    (conn.seq_next, conn.ack_next)
                };
                if let Err(error) =
                    self.tcp_send_segment_from_slot(idx, seq_next, ack_next, 0x10, &[])
                {
                    serial_println!("[NET][tcp] noncontiguous fin ack tx err={:?}", error);
                }
            }
        }
        let ingress_ready = ingress_ready.filter(|_| {
            self.tcp_slots[idx].release.is_none() && self.tcp_slots[idx].receive_stream.is_none()
        });
        if let Some(ready) = &ingress_ready
            && let Some(ipc) = self.sock_ipc_v1.get_mut(ready.slot_index)
        {
            let _ = ipc.publish_tcp_readable(ready.sock_id, true);
        }
        ingress_ready
    }
}

#[cfg(test)]
mod tests {
    #[test]
    fn an_icmpv6_unreachable_names_the_quoted_syn() {
        let source = Ipv6Addr([
            0xfe, 0xc0, 0, 0, 0, 0, 0, 0, 0x50, 0x54, 0, 0xff, 0xfe, 0x12, 0x34, 0x56,
        ]);
        let remote = Ipv6Addr([
            0x26, 0x07, 0x6b, 0xc0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
        ]);
        // What QEMU's user network answered the SYN in guest run F2.
        let mut icmp = std::vec![1u8, 3, 0, 0, 0, 0, 0, 0];
        let mut sent = std::vec![0u8; 40];
        sent[0] = 0x60;
        sent[6] = 6;
        sent[8..24].copy_from_slice(&source.0);
        sent[24..40].copy_from_slice(&remote.0);
        sent.extend_from_slice(&54078u16.to_be_bytes());
        sent.extend_from_slice(&443u16.to_be_bytes());
        sent.extend_from_slice(&[0; 16]);
        icmp.extend_from_slice(&sent);
        let quoted = Icmp6UnreachableTcp::parse(&icmp).expect("a TCP packet");
        assert_eq!(
            quoted,
            Icmp6UnreachableTcp {
                source,
                remote,
                local_port: 54078,
                remote_port: 443,
                errno: crate::proto::tcp::EHOSTUNREACH,
            }
        );
        // Not a destination-unreachable, not TCP, or cut short: nothing.
        let mut other = icmp.clone();
        other[0] = 135;
        assert_eq!(Icmp6UnreachableTcp::parse(&other), None);
        let mut udp = icmp.clone();
        udp[8 + 6] = 17;
        assert_eq!(Icmp6UnreachableTcp::parse(&udp), None);
        assert_eq!(Icmp6UnreachableTcp::parse(&icmp[..8 + 41]), None);
    }

    #[test]
    fn an_unreachable_v6_syn_fails_its_open_with_the_codes_errno() {
        let remote = Ipv6Addr([
            0x26, 0x07, 0x6b, 0xc0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
        ]);
        let mut slot = TcpSlot::new();
        slot.in_use = true;
        slot.owner = TcpOwner::V1(2);
        slot.sock_id = 7;
        slot.open_req_id = Some(21);
        slot.open_trace_id = 34;
        slot.is_v6 = true;
        slot.remote_ip6 = remote;
        slot.conn.remote_port = 443;
        slot.conn.local_port = 54078;
        slot.conn.phase = TcpPhase::SynSent;
        // Another connection is not touched.
        assert!(!slot.fail_unreachable_v6(remote, 443, 1, crate::proto::tcp::EHOSTUNREACH));
        assert!(!slot.fail_unreachable_v6(Ipv6Addr::UNSPECIFIED, 443, 54078, 1));
        assert_eq!(slot.conn.phase, TcpPhase::SynSent);
        assert!(slot.fail_unreachable_v6(remote, 443, 54078, crate::proto::tcp::EHOSTUNREACH));
        assert_eq!(slot.conn.phase, TcpPhase::Closed);
        assert_eq!(
            tcp_v1_open_completion_from_slot(5, &slot).map(|c| c.errno),
            Some(-i32::from(crate::proto::tcp::EHOSTUNREACH))
        );
        // An established connection is not failed by a late message.
        slot.conn.phase = TcpPhase::Established;
        assert!(!slot.fail_unreachable_v6(remote, 443, 54078, 1));
    }

    #[test]
    fn unreachable_codes_take_linuxs_connect_errnos() {
        use crate::proto::tcp::unreachable_errno;
        assert_eq!(unreachable_errno(0), crate::proto::tcp::ENETUNREACH);
        assert_eq!(unreachable_errno(1), abi::errno::EACCES as u16);
        assert_eq!(unreachable_errno(3), crate::proto::tcp::EHOSTUNREACH);
        assert_eq!(unreachable_errno(4), abi::errno::ECONNREFUSED as u16);
        assert_eq!(unreachable_errno(9), crate::proto::tcp::EHOSTUNREACH);
    }

    use super::*;
    #[test]
    fn outgoing_ports_do_not_alias_same_tick_or_recently_closed_connections() {
        let mut next = None;
        let first = allocate_tcp_source_port(&mut next, &[], 123);
        let simultaneous = allocate_tcp_source_port(&mut next, &[], 123);
        let later = allocate_tcp_source_port(&mut next, &[], 123 + 4096);
        assert_ne!(simultaneous, first);
        assert_ne!(later, first);
        // Across wrap, skip a port still held by a closing connection.
        let mut held = TcpSlot::new();
        held.in_use = true;
        held.conn.local_port = TCP_DYNAMIC_PORT_FIRST;
        let mut next = Some(u16::MAX);
        assert_eq!(
            allocate_tcp_source_port(&mut next, core::slice::from_ref(&held), 9),
            u16::MAX
        );
        assert_eq!(
            allocate_tcp_source_port(&mut next, &[held], 10),
            TCP_DYNAMIC_PORT_FIRST + 1
        );
    }

    #[test]
    fn an_unpublished_initial_syn_retries_only_for_temporary_backpressure() {
        let mut slot = TcpSlot::new();
        slot.in_use = true;
        slot.conn.phase = TcpPhase::SynSent;
        for now in [5000, 5001] {
            slot.finish_initial_syn(now, Err(TxPublicationErrorV1::Rejected(Error::WouldBlock)));
            assert_eq!(slot.conn.phase, TcpPhase::SynSent);
            assert_eq!(slot.conn.last_tx_ticks, 0);
            assert_eq!(slot.conn.retries, 0);
            assert_eq!(slot.next_protocol_deadline(now), Some(now + 1));
        }
        assert!(!slot.initial_syn_expired(5001));
        assert!(slot.initial_syn_expired(5000 + (u64::from(TCP_MAX_RETRIES) + 1) * SCHED_HZ));
        let receipt = TxPublicationReceiptV1 {
            publication: QueuePublicationIdentityV1 {
                queue_index: 1,
                descriptor_id: 0,
                device_generation: 7,
                queue_epoch: 0,
                avail_sequence: 3,
            },
        };
        slot.finish_initial_syn(5002, Ok(receipt));
        assert_eq!(slot.initial_syn_deferred_since, None);
        assert_eq!(slot.conn.last_tx_ticks, 5002);
        assert_eq!(slot.conn.retries, 0);
        assert_eq!(slot.next_protocol_deadline(5002), Some(5002 + SCHED_HZ));

        slot.finish_initial_syn(
            5010,
            Err(TxPublicationErrorV1::Rejected(Error::PermissionDenied)),
        );
        assert_eq!(slot.conn.phase, TcpPhase::Closed);
        assert_eq!(slot.initial_syn_deferred_since, None);
    }

    #[test]
    fn sleeping_established_flow_arms_only_actual_protocol_timers() {
        let mut slot = TcpSlot::new();
        slot.in_use = true;
        slot.conn.phase = TcpPhase::Established;
        assert_eq!(slot.next_protocol_deadline(900), None);
        slot.receive_window.saw_data = true;
        assert!(slot.receive_window.defer_data_ack(901, true));
        assert_eq!(
            slot.next_protocol_deadline(902),
            Some(901 + SCHED_HZ.div_ceil(250))
        );
        slot.receive_window = ReceiveWindow::default();
        slot.conn.phase = TcpPhase::FinWait2;
        slot.release = Some(ReleasedTcp {
            since: 20,
            last_fin_attempt: 24,
            max_age: 90 * SCHED_HZ,
            abortive: false,
        });
        assert_eq!(slot.next_protocol_deadline(1000), Some(20 + 90 * SCHED_HZ));
    }

    #[test]
    fn reordered_payload_waits_for_the_gap_and_preserves_first_arrival_across_wrap() {
        let mut slot = TcpSlot::new();
        slot.recv_buf.resize(32, 0);
        slot.recv_head = 29;
        let base = u32::MAX - 4;
        slot.conn.ack_next = base;
        slot.receive_window.published(base, 12);
        assert_eq!(
            tcp_receive_payload(&mut slot, base.wrapping_add(6), b"ghi").0,
            0
        );
        assert_eq!(
            tcp_receive_payload(&mut slot, base.wrapping_add(9), b"jklTRIM").0,
            0
        );
        assert_eq!(
            tcp_receive_payload(&mut slot, base.wrapping_add(7), b"??").0,
            0
        );
        assert_eq!(
            tcp_receive_payload(&mut slot, base.wrapping_add(3), b"defXYZ").0,
            0
        );
        let mut out = [0; 32];
        assert_eq!(tcp_drain_recv_buffer(&mut slot, &mut out), 0);
        assert_eq!(slot.conn.ack_next, base);
        assert_eq!(tcp_receive_payload(&mut slot, base, b"abc").0, 12);
        assert_eq!(slot.conn.ack_next, base.wrapping_add(12));
        assert_eq!(tcp_receive_payload(&mut slot, base, b"abcdef").0, 0);
        assert_eq!(tcp_drain_recv_buffer(&mut slot, &mut out), 12);
        assert_eq!(&out[..12], b"abcdefghijkl");
    }
    #[test]
    fn fin_after_a_gap_is_retained_and_no_payload_beyond_fin_is_exposed() {
        let mut slot = TcpSlot::new();
        slot.recv_buf.resize(32, 0);
        slot.conn.ack_next = 100;
        assert_eq!(tcp_receive_payload(&mut slot, 105, b"fgAFTER").0, 0);
        slot.receive_order.observe_fin(100, 150, 32);
        assert_eq!(slot.receive_order.fin(), None);
        slot.receive_order.observe_fin(100, 107, 32);
        assert_eq!(tcp_receive_payload(&mut slot, 107, b"beyond").0, 0);
        assert_eq!(tcp_receive_payload(&mut slot, 100, b"abcde").0, 7);
        assert_eq!(slot.receive_order.fin(), Some(slot.conn.ack_next));
        let mut out = [0; 16];
        assert_eq!(tcp_drain_recv_buffer(&mut slot, &mut out), 7);
        assert_eq!(&out[..7], b"abcdefg");
    }
    #[test]
    fn released_reader_reopens_a_zero_window_and_consumes_the_peer_fin() {
        let mut slot = TcpSlot::new();
        slot.conn.phase = TcpPhase::FinWait2;
        slot.conn.ack_next = u32::MAX - 1;
        slot.recv_buf = b"held".to_vec();
        slot.conn.recv_len = 4;
        let start = slot.conn.ack_next;
        slot.receive_window.published(start, 0);
        assert_eq!(tcp_receive_limit(&slot), 0);
        slot.release_reader(20, 60 * SCHED_HZ, false);
        let free = VirtioNet::tcp_local_window(&slot);
        let offered =
            slot.receive_window
                .offer(start, free, stream_rx::CAPACITY, receive_mss(false), 65535);
        assert!(slot.window_update_due(offered));
        slot.receive_window.published(start, offered);
        let fin = start.wrapping_add(3);
        slot.receive_order
            .observe_fin(start, fin, tcp_receive_limit(&slot));
        assert_eq!(tcp_receive_payload(&mut slot, start, b"end").0, 3);
        assert_eq!(slot.conn.ack_next, fin);
        assert_eq!(slot.receive_order.fin(), Some(slot.conn.ack_next));
        assert_eq!(slot.recv_buf, b"held"); // no publication after the final close
    }

    #[test]
    fn receiver_waits_for_the_next_encodable_window_update_across_sequence_wrap() {
        let mut w = ReceiveWindow::default();
        let ack = u32::MAX - 40;
        assert_eq!(w.next_credit(ack, 65_536, 1440, false), None);
        w.published(ack, 735);
        assert_eq!(w.next_credit(ack, 65_536, 1440, false), Some(2175));
        w.published(ack, 0);
        assert_eq!(w.next_credit(ack, 65_536, 1440, false), Some(1));
        assert_eq!(w.next_credit(ack, 65_536, 1440, true), Some(32));
        w.published(ack, 65_535);
        assert_eq!(w.next_credit(ack, 65_536, 1440, false), None);
    }

    #[test]
    fn read_shutdown_acknowledges_new_bytes_without_touching_the_published_prefix() {
        let mut slot = TcpSlot::new();
        slot.recv_buf = b"keep".to_vec();
        slot.conn.recv_len = 4;
        slot.conn.ack_next = u32::MAX - 1;
        slot.read_shutdown = true;
        let next = slot.conn.ack_next;
        assert_eq!(
            tcp_buffer_in_order_payload(&mut slot, next, b"discard").0,
            7
        );
        assert_eq!(slot.conn.ack_next, 5);
        assert_eq!(slot.conn.recv_len, 4);
        assert_eq!(slot.recv_buf, b"keep");
        assert_eq!(
            VirtioNet::tcp_local_window(&slot),
            stream_rx::CAPACITY as u32
        );
    }

    #[test]
    fn paired_ack_is_bounded_and_only_a_submitted_ack_clears_the_deadline() {
        let mut w = ReceiveWindow::default();
        let delay = SCHED_HZ.div_ceil(250).max(1);
        assert!(!w.defer_data_ack(1, true));
        w.published(1441, 65535);
        assert!(w.defer_data_ack(2, true));
        assert!(!w.delayed_due(1));
        assert!(!w.defer_data_ack(3, true));
        w.ack_pending = true;
        assert!(w.delayed_due(2 + delay));
        assert!(!w.defer_data_ack(2 + delay + 1, true));
        w.published(4321, 61000);
        assert!(!w.delayed_due(2 + 2 * delay));
        assert!(w.defer_data_ack(20, true));
        assert!(!w.defer_data_ack(21, false));
        w.published(5762, 59000);
        assert!(!w.delayed_due(21 + delay));
    }

    #[test]
    fn a_receive_or_send_in_this_poll_does_not_age_into_a_timeout() {
        let poll_start = 10_000;
        let published = poll_start + 1;
        for _ in 0..32 {
            assert!(tcp_elapsed(poll_start, published) < SCHED_HZ);
            assert!(tcp_elapsed(published, published) < SCHED_HZ);
        }
        assert_eq!(tcp_elapsed(published + SCHED_HZ, published), SCHED_HZ);
        assert_eq!(tcp_elapsed(2, u64::MAX - 2), 5);
        let mut slot = TcpSlot::new();
        slot.conn.phase = TcpPhase::SynSent;
        slot.pending_syn_ack = Some(SynAck {
            peer_shift: None,
            seq: 100,
            ack: 201,
            window: 1440,
            received: published,
            mss: 536,
        });
        assert!(tcp_elapsed(poll_start, slot.pending_syn_ack.unwrap().received) < 6 * SCHED_HZ);
        slot.finish_syn_ack(true, published);
        assert_eq!(slot.conn.phase, TcpPhase::Established);
    }

    #[test]
    fn queue_pressure_retains_both_sequence_numbers_until_handshake_publication() {
        let mut slot = TcpSlot::new();
        slot.conn.phase = TcpPhase::SynSent;
        slot.conn.seq_next = 52100;
        let received = SynAck {
            peer_shift: None,
            seq: 7936001,
            ack: 52101,
            window: 65535,
            received: 40,
            mss: 536,
        };
        slot.pending_syn_ack = Some(received);
        // The device rejects the first publication. No successful publish
        // path ran, so the initial send sequence remains live for SYN retries.
        slot.receive_window.ack_pending = true;
        for _ in 0..2 {
            slot.finish_syn_ack(false, 41);
            let ack = slot.pending_syn_ack.unwrap();
            assert_eq!(ack.outgoing(), (52101, 7936002));
            assert_eq!(
                (slot.conn.phase, slot.conn.seq_next),
                (TcpPhase::SynSent, 52100)
            );
            assert!(!slot.window_update_due(0));
        }
        slot.finish_syn_ack(true, 42);
        assert!(slot.pending_syn_ack.is_none());
        assert_eq!(slot.conn.phase, TcpPhase::Established);
        assert_eq!((slot.conn.seq_next, slot.conn.ack_next), (52101, 7936002));
        assert_eq!(
            SynAck {
                peer_shift: None,
                seq: u32::MAX,
                ack: 0,
                ..received
            }
            .outgoing(),
            (0, 0)
        );
    }

    #[test]
    fn receive_window_coalesces_bytes_reopens_from_zero_and_retries_failed_ack() {
        let mut w = ReceiveWindow::default();
        let start = u32::MAX - 100;
        w.published(start, 4000);
        let ack = start.wrapping_add(2000);
        assert_eq!(w.offer(ack, 2960, 65536, 1460, 65535), 2000);
        assert!(!w.update_due(ack, 2000));
        assert_eq!(w.offer(ack, 3460, 65536, 1460, 65535), 3460);
        assert_eq!(w.offer(ack, 3024, 2048, 1460, 65535), 3024);
        w.published(ack, 0);
        assert!(!w.update_due(ack, 0));
        assert_eq!(w.offer(ack, 1, 65536, 1460, 65535), 1);
        assert!(w.update_due(ack, 1));
        // No publication happened in the failed round.
        assert!(w.update_due(ack, 1));
        w.ack_pending = true;
        assert!(w.update_due(ack, 0));
        w.published(ack, 1);
        assert!(!w.update_due(ack, 1));
        let full = ack.wrapping_add(1);
        assert_eq!(w.offer(full, 0, 65536, 1460, 65535), 0);
        assert_eq!(w.offer(full, 1, 65536, 1460, 65535), 1);
        // A megabyte of room behind a 16-bit field: one unacknowledged
        // segment is not a window update, two segments or a reopening are.
        let mut w = ReceiveWindow::default();
        w.published(start, 65535);
        let one = start.wrapping_add(1460);
        assert_eq!(w.offer(one, 1 << 20, 1 << 20, 1460, 65535), 65535 - 1460);
        assert!(!w.update_due(one, 65535 - 1460));
        let two = start.wrapping_add(2 * 1460);
        assert_eq!(w.offer(two, 1 << 20, 1 << 20, 1460, 65535), 65535);
        assert!(w.update_due(two, 65535));
        w.published(two, 20_000);
        assert_eq!(w.offer(two, 1 << 20, 1 << 20, 1460, 65535), 65535);
        // With scaling the same room is real credit and is offered whole.
        assert_eq!(w.offer(two, 1 << 20, 1 << 20, 1460, 65535 << 5), 1 << 20);
    }

    #[test]
    fn detached_tcp_retries_only_unpublished_fin_and_retires_by_deadline() {
        use TcpReleaseProgress::*;
        let start = u64::MAX - 2 * SCHED_HZ;
        let mut release = ReleasedTcp {
            max_age: 60 * SCHED_HZ,
            abortive: false,
            since: start,
            last_fin_attempt: start,
        };
        assert_eq!(release.advance(start, TcpPhase::Established, false), Wait);
        let retry = start.wrapping_add(SCHED_HZ);
        assert_eq!(release.advance(retry, TcpPhase::CloseWait, false), RetryFin);
        assert_eq!(release.advance(retry, TcpPhase::CloseWait, false), Wait);
        assert_eq!(release.advance(retry, TcpPhase::FinWait2, false), Wait);
        let expire = start.wrapping_add(60 * SCHED_HZ);
        assert_eq!(release.advance(expire, TcpPhase::FinWait2, false), Retire);
        assert_eq!(release.advance(retry, TcpPhase::Closed, true), Wait);
        assert_eq!(release.advance(retry, TcpPhase::Closed, false), Retire);
    }

    #[test]
    fn detached_tcp_completes_its_pending_read_before_retirement() {
        let mut slot = slot_with_window();
        slot.conn.phase = TcpPhase::Established;
        slot.release = Some(ReleasedTcp {
            max_age: 60 * SCHED_HZ,
            abortive: false,
            since: 0,
            last_fin_attempt: 0,
        });
        slot.recv_wait_req_id = Some(71);
        slot.recv_wait_trace_id = 13;
        let response = tcp_slot_recv_wait_completion(&mut slot).unwrap();
        assert_eq!(
            (response.req_id, response.trace_id, response.errno),
            (71, 13, -(abi::errno::ENOTCONN as i32))
        );
        assert!(slot.recv_wait_req_id.is_none());
        assert!(tcp_slot_recv_wait_completion(&mut slot).is_none());
    }

    fn assert_peek(slot: &TcpSlot, expected: &[u8]) {
        let mut out = alloc::vec![0; expected.len()];
        assert_eq!(tcp_peek_prefix(slot, &mut out), expected.len());
        assert_eq!(out, expected);
    }

    #[test]
    fn wrapped_stream_grows_on_read_without_reordering_or_consuming_peek() {
        let mut slot = slot_with_window();
        let cap = slot.recv_buf.len();
        slot.recv_head = cap - 5;
        let data: alloc::vec::Vec<_> = (0..cap).map(|i| (i % 251) as u8).collect();
        assert_eq!(tcp_buffer_in_order_payload(&mut slot, 0, &data).0, cap);
        assert_eq!(VirtioNet::tcp_local_window(&slot), 0);
        assert_peek(&slot, &data);
        let mut out = [0; 8];
        assert_eq!(tcp_drain_recv_buffer(&mut slot, &mut out), 8);
        assert_eq!(out, data[..8]);
        assert_peek(&slot, &data[8..]);
        assert_eq!(slot.recv_buf.len(), cap * 2);
        assert_eq!(VirtioNet::tcp_local_window(&slot) as usize, cap + 8);
        assert_eq!(slot.conn.ack_next as usize, cap);
        let more = alloc::vec![37; cap + 8];
        assert_eq!(
            tcp_buffer_in_order_payload(&mut slot, cap as u32, &more).0,
            cap + 8
        );
        assert_eq!(tcp_drain_recv_buffer(&mut slot, &mut out), 8);
        assert_eq!(slot.recv_buf.len(), u16::MAX as usize);
        assert_peek(&slot, &[&data[16..], &more[..]].concat());
    }

    #[test]
    fn small_read_and_failed_growth_keep_the_allocated_window_usable() {
        let mut slot = slot_with_window();
        let cap = slot.recv_buf.len();
        assert_eq!(tcp_buffer_in_order_payload(&mut slot, 0, b"small").0, 5);
        let mut out = [0; 3];
        assert_eq!(tcp_drain_recv_buffer(&mut slot, &mut out), 3);
        assert_eq!(slot.recv_buf.len(), cap);
        slot.recv_growth_failed = true;
        let fill = alloc::vec![17; cap - 2];
        assert_eq!(tcp_buffer_in_order_payload(&mut slot, 5, &fill).0, cap - 2);
        assert_eq!(tcp_drain_recv_buffer(&mut slot, &mut out), 3);
        assert_eq!(out, [b'l', b'l', 17]);
        assert_eq!(slot.recv_buf.len(), cap);
        assert_eq!(VirtioNet::tcp_local_window(&slot), 3);
        assert_peek(&slot, &fill[1..]);
    }

    const SEGMENT: usize = 1460;

    fn pattern(from: usize, len: usize) -> alloc::vec::Vec<u8> {
        (from..from + len).map(|i| (i % 251) as u8).collect()
    }

    /// An established socket on a shared 64 KiB ring, after a SYN-ACK that
    /// did or did not carry the window scale option. It stands for a bulk
    /// flow: the bytes that make a connection eligible for the large ring
    /// are taken as already carried. `fresh_stream_slot` starts at zero.
    fn stream_slot(grows: bool, options: &[u8]) -> (TcpSlot, stream_rx::host::Spare) {
        let (mut slot, spare) = fresh_stream_slot(grows, options);
        slot.received_in_order = BULK_FLOW_BYTES;
        (slot, spare)
    }

    fn fresh_stream_slot(grows: bool, options: &[u8]) -> (TcpSlot, stream_rx::host::Spare) {
        let (stream, spare) = stream_rx::host::stream(grows);
        let mut slot = TcpSlot::new();
        slot.in_use = true;
        slot.conn.phase = TcpPhase::SynSent;
        slot.conn.seq_next = 500;
        slot.receive_stream = Some(stream);
        slot.pending_syn_ack = Some(SynAck {
            peer_shift: send_window::peer_shift(options),
            seq: u32::MAX - 20_000,
            ack: 501,
            window: 65535,
            received: 1,
            mss: SEGMENT,
        });
        (slot, spare)
    }

    /// The bookkeeping of one ACK that the device accepted.
    fn acknowledge(slot: &mut TcpSlot) -> (u16, u32) {
        let next = slot.conn.ack_next;
        let (wire, bytes) = slot.advertisement(next, 0x10);
        slot.receive_window.published(next, bytes);
        (wire, bytes)
    }

    fn deliver(slot: &mut TcpSlot, base: u32, at: usize, len: usize) -> usize {
        tcp_receive_payload(slot, base.wrapping_add(at as u32), &pattern(at, len)).0
    }

    fn drain(reader: &mut abi::net::stream::Consumer<'_>, from: usize, len: usize) {
        let mut out = alloc::vec![0; len];
        assert_eq!(reader.read(&mut out, false).unwrap().bytes, len);
        assert!(
            out == pattern(from, len),
            "bytes {from}..{} differ",
            from + len
        );
    }

    #[test]
    fn window_scale_is_used_only_when_the_syn_ack_carried_it() {
        const MAX: usize = abi::net::stream::MAX_BYTES;
        for (options, scaled) in [
            (&[2, 4, 5, 180][..], false),
            (&[2, 4, 5, 180, 1, 3, 3, 7][..], true),
        ] {
            let (mut slot, _) = stream_slot(true, options);
            // Both the SYN and its retransmissions describe the window unscaled.
            assert_eq!(slot.advertisement(0, 0x02), (65535, 65535));
            let third = slot.advertisement(slot.pending_syn_ack.unwrap().outgoing().1, 0x10);
            assert_eq!(
                third,
                if scaled {
                    (2048, 65536)
                } else {
                    (65535, 65535)
                }
            );
            slot.finish_syn_ack(true, 2);
            assert_eq!(slot.conn.peer_shift.is_some(), scaled);
            let base = slot.conn.ack_next;
            acknowledge(&mut slot);
            let mut sent = 0;
            while slot.receive_capacity() != MAX || sent % (2 * SEGMENT) != 0 {
                assert_eq!(deliver(&mut slot, base, sent, SEGMENT), SEGMENT);
                sent += SEGMENT;
                // Like the delayed ACK: one answer for a pair of segments.
                if sent % (2 * SEGMENT) == 0 {
                    acknowledge(&mut slot);
                }
            }
            let free = MAX - sent;
            let (wire, bytes) = acknowledge(&mut slot);
            if scaled {
                let shift = crate::proto::tcp::LOCAL_WINDOW_SHIFT;
                assert_eq!(bytes, u32::from(wire) << shift);
                assert!(bytes as usize <= free && free - (bytes as usize) < 1 << shift);
                assert!(bytes > 900 * 1024);
            } else {
                // The 16-bit field is the whole window: it stays fully open.
                assert_eq!((wire, bytes), (65535, 65535));
            }
            assert_eq!(tcp_receive_limit(&slot), bytes as usize);
        }
    }

    #[test]
    fn a_lagging_reader_gets_a_megabyte_ring_that_closes_only_when_full() {
        const MAX: usize = abi::net::stream::MAX_BYTES;
        let (mut slot, spare) = stream_slot(true, &[2, 4, 5, 180]);
        slot.finish_syn_ack(true, 2);
        // This sequence range wraps while the ring is still filling.
        let base = slot.conn.ack_next;
        assert_eq!(acknowledge(&mut slot), (65535, 65535));
        let (mut sent, mut lowest) = (0, u32::MAX);
        // A 680 KiB response arrives while the application reads nothing.
        while sent < 680 * 1024 {
            for _ in 0..2 {
                assert_eq!(deliver(&mut slot, base, sent, SEGMENT), SEGMENT);
                sent += SEGMENT;
            }
            lowest = lowest.min(acknowledge(&mut slot).1);
        }
        assert_eq!(slot.receive_capacity(), MAX);
        // Growth starts with a quarter of the small ring unread, long before
        // the advertised credit could run out.
        assert!(lowest as usize >= stream_rx::CAPACITY * 3 / 4 - 2 * SEGMENT);
        assert_eq!(acknowledge(&mut slot), (65535, 65535));
        // In unscaled units a full window cannot be extended by a window update.
        let w = &slot.receive_window;
        assert_eq!(w.next_credit(slot.conn.ack_next, MAX, 1460, false), None);
        loop {
            let n = deliver(&mut slot, base, sent, SEGMENT);
            sent += n;
            acknowledge(&mut slot);
            if n == 0 {
                break;
            }
        }
        // The ring is the limit: the window closes and nothing more is taken.
        assert_eq!(sent, MAX);
        assert_eq!(slot.conn.ack_next, base.wrapping_add(MAX as u32));
        assert_eq!(acknowledge(&mut slot), (0, 0));
        assert_eq!(deliver(&mut slot, base, sent, SEGMENT), 0);
        assert_eq!(deliver(&mut slot, base, sent, 1), 0);
        assert_eq!(slot.receive_capacity(), MAX);
        let next = slot.conn.ack_next;
        assert_eq!(
            slot.receive_window.next_credit(next, MAX, 1460, false),
            Some(1)
        );
        // One TLS-record-sized read reopens exactly that much, at once.
        let mut reader = spare.reader(MAX);
        drain(&mut reader, 0, 17 * 1024);
        let offered = slot.advertisement(next, 0x10).1;
        assert_eq!(offered, 17 * 1024);
        assert!(slot.window_update_due(offered));
        acknowledge(&mut slot);
        assert!(!slot.window_update_due(slot.advertisement(next, 0x10).1));
        assert_eq!(
            slot.receive_window.next_credit(next, MAX, 1460, false),
            Some(17 * 1024 + 1460)
        );
        assert_eq!(deliver(&mut slot, base, sent, 17 * 1024 + 1), 17 * 1024);
        drain(&mut reader, 17 * 1024, MAX);
        assert_eq!(acknowledge(&mut slot), (65535, 65535));
    }

    #[test]
    fn only_a_connection_that_has_carried_the_large_ring_once_moves_to_it() {
        const MAX: usize = abi::net::stream::MAX_BYTES;
        // More than a quarter of the small ring left unread, the lag that
        // makes a bulk flow grow, and still within the small ring.
        const BURST: usize = 32 * SEGMENT;
        let (mut slot, spare) = fresh_stream_slot(true, &[2, 4, 5, 180]);
        slot.finish_syn_ack(true, 2);
        let base = slot.conn.ack_next;
        acknowledge(&mut slot);
        let (mut sent, mut read) = (0, 0);
        // A page load: responses arrive in bursts the reader picks up late.
        // Nothing below the threshold is worth mapping a megabyte for.
        while sent + BURST < BULK_FLOW_BYTES {
            for _ in 0..BURST / SEGMENT {
                assert_eq!(deliver(&mut slot, base, sent, SEGMENT), SEGMENT);
                sent += SEGMENT;
            }
            acknowledge(&mut slot);
            assert_eq!(slot.receive_capacity(), stream_rx::CAPACITY);
            drain(&mut spare.reader(stream_rx::CAPACITY), read, sent - read);
            read = sent;
            // The read reopens the window the burst had used.
            assert_eq!(acknowledge(&mut slot), (65535, 65535));
        }
        assert!(slot.received_in_order < BULK_FLOW_BYTES);
        assert_eq!(slot.received_in_order, sent);
        // The same lag on the burst that crosses the threshold grows the ring.
        for _ in 0..BURST / SEGMENT {
            assert_eq!(deliver(&mut slot, base, sent, SEGMENT), SEGMENT);
            sent += SEGMENT;
        }
        assert!(slot.received_in_order >= BULK_FLOW_BYTES);
        assert_eq!(slot.receive_capacity(), MAX);
        // Every byte queued before and after the move reaches the reader once.
        drain(&mut spare.reader(MAX), read, sent - read);
        assert_eq!(slot.conn.ack_next, base.wrapping_add(sent as u32));
    }

    #[test]
    fn lost_and_reordered_segments_stay_hidden_before_and_after_growth() {
        const MAX: usize = abi::net::stream::MAX_BYTES;
        let (mut slot, spare) = stream_slot(true, &[2, 4, 5, 180]);
        slot.finish_syn_ack(true, 2);
        let base = slot.conn.ack_next;
        acknowledge(&mut slot);
        let at = |n: usize| n * SEGMENT;
        let next = |slot: &TcpSlot| slot.conn.ack_next.wrapping_sub(base) as usize;
        for n in 0..9 {
            assert_eq!(deliver(&mut slot, base, at(n), SEGMENT), SEGMENT);
            acknowledge(&mut slot);
        }
        // Segments 9 and 12 are lost. Later ones wait; every answer repeats the same ACK.
        let held = acknowledge(&mut slot);
        for n in [11, 10, 14, 13] {
            assert_eq!(deliver(&mut slot, base, at(n), SEGMENT), 0);
            assert_eq!(next(&slot), at(9));
            assert_eq!(acknowledge(&mut slot), held);
        }
        assert_eq!(
            spare.reader(stream_rx::CAPACITY).readable().unwrap().0,
            at(9)
        );
        // A segment at the advertised edge is refused, not stored.
        assert_eq!(
            deliver(&mut slot, base, at(9) + held.1 as usize, SEGMENT),
            0
        );
        // The first retransmission releases three segments. A quarter of the
        // ring is now unread, but bytes staged behind the second hole pin it.
        assert_eq!(deliver(&mut slot, base, at(9), SEGMENT), 3 * SEGMENT);
        assert_eq!(deliver(&mut slot, base, at(10), SEGMENT), 0);
        assert_eq!(deliver(&mut slot, base, at(15), SEGMENT), 0);
        assert_eq!(slot.receive_capacity(), stream_rx::CAPACITY);
        assert_eq!(deliver(&mut slot, base, at(12), SEGMENT), 4 * SEGMENT);
        assert_eq!(slot.receive_capacity(), stream_rx::CAPACITY);
        // With no hole left, the next arrival moves the socket to the large ring.
        assert_eq!(deliver(&mut slot, base, at(16), SEGMENT), SEGMENT);
        assert_eq!(slot.receive_capacity(), MAX);
        assert_eq!(acknowledge(&mut slot), (65535, 65535));
        // Segment 17 is lost in the large ring. Forty later segments fit the window.
        for n in (18..58).rev() {
            assert_eq!(deliver(&mut slot, base, at(n), SEGMENT), 0);
        }
        let edge = at(17) + 65535;
        assert_eq!(deliver(&mut slot, base, edge, SEGMENT), 0);
        assert_eq!(next(&slot), at(17));
        assert_eq!(acknowledge(&mut slot), (65535, 65535));
        // Its retransmission releases the hole and everything staged behind it.
        assert_eq!(deliver(&mut slot, base, at(17), SEGMENT), 41 * SEGMENT);
        assert_eq!(next(&slot), at(58));
        assert!(!slot.receive_order.has_gaps());
        assert_eq!(
            deliver(&mut slot, base, at(58), edge - at(58)),
            edge - at(58)
        );
        drain(&mut spare.reader(MAX), 0, edge);
    }

    #[test]
    fn a_bank_that_takes_several_ticks_to_map_delays_growth_without_losing_bytes() {
        const MAX: usize = abi::net::stream::MAX_BYTES;
        let (mut slot, spare) = stream_slot(true, &[2, 4, 5, 180]);
        stream_rx::host::slow_bank(slot.receive_stream.as_mut().unwrap(), 3);
        slot.finish_syn_ack(true, 2);
        let base = slot.conn.ack_next;
        acknowledge(&mut slot);
        let mut sent = 0;
        // Twelve unread segments make the reader lag. The thirteenth arrival
        // starts mapping; the socket keeps receiving into the small ring.
        for n in 0..15 {
            assert_eq!(deliver(&mut slot, base, sent, SEGMENT), SEGMENT);
            sent += SEGMENT;
            assert_eq!(slot.receive_capacity(), stream_rx::CAPACITY, "segment {n}");
            let (_, bytes) = acknowledge(&mut slot);
            assert_eq!(bytes as usize, stream_rx::CAPACITY - 1 - sent);
        }
        // A reader that catches up meanwhile does not cancel the started work.
        drain(&mut spare.reader(stream_rx::CAPACITY), 0, sent);
        assert_eq!(deliver(&mut slot, base, sent, SEGMENT), SEGMENT);
        assert_eq!(slot.receive_capacity(), MAX);
        drain(&mut spare.reader(MAX), sent, SEGMENT);
    }

    #[test]
    fn partially_mapped_receive_bank_finishes_without_another_packet() {
        let (mut slot, spare) = stream_slot(true, &[2, 4, 5, 180]);
        stream_rx::host::slow_bank(slot.receive_stream.as_mut().unwrap(), 2);
        slot.finish_syn_ack(true, 2);
        let base = slot.conn.ack_next;
        acknowledge(&mut slot);
        // The thirteenth segment starts mapping. No more packets or IPC arrive.
        let end = 13 * SEGMENT;
        for at in (0..end).step_by(SEGMENT) {
            assert_eq!(deliver(&mut slot, base, at, SEGMENT), SEGMENT);
            acknowledge(&mut slot);
        }
        assert_eq!(slot.receive_capacity(), stream_rx::CAPACITY);
        for now in 100..102 {
            assert_eq!(slot.next_protocol_deadline(now), Some(now + 1));
            slot.consider_receive_growth();
        }
        assert_eq!(slot.receive_capacity(), abi::net::stream::MAX_BYTES);
        assert_eq!(slot.next_protocol_deadline(102), None);
        // FIN after promotion preserves the entire readable prefix and EOF.
        slot.receive_stream.as_mut().unwrap().finish();
        let mut reader = spare.reader(abi::net::stream::MAX_BYTES);
        drain(&mut reader, 0, end);
        assert_eq!(reader.readable(), Ok((0, true)));
        assert_eq!(reader.terminal(), Some(0));
    }

    #[test]
    fn a_socket_without_a_large_bank_keeps_the_64k_ring_and_its_backpressure() {
        let (mut slot, spare) = stream_slot(false, &[2, 4, 5, 180, 1, 3, 3, 7]);
        slot.finish_syn_ack(true, 2);
        let base = slot.conn.ack_next;
        acknowledge(&mut slot);
        let mut sent = 0;
        loop {
            let n = deliver(&mut slot, base, sent, SEGMENT);
            sent += n;
            acknowledge(&mut slot);
            if n == 0 {
                break;
            }
        }
        // A scaled window counts in 32-byte units, so the last few bytes stay unoffered.
        assert!(stream_rx::CAPACITY - sent < 32);
        assert_eq!(slot.receive_capacity(), stream_rx::CAPACITY);
        assert_eq!(acknowledge(&mut slot), (0, 0));
        let mut reader = spare.reader(stream_rx::CAPACITY);
        drain(&mut reader, 0, 4096);
        assert_eq!(acknowledge(&mut slot), (128, 4096));
        // Every socket can hold one large bank and there are 32 sockets.
        assert_eq!(stream_rx::LARGE_BANK_LIMIT_BYTES, 36 << 20);
    }

    /// Stage B4-2d: a connection's TCP socket keeps its 64 KiB private ring
    /// (it never grows). A download larger than the ring, read a TLS record
    /// at a time, closes the window while the application lags and reopens
    /// it after each read; no byte beyond the ring is acknowledged (the peer
    /// sends it again), and every byte reaches the application once, in order.
    #[test]
    fn a_private_ring_takes_a_large_download_through_its_window_without_loss() {
        const TOTAL: usize = 1 << 20;
        const RECORD: usize = 17 * 1024;
        let (mut slot, _) = fresh_stream_slot(true, &[2, 4, 5, 180]);
        slot.receive_stream = Some(stream_rx::open_private().expect("a private stream"));
        slot.received_in_order = BULK_FLOW_BYTES;
        slot.finish_syn_ack(true, 2);
        let base = slot.conn.ack_next;
        acknowledge(&mut slot);
        let (mut sent, mut read, mut closed, mut refused) = (0, 0, 0, 0);
        let mut out = alloc::vec![0; RECORD];
        while read < TOTAL {
            // The peer sends until the ring takes no more.
            while sent < TOTAL {
                let len = SEGMENT.min(TOTAL - sent);
                let n = deliver(&mut slot, base, sent, len);
                sent += n;
                if n < len {
                    refused += 1;
                    break;
                }
            }
            assert_eq!(slot.conn.ack_next, base.wrapping_add(sent as u32));
            if acknowledge(&mut slot).1 == 0 {
                // Closed only with the ring (all but its unencodable tail) full.
                assert!(stream_rx::CAPACITY - (sent - read) < SEGMENT);
                closed += 1;
            }
            let stream = slot.receive_stream.as_mut().unwrap();
            let got = stream.client_read(&mut out, false).unwrap();
            assert!(
                out[..got] == pattern(read, got)[..],
                "bytes {read}.. differ"
            );
            read += got;
            assert_ne!(acknowledge(&mut slot).1, 0);
        }
        assert_eq!((sent, read), (TOTAL, TOTAL));
        assert_eq!(slot.receive_capacity(), stream_rx::CAPACITY);
        assert!(
            closed > 50 && refused > 50,
            "closed={closed} refused={refused}"
        );
    }

    fn slot_with_window() -> TcpSlot {
        let mut slot = TcpSlot::new();
        assert!(reserve_tcp_receive_window(&mut slot));
        slot
    }

    #[test]
    fn tcp_v1_ingress_ready_requires_v1_owner_payload_and_sock_id() {
        assert_eq!(
            tcp_v1_ingress_ready(TcpOwner::V1(3), 42, 8),
            Some(TcpIngressReady {
                slot_index: 3,
                sock_id: 42,
            })
        );
        assert_eq!(tcp_v1_ingress_ready(TcpOwner::V1(3), 42, 0), None);
        assert_eq!(tcp_v1_ingress_ready(TcpOwner::V1(3), 0, 8), None);
        assert_eq!(tcp_v1_ingress_ready(TcpOwner::V0, 42, 8), None);
    }

    #[test]
    fn tcp_v1_recv_readiness_allows_eof_without_payload() {
        assert_eq!(
            tcp_v1_recv_readiness(TcpOwner::V1(3), 42),
            Some(TcpIngressReady {
                slot_index: 3,
                sock_id: 42,
            })
        );
        assert_eq!(tcp_v1_recv_readiness(TcpOwner::V1(3), 0), None);
        assert_eq!(tcp_v1_recv_readiness(TcpOwner::V0, 42), None);
    }

    #[test]
    fn tcp_open_matching_includes_ipv6_destination_not_only_port() {
        let mut slot = TcpSlot::new();
        slot.in_use = true;
        slot.owner = TcpOwner::V1(1);
        slot.open_req_id = Some(9);
        slot.open_trace_id = 19;
        slot.open_dst_ip = Ipv4Addr([0; 4]);
        slot.remote_ip6 = Ipv6Addr([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        slot.open_dst_port = 443;
        slot.is_v6 = true;

        assert!(tcp_slot_matches_open_request(
            &slot,
            TcpOwner::V1(1),
            9,
            19,
            Ipv4Addr([0; 4]),
            Ipv6Addr([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]),
            443,
            true,
        ));
        assert!(!tcp_slot_matches_open_dst(
            &slot,
            TcpOwner::V1(1),
            Ipv4Addr([0; 4]),
            Ipv6Addr([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 2]),
            443,
            true,
        ));
    }

    #[test]
    fn parallel_opens_of_one_peer_keep_each_request_and_its_completed_socket() {
        let owner = TcpOwner::V1(2);
        for is_v6 in [false, true] {
            let v4 = Ipv4Addr([127, 0, 0, 1]);
            let v6 = Ipv6Addr([1; 16]);
            let mut slots: alloc::vec::Vec<_> = (1..=32)
                .map(|id| {
                    let mut slot = TcpSlot::new();
                    slot.in_use = true;
                    slot.owner = owner;
                    slot.is_v6 = is_v6;
                    slot.sock_id = id;
                    slot.open_req_id = Some(u64::from(id));
                    slot.open_trace_id = 100 + u64::from(id);
                    slot.open_dst_ip = v4;
                    slot.remote_ip6 = v6;
                    slot.open_dst_port = 443;
                    slot.conn.phase = TcpPhase::SynSent;
                    slot
                })
                .collect();
            for completed in [false, true] {
                for (idx, slot) in slots.iter().enumerate() {
                    let request = idx as u64 + 1;
                    let matched = slots
                        .iter()
                        .filter(|s| {
                            tcp_slot_matches_open_request(
                                s,
                                owner,
                                request,
                                100 + request,
                                v4,
                                v6,
                                443,
                                is_v6,
                            )
                        })
                        .map(|s| s.sock_id)
                        .collect::<alloc::vec::Vec<_>>();
                    assert_eq!(matched.as_slice(), &[slot.sock_id]);
                    assert!(!tcp_slot_matches_open_request(
                        slot, owner, request, 0, v4, v6, 443, is_v6
                    ));
                    assert!(!tcp_slot_matches_open_dst(slot, owner, v4, v6, 443, is_v6));
                    if completed {
                        assert!(tcp_v1_open_completion_from_slot(idx, slot).is_none());
                    }
                }
                for slot in &mut slots {
                    slot.conn.phase = TcpPhase::Established;
                    finish_tcp_open(slot);
                }
            }
            let mut legacy = TcpSlot::new();
            legacy.in_use = true;
            legacy.owner = TcpOwner::V0;
            legacy.is_v6 = is_v6;
            legacy.open_req_id = Some(7);
            legacy.open_dst_ip = v4;
            legacy.remote_ip6 = v6;
            legacy.open_dst_port = 443;
            assert!(tcp_slot_matches_open_dst(
                &legacy,
                TcpOwner::V0,
                v4,
                v6,
                443,
                is_v6
            ));
        }
    }

    #[test]
    fn tcp_v1_open_completion_requires_terminal_phase_and_preserves_lineage() {
        let mut slot = TcpSlot::new();
        slot.in_use = true;
        slot.owner = TcpOwner::V1(2);
        slot.sock_id = 7;
        slot.open_req_id = Some(21);
        slot.open_trace_id = 34;
        slot.is_v6 = true;
        slot.remote_ip6 = Ipv6Addr([0x20, 1, 0xdb, 0x8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1]);
        slot.open_dst_port = 443;
        slot.conn.phase = TcpPhase::SynSent;

        assert_eq!(tcp_v1_open_completion_from_slot(5, &slot), None);

        slot.conn.phase = TcpPhase::Established;
        assert_eq!(
            tcp_v1_open_completion_from_slot(5, &slot),
            Some(TcpOpenCompletion {
                tcp_slot_index: 5,
                owner_slot_index: 2,
                opcode: abi::net::NetSockOpcode::TcpOpen6 as u32,
                req_id: 21,
                trace_id: 34,
                dst_ip: Ipv4Addr([0; 4]),
                dst_ip6: Ipv6Addr([0x20, 1, 0xdb, 0x8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1,]),
                dst_port: 443,
                errno: 0,
                sock_id: 7,
            })
        );
    }

    #[test]
    fn tcp_v1_open_completion_maps_closed_error_fail_closed() {
        let mut slot = TcpSlot::new();
        slot.in_use = true;
        slot.owner = TcpOwner::V1(2);
        slot.sock_id = 7;
        slot.open_req_id = Some(21);
        slot.open_trace_id = 34;
        slot.open_dst_ip = Ipv4Addr([203, 0, 113, 7]);
        slot.open_dst_port = 443;
        slot.conn.phase = TcpPhase::Closed;
        slot.conn.last_error = Some(crate::proto::tcp::TcpError::Timeout);

        assert_eq!(
            tcp_v1_open_completion_from_slot(5, &slot),
            Some(TcpOpenCompletion {
                tcp_slot_index: 5,
                owner_slot_index: 2,
                opcode: abi::net::NetSockOpcode::TcpOpen as u32,
                req_id: 21,
                trace_id: 34,
                dst_ip: Ipv4Addr([203, 0, 113, 7]),
                dst_ip6: Ipv6Addr::UNSPECIFIED,
                dst_port: 443,
                errno: -(abi::errno::ETIMEDOUT as i32),
                sock_id: 0,
            })
        );
    }

    #[test]
    fn tcp_synsent_unresolved_route_does_not_consume_publication_retry() {
        let mut conn = TcpConn::new();
        conn.phase = TcpPhase::SynSent;
        conn.last_tx_ticks = 10;
        conn.retries = 0;

        tcp_record_retransmit_publication_v1(&mut conn, 20, None);

        assert_eq!(conn.phase, TcpPhase::SynSent);
        assert_eq!(conn.retries, 0);
        assert_eq!(conn.last_tx_ticks, 10);
        assert_eq!(conn.last_error, None);
    }

    #[test]
    fn tcp_retry_clock_advances_only_with_notify_submitted_receipt() {
        let mut conn = TcpConn::new();
        conn.phase = TcpPhase::SynSent;
        conn.last_tx_ticks = 10;
        conn.retries = 2;
        let receipt = TxPublicationReceiptV1 {
            publication: QueuePublicationIdentityV1 {
                queue_index: 1,
                descriptor_id: 0,
                device_generation: 7,
                queue_epoch: 0,
                avail_sequence: 3,
            },
        };

        tcp_record_retransmit_publication_v1(&mut conn, 20, Some(&receipt));

        assert_eq!(conn.phase, TcpPhase::SynSent);
        assert_eq!(conn.retries, 3);
        assert_eq!(conn.last_tx_ticks, 20);
        assert_eq!(conn.last_error, None);
    }

    #[test]
    fn tcp_buffers_a_server_flight_across_small_rpc_reads_and_preserves_final_eof() {
        let mut slot = slot_with_window();
        slot.conn.phase = TcpPhase::Established;
        let input: alloc::vec::Vec<_> = (0..3740).map(|i| (i % 251) as u8).collect();
        for chunk in input.chunks(1448) {
            let seq = slot.conn.ack_next;
            assert_eq!(
                tcp_buffer_in_order_payload(&mut slot, seq, chunk).0,
                chunk.len()
            );
        }
        assert_eq!(slot.conn.ack_next, 3740);
        assert!(VirtioNet::tcp_local_window(&slot) > 0);
        // A completed FIN handshake can precede the final application read.
        slot.conn.phase = TcpPhase::Closed;
        slot.conn.fin_recv = true;
        let mut result = alloc::vec::Vec::new();
        while result.len() < input.len() {
            slot.recv_wait_req_id = Some(1);
            let resp = tcp_slot_recv_wait_completion(&mut slot).unwrap();
            assert_eq!(resp.errno, 0);
            assert!(resp.payload_len > 0);
            result.extend_from_slice(&resp.payload[..resp.payload_len as usize]);
        }
        assert_eq!(result, input);
        slot.recv_wait_req_id = Some(2);
        let eof = tcp_slot_recv_wait_completion(&mut slot).unwrap();
        assert_eq!((eof.errno, eof.payload_len), (0, 0));
        assert!(tcp_conn_v1_recv_ready_after_drain(&slot.conn));
    }

    #[test]
    fn tcp_buffer_payload_ack_advances_only_copied_bytes() {
        let mut slot = slot_with_window();
        slot.conn.ack_next = 100;
        slot.conn.recv_len = slot.recv_buf.len() - 4;

        let copied = tcp_buffer_in_order_payload(&mut slot, 100, b"abcdefgh").0;

        assert_eq!(copied, 4);
        assert_eq!(slot.conn.recv_len, slot.recv_buf.len());
        assert_eq!(slot.conn.ack_next, 104);
        assert_eq!(&slot.recv_buf[slot.recv_buf.len() - 4..], b"abcd");
    }

    #[test]
    fn tcp_buffer_partial_overlap_appends_only_new_stream_bytes() {
        let mut slot = slot_with_window();
        slot.conn.ack_next = 107;
        slot.recv_buf[..7].copy_from_slice(b"already");
        slot.conn.recv_len = 7;
        let (append_seq, append_payload) =
            tcp_payload_view_at_ack(100, slot.conn.ack_next, b"already-new")
                .expect("overlap suffix");

        let copied = tcp_buffer_in_order_payload(&mut slot, append_seq, append_payload).0;

        assert_eq!(copied, 4);
        assert_eq!(slot.conn.ack_next, 111);
        assert_eq!(slot.conn.recv_len, 11);
        assert_eq!(&slot.recv_buf[..11], b"already-new");
    }

    #[test]
    fn tcp_fin_boundary_accepts_duplicate_payload_with_new_fin() {
        for base in [100u32, u32::MAX - 4] {
            let fin = tcp_fin_seq(base, 11);
            let mut order = receive_order::ReceiveOrder::default();
            order.observe_fin(base, fin, 32);
            assert_ne!(order.fin(), Some(base));
            order.observe_fin(fin, fin, 32);
            assert_eq!(order.fin(), Some(fin));
        }
    }

    #[test]
    fn tcp_drain_recv_buffer_report_tracks_freed_window() {
        let mut slot = slot_with_window();
        slot.recv_buf[..11].copy_from_slice(b"hello world");
        slot.conn.recv_len = 11;
        let mut out = [0u8; 5];

        let report = tcp_drain_recv_buffer_report(&mut slot, &mut out);

        assert_eq!(
            report,
            TcpRecvDrainReport {
                copied: 5,
                recv_len_before: 11,
                recv_len_after: 6
            }
        );
        assert_eq!(&out, b"hello");
        assert_peek(&slot, b" world");
    }

    #[test]
    fn tcp_empty_recv_returns_eof_after_peer_fin() {
        assert_eq!(
            tcp_empty_recv_result(TcpPhase::Established, false),
            Err(-(abi::errno::EAGAIN as i32))
        );
        assert_eq!(tcp_empty_recv_result(TcpPhase::CloseWait, true), Ok(0));
    }

    #[test]
    fn tcp_v1_recv_ready_stays_set_while_bytes_or_an_eof_are_unread() {
        for (phase, fin, len, ready) in [
            (TcpPhase::Established, false, 0, false),
            (TcpPhase::Established, false, 6, true),
            (TcpPhase::CloseWait, true, 0, true),
        ] {
            let mut conn = TcpConn::new();
            (conn.phase, conn.fin_recv, conn.recv_len) = (phase, fin, len);
            assert_eq!(tcp_conn_v1_recv_ready_after_drain(&conn), ready);
        }
    }

    #[test]
    fn tcp_recv_wait_completion_waits_while_empty() {
        let mut slot = TcpSlot::new();
        slot.in_use = true;
        slot.owner = TcpOwner::V1(4);
        slot.sock_id = 17;
        slot.conn.phase = TcpPhase::Established;
        slot.recv_wait_req_id = Some(91);
        slot.recv_wait_trace_id = 92;
        slot.recv_wait_capacity = 16;

        assert!(tcp_slot_recv_wait_completion(&mut slot).is_none());
        assert_eq!(slot.recv_wait_req_id, Some(91));
        assert_eq!(slot.recv_wait_trace_id, 92);
        assert_eq!(slot.recv_wait_capacity, 16);
    }

    #[test]
    fn repeated_tcp_peeks_wait_for_data_and_leave_the_next_read_untouched() {
        let mut slot = slot_with_window();
        slot.in_use = true;
        slot.sock_id = 17;
        slot.conn.phase = TcpPhase::Established;
        slot.recv_wait_req_id = Some(10);
        slot.recv_wait_capacity = 1;
        slot.recv_wait_peek = true;
        assert!(tcp_slot_recv_wait_completion(&mut slot).is_none());
        slot.recv_buf[..3].copy_from_slice(b"abc");
        slot.conn.recv_len = 3;
        let response = tcp_slot_recv_wait_completion(&mut slot).unwrap();
        assert_eq!(response.opcode, abi::net::NetSockOpcode::TcpPeekWait as u32);
        assert_eq!(&response.payload[..1], b"a");
        assert_eq!(slot.conn.recv_len, 3);
        let mut data = [0; 3];
        assert_eq!(tcp_peek_prefix(&slot, &mut data), 3);
        assert_eq!(data, *b"abc");
        assert_eq!(tcp_drain_recv_buffer(&mut slot, &mut data), 3);
        assert_eq!(data, *b"abc");
        assert_eq!(slot.conn.recv_len, 0);
    }

    #[test]
    fn tcp_recv_wait_completion_returns_payload_and_clears_wait() {
        let mut slot = slot_with_window();
        slot.in_use = true;
        slot.owner = TcpOwner::V1(4);
        slot.sock_id = 17;
        slot.conn.phase = TcpPhase::Established;
        slot.recv_buf[..11].copy_from_slice(b"hello world");
        slot.conn.recv_len = 11;
        slot.recv_wait_req_id = Some(91);
        slot.recv_wait_trace_id = 92;
        slot.recv_wait_capacity = 5;

        let resp = tcp_slot_recv_wait_completion(&mut slot).expect("recv wait completion");

        assert_eq!(resp.opcode, abi::net::NetSockOpcode::TcpRecvWait as u32);
        assert_eq!(resp.req_id, 91);
        assert_eq!(resp.trace_id, 92);
        assert_eq!(resp.sock_id, 17);
        assert_eq!(resp.errno, 0);
        assert_eq!(resp.payload_len, 5);
        assert_eq!(&resp.payload[..5], b"hello");
        assert_eq!(slot.conn.recv_len, 6);
        assert_peek(&slot, b" world");
        assert_eq!(slot.recv_wait_req_id, None);
        assert_eq!(slot.recv_wait_trace_id, 0);
        assert_eq!(slot.recv_wait_capacity, 0);
    }

    #[test]
    fn tcp_recv_wait_completion_returns_reset_error_and_clears_wait() {
        let mut slot = TcpSlot::new();
        slot.in_use = true;
        slot.owner = TcpOwner::V1(4);
        slot.sock_id = 17;
        slot.conn.phase = TcpPhase::Closed;
        slot.conn.last_error = Some(crate::proto::tcp::TcpError::Reset);
        slot.recv_wait_req_id = Some(91);
        slot.recv_wait_trace_id = 92;
        slot.recv_wait_capacity = 5;

        let resp = tcp_slot_recv_wait_completion(&mut slot).expect("recv wait reset completion");

        assert_eq!(resp.opcode, abi::net::NetSockOpcode::TcpRecvWait as u32);
        assert_eq!(resp.req_id, 91);
        assert_eq!(resp.trace_id, 92);
        assert_eq!(resp.sock_id, 17);
        assert_eq!(resp.errno, -(abi::errno::ECONNRESET as i32));
        assert_eq!(resp.payload_len, 0);
        assert_eq!(slot.recv_wait_req_id, None);
        assert_eq!(slot.recv_wait_trace_id, 0);
        assert_eq!(slot.recv_wait_capacity, 0);
    }

    #[test]
    fn tcp_recv_wait_completion_returns_timeout_error_and_clears_wait() {
        let mut slot = TcpSlot::new();
        slot.in_use = true;
        slot.owner = TcpOwner::V1(4);
        slot.sock_id = 17;
        slot.conn.phase = TcpPhase::Closed;
        slot.conn.last_error = Some(crate::proto::tcp::TcpError::Timeout);
        slot.recv_wait_req_id = Some(91);
        slot.recv_wait_trace_id = 92;
        slot.recv_wait_capacity = 5;

        let resp = tcp_slot_recv_wait_completion(&mut slot).expect("recv wait timeout completion");

        assert_eq!(resp.errno, -(abi::errno::ETIMEDOUT as i32));
        assert_eq!(resp.payload_len, 0);
        assert_eq!(slot.recv_wait_req_id, None);
        assert_eq!(slot.recv_wait_trace_id, 0);
        assert_eq!(slot.recv_wait_capacity, 0);
    }
}
