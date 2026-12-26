#[path = "net_bootinfo.rs"]
mod bootinfo;
#[path = "net_resident.rs"]
pub mod resident;
#[path = "net_stream.rs"]
pub mod stream;
pub use bootinfo::BootNetSocketCapsV1;

use crate::proof::Digest256;
use core::sync::atomic::{AtomicU32, AtomicU64};
use sha2::{Digest, Sha256};

pub const NET_SOCK_RING_MAGIC: u32 = 0x4E53_524E; // 'NSRN'
// v0: single-client shared-mem ring (DisplayOS <-> NetworkOS)
pub const NET_SOCK_RING_VERSION_V0: u32 = 1;
// v1: multi-client (ring-per-client), adds client metadata to ring header.
pub const NET_SOCK_RING_VERSION_V1: u32 = 2;
// Backward-compatible alias used by v0 code paths.
pub const NET_SOCK_RING_VERSION: u32 = NET_SOCK_RING_VERSION_V0;

// NOTE: Must fit within the fixed xchan ring mapping (2 pages per ring, 8 entries).
// See: libraryOS/linux_compat/src/net/socket/mod.rs (layout debug_assert).
pub const NET_SOCK_MAX_PAYLOAD: usize = 960;
// Capacity contract for NetworkOS net-socket v1 state. The values live in ABI
// so runtime allocation, classifiers, and regression guards cannot drift back
// to local "4 socket" assumptions while running Linux ELF helper fan-out.
pub const NET_SOCK_STATE_MAX_SOCKETS: usize = 8;
pub const NET_SOCK_STATE_MIN_OFFICIAL_CODEX_BACKEND_SOCKETS: usize = 8;
pub const NET_SOCK_RXQ_CAP: usize = 32;
pub const NET_SOCK_TCP_LOOPBACK_SLOTS: usize = 4;
pub const NET_SOCK_LOCAL_TCP_BASE: u32 = 0x4000_0000;
pub const fn is_local_tcp_socket(id: u32) -> bool {
    id >= NET_SOCK_LOCAL_TCP_BASE && id < 0x8000_0000
}
// Firefox opens parallel TLS connections during startup. Each external TCP
// slot owns two bounded payload buffers and one bit in the readiness word.
pub const NETOS_VIRTIO_TCP_MAX_SOCKETS: usize = 32;
/// Two exact generations of the device-owned virtio network RAM partition.
/// The larger partition fits 256 posted RX descriptors and 8 TX descriptors.
pub const NETWORK_DMA_LEGACY_PAGES: usize = 12;
pub const NETWORK_DMA_BURST_PAGES: usize = 108;

pub const NET_SOCK_STATUS_EMPTY: u32 = 0;
pub const NET_SOCK_STATUS_READY: u32 = 1;

pub const NETWORK_SOCKET_RECEIPT_VERSION_V1: u32 = 1;
pub const NETWORK_SOCKET_RECEIPT_PHASE_OPEN: u32 = 1;
pub const NETWORK_SOCKET_RECEIPT_PHASE_SEND: u32 = 2;
pub const NETWORK_SOCKET_RECEIPT_PHASE_RECV: u32 = 3;
pub const NETWORK_SOCKET_RECEIPT_PHASE_CLOSE: u32 = 4;
pub const NETWORK_SOCKET_RECEIPT_SOURCE_STRUCTURED_RUNTIME_EVENT: u32 = 1;
pub const NETWORK_SOCKET_REQUEST_CONSUMED_VERSION_V1: u32 = 1;
pub const NETWORK_EVIDENCE_SOURCE_STRUCTURED_RUNTIME_EVENT: u32 = 1;

pub const NETWORK_BACKPRESSURE_REPORT_VERSION_V1: u32 = 1;
pub const NETWORK_BACKPRESSURE_REASON_NONE: u16 = 0;
pub const NETWORK_BACKPRESSURE_REASON_TX_QUEUE_FULL: u16 = 1;
pub const NETWORK_BACKPRESSURE_REASON_RX_QUEUE_FULL: u16 = 2;
pub const NETWORK_BACKPRESSURE_REASON_PEER_NOT_READY: u16 = 3;
pub const NETWORK_BACKPRESSURE_QUEUE_KIND_RESPONSE_LANE: u16 = 1;
pub const NETWORK_BACKPRESSURE_QUEUE_KIND_RX_READY_HINT: u16 = 2;

pub const NETWORK_WAITSET_READINESS_VERSION_V1: u32 = 1;
pub const NETWORK_WAITSET_READINESS_REASON_RESPONSE_DEFERRED: u16 = 1;
pub const NETWORK_WAITSET_READINESS_REASON_RESPONSE_SENT: u16 = 2;
pub const NETWORK_WAITSET_READINESS_REASON_RX_READY_PUBLISHED: u16 = 3;
pub const NETWORK_WAITSET_READINESS_REASON_RX_READY_CLEARED: u16 = 4;

pub const NETWORK_REPLAY_CURSOR_VERSION_V1: u32 = 1;

pub const NETOS_SERVICE_SWITCH_CONTRACT_V1: &str = "netos.service_switch.v1";
pub const NETOS_RUNNABLE_DIRECT_SERVICE_SWITCH_CONTRACT_V1: &str =
    "netos.runnable_direct_service_switch.v1";
pub const NETOS_LINUX_SERVICE_SWITCH_ROLE: &str = "linux_netos_service_switch";
// AArch64 user-visible v1 socket-ring bases. These are ABI, not policy:
// Linux/libOS clients and the kernel NetworkOS bridge must maintain the same
// user-VA aliases when publishing app-slot requests.
#[cfg(target_pointer_width = "64")]
pub const NET_SOCK_REQ_RING_BASE_UVA_V1_AARCH64: usize = 0x0000_0003_3100_0000;
#[cfg(target_pointer_width = "64")]
pub const NET_SOCK_RESP_RING_BASE_UVA_V1_AARCH64: usize = 0x0000_0003_3100_4000;
pub const NET_SOCK_V1_SLOT_UVA_STRIDE: usize = 0x10_000;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetworkSocketReceiptV1 {
    pub version: u32,
    pub phase: u32,
    pub opcode: u32,
    pub errno: i32,
    pub namespace_id: u32,
    pub socket_id: u32,
    pub local_port: u16,
    pub remote_port: u16,
    pub req_id: u64,
    pub trace_id: u64,
    pub payload_len: u32,
    pub source: u32,
    pub sequence: u64,
    pub payload_digest: Digest256,
    pub event_digest: Digest256,
    pub receipt_digest: Digest256,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetworkSocketRequestConsumedV1 {
    pub version: u32,
    pub slot_index: u32,
    pub opcode: u32,
    pub namespace_id: u32,
    pub client_pid: u32,
    pub socket_id: u32,
    pub local_port: u16,
    pub remote_port: u16,
    pub req_id: u64,
    pub trace_id: u64,
    pub req_head: u32,
    pub req_tail: u32,
    pub payload_len: u32,
    pub source: u32,
    pub sequence: u64,
    pub payload_digest: Digest256,
    pub event_digest: Digest256,
    pub witness_digest: Digest256,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetworkBackpressureReportV1 {
    pub version: u32,
    pub reason_code: u16,
    pub queue_kind: u16,
    pub namespace_id: u32,
    pub socket_id: u32,
    pub local_port: u16,
    pub remote_port: u16,
    pub req_id: u64,
    pub trace_id: u64,
    pub observed_depth: u32,
    pub capacity: u32,
    pub waitset_bits: u64,
    pub source: u32,
    pub reserved0: u32,
    pub sequence: u64,
    pub drop_range_digest: Digest256,
    pub evidence_digest: Digest256,
    pub report_digest: Digest256,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetworkWaitsetReadinessV1 {
    pub version: u32,
    pub reason_code: u16,
    pub queue_kind: u16,
    pub namespace_id: u32,
    pub socket_id: u32,
    pub local_port: u16,
    pub remote_port: u16,
    pub req_id: u64,
    pub trace_id: u64,
    pub waitset_bits: u64,
    pub wake_reason: u32,
    pub source: u32,
    pub sequence: u64,
    pub evidence_digest: Digest256,
    pub readiness_digest: Digest256,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetworkReplayCursorV1 {
    pub version: u32,
    pub namespace_id: u32,
    pub socket_id: u32,
    pub source: u32,
    pub stream_id: u64,
    pub first_seq: u64,
    pub next_seq: u64,
    pub ack_frontier: u64,
    pub last_global_seq: u64,
    pub cursor_epoch: u64,
    pub dropped_range_count: u32,
    pub reserved0: u32,
    pub stream_root: Digest256,
    pub cursor_digest: Digest256,
}

pub fn network_socket_payload_digest_v1(payload: &[u8]) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.network_socket.payload.v1");
    hasher.update((payload.len() as u64).to_le_bytes());
    hasher.update(payload);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    Digest256::from_bytes(out)
}

pub fn network_socket_receipt_event_digest_v1(receipt: &NetworkSocketReceiptV1) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.network_socket.receipt_event.v1");
    update_receipt_identity_hash(&mut hasher, receipt);
    hasher.update(receipt.payload_digest.as_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    Digest256::from_bytes(out)
}

pub fn network_socket_receipt_digest_v1(receipt: &NetworkSocketReceiptV1) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.network_socket.receipt.v1");
    update_receipt_identity_hash(&mut hasher, receipt);
    hasher.update(receipt.payload_digest.as_bytes());
    hasher.update(receipt.event_digest.as_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    Digest256::from_bytes(out)
}

pub fn network_socket_receipt_seal_v1(
    mut receipt: NetworkSocketReceiptV1,
) -> NetworkSocketReceiptV1 {
    receipt.event_digest = Digest256::zero();
    receipt.receipt_digest = Digest256::zero();
    receipt.event_digest = network_socket_receipt_event_digest_v1(&receipt);
    receipt.receipt_digest = network_socket_receipt_digest_v1(&receipt);
    receipt
}

pub fn network_socket_request_consumed_event_digest_v1(
    witness: &NetworkSocketRequestConsumedV1,
) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.network_socket.request_consumed_event.v1");
    update_request_consumed_identity_hash(&mut hasher, witness);
    hasher.update(witness.payload_digest.as_bytes());
    digest_from_hasher(hasher)
}

pub fn network_socket_request_consumed_digest_v1(
    witness: &NetworkSocketRequestConsumedV1,
) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.network_socket.request_consumed.v1");
    update_request_consumed_identity_hash(&mut hasher, witness);
    hasher.update(witness.payload_digest.as_bytes());
    hasher.update(witness.event_digest.as_bytes());
    digest_from_hasher(hasher)
}

pub fn network_socket_request_consumed_seal_v1(
    mut witness: NetworkSocketRequestConsumedV1,
) -> NetworkSocketRequestConsumedV1 {
    witness.event_digest = Digest256::zero();
    witness.witness_digest = Digest256::zero();
    witness.event_digest = network_socket_request_consumed_event_digest_v1(&witness);
    witness.witness_digest = network_socket_request_consumed_digest_v1(&witness);
    witness
}

pub fn network_backpressure_evidence_digest_v1(report: &NetworkBackpressureReportV1) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.network_backpressure.evidence.v1");
    update_backpressure_identity_hash(&mut hasher, report);
    hasher.update(report.drop_range_digest.as_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    Digest256::from_bytes(out)
}

pub fn network_backpressure_report_digest_v1(report: &NetworkBackpressureReportV1) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.network_backpressure.report.v1");
    update_backpressure_identity_hash(&mut hasher, report);
    hasher.update(report.drop_range_digest.as_bytes());
    hasher.update(report.evidence_digest.as_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    Digest256::from_bytes(out)
}

pub fn network_backpressure_report_seal_v1(
    mut report: NetworkBackpressureReportV1,
) -> NetworkBackpressureReportV1 {
    report.evidence_digest = Digest256::zero();
    report.report_digest = Digest256::zero();
    report.evidence_digest = network_backpressure_evidence_digest_v1(&report);
    report.report_digest = network_backpressure_report_digest_v1(&report);
    report
}

pub fn network_waitset_readiness_evidence_digest_v1(
    report: &NetworkWaitsetReadinessV1,
) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.network_waitset_readiness.evidence.v1");
    update_waitset_readiness_identity_hash(&mut hasher, report);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    Digest256::from_bytes(out)
}

pub fn network_waitset_readiness_digest_v1(report: &NetworkWaitsetReadinessV1) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.network_waitset_readiness.report.v1");
    update_waitset_readiness_identity_hash(&mut hasher, report);
    hasher.update(report.evidence_digest.as_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    Digest256::from_bytes(out)
}

pub fn network_waitset_readiness_seal_v1(
    mut report: NetworkWaitsetReadinessV1,
) -> NetworkWaitsetReadinessV1 {
    report.evidence_digest = Digest256::zero();
    report.readiness_digest = Digest256::zero();
    report.evidence_digest = network_waitset_readiness_evidence_digest_v1(&report);
    report.readiness_digest = network_waitset_readiness_digest_v1(&report);
    report
}

pub fn network_replay_cursor_digest_v1(cursor: &NetworkReplayCursorV1) -> Digest256 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.network_replay_cursor.v1");
    hasher.update(cursor.version.to_le_bytes());
    hasher.update(cursor.namespace_id.to_le_bytes());
    hasher.update(cursor.socket_id.to_le_bytes());
    hasher.update(cursor.source.to_le_bytes());
    hasher.update(cursor.stream_id.to_le_bytes());
    hasher.update(cursor.first_seq.to_le_bytes());
    hasher.update(cursor.next_seq.to_le_bytes());
    hasher.update(cursor.ack_frontier.to_le_bytes());
    hasher.update(cursor.last_global_seq.to_le_bytes());
    hasher.update(cursor.cursor_epoch.to_le_bytes());
    hasher.update(cursor.dropped_range_count.to_le_bytes());
    hasher.update(cursor.reserved0.to_le_bytes());
    hasher.update(cursor.stream_root.as_bytes());
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    Digest256::from_bytes(out)
}

pub fn network_replay_cursor_seal_v1(mut cursor: NetworkReplayCursorV1) -> NetworkReplayCursorV1 {
    cursor.cursor_digest = Digest256::zero();
    cursor.cursor_digest = network_replay_cursor_digest_v1(&cursor);
    cursor
}

fn digest_from_hasher(hasher: Sha256) -> Digest256 {
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(digest.as_slice());
    Digest256::from_bytes(out)
}

fn update_receipt_identity_hash(hasher: &mut Sha256, receipt: &NetworkSocketReceiptV1) {
    hasher.update(receipt.version.to_le_bytes());
    hasher.update(receipt.phase.to_le_bytes());
    hasher.update(receipt.opcode.to_le_bytes());
    hasher.update(receipt.errno.to_le_bytes());
    hasher.update(receipt.namespace_id.to_le_bytes());
    hasher.update(receipt.socket_id.to_le_bytes());
    hasher.update(receipt.local_port.to_le_bytes());
    hasher.update(receipt.remote_port.to_le_bytes());
    hasher.update(receipt.req_id.to_le_bytes());
    hasher.update(receipt.trace_id.to_le_bytes());
    hasher.update(receipt.payload_len.to_le_bytes());
    hasher.update(receipt.source.to_le_bytes());
    hasher.update(receipt.sequence.to_le_bytes());
}

fn update_request_consumed_identity_hash(
    hasher: &mut Sha256,
    witness: &NetworkSocketRequestConsumedV1,
) {
    hasher.update(witness.version.to_le_bytes());
    hasher.update(witness.slot_index.to_le_bytes());
    hasher.update(witness.opcode.to_le_bytes());
    hasher.update(witness.namespace_id.to_le_bytes());
    hasher.update(witness.client_pid.to_le_bytes());
    hasher.update(witness.socket_id.to_le_bytes());
    hasher.update(witness.local_port.to_le_bytes());
    hasher.update(witness.remote_port.to_le_bytes());
    hasher.update(witness.req_id.to_le_bytes());
    hasher.update(witness.trace_id.to_le_bytes());
    hasher.update(witness.req_head.to_le_bytes());
    hasher.update(witness.req_tail.to_le_bytes());
    hasher.update(witness.payload_len.to_le_bytes());
    hasher.update(witness.source.to_le_bytes());
    hasher.update(witness.sequence.to_le_bytes());
}

fn update_backpressure_identity_hash(hasher: &mut Sha256, report: &NetworkBackpressureReportV1) {
    hasher.update(report.version.to_le_bytes());
    hasher.update(report.reason_code.to_le_bytes());
    hasher.update(report.queue_kind.to_le_bytes());
    hasher.update(report.namespace_id.to_le_bytes());
    hasher.update(report.socket_id.to_le_bytes());
    hasher.update(report.local_port.to_le_bytes());
    hasher.update(report.remote_port.to_le_bytes());
    hasher.update(report.req_id.to_le_bytes());
    hasher.update(report.trace_id.to_le_bytes());
    hasher.update(report.observed_depth.to_le_bytes());
    hasher.update(report.capacity.to_le_bytes());
    hasher.update(report.waitset_bits.to_le_bytes());
    hasher.update(report.source.to_le_bytes());
    hasher.update(report.reserved0.to_le_bytes());
    hasher.update(report.sequence.to_le_bytes());
}

fn update_waitset_readiness_identity_hash(hasher: &mut Sha256, report: &NetworkWaitsetReadinessV1) {
    hasher.update(report.version.to_le_bytes());
    hasher.update(report.reason_code.to_le_bytes());
    hasher.update(report.queue_kind.to_le_bytes());
    hasher.update(report.namespace_id.to_le_bytes());
    hasher.update(report.socket_id.to_le_bytes());
    hasher.update(report.local_port.to_le_bytes());
    hasher.update(report.remote_port.to_le_bytes());
    hasher.update(report.req_id.to_le_bytes());
    hasher.update(report.trace_id.to_le_bytes());
    hasher.update(report.waitset_bits.to_le_bytes());
    hasher.update(report.wake_reason.to_le_bytes());
    hasher.update(report.source.to_le_bytes());
    hasher.update(report.sequence.to_le_bytes());
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum NetSockOpcode {
    Bind = 1,
    Send = 2,
    Recv = 3,
    RecvAvailable = 4,
    Close = 5,
    NetCfgGet = 10,
    NetCfgSetDnsOverride = 11,
    DhcpStart = 12,
    NetCfgGetV2 = 13,
    DnsResolve = 20,
    DnsResolve6 = 21,
    TcpOpen = 30,
    TcpSend = 31,
    TcpRecv = 32,
    TcpClose = 33,
    TcpRecvWait = 34,
    /// Return the current TCP prefix without advancing the stream.
    TcpPeek = 35,
    TcpPeekWait = 36,
    DiagQueueHealth = 40,
    Bind6 = 41,
    Send6 = 42,
    Recv6 = 43,
    TcpOpen6 = 44,
    TcpLocalBind = 50,
    TcpLocalListen = 51,
    TcpLocalAccept = 52,
    /// Connected stream control. dst_ip carries the four-byte little-endian
    /// operation argument. No stream data or byte count travels by RPC.
    TcpShutdown = 53,
}

impl NetSockOpcode {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            1 => Some(Self::Bind),
            2 => Some(Self::Send),
            3 => Some(Self::Recv),
            4 => Some(Self::RecvAvailable),
            5 => Some(Self::Close),
            10 => Some(Self::NetCfgGet),
            11 => Some(Self::NetCfgSetDnsOverride),
            12 => Some(Self::DhcpStart),
            13 => Some(Self::NetCfgGetV2),
            20 => Some(Self::DnsResolve),
            21 => Some(Self::DnsResolve6),
            30 => Some(Self::TcpOpen),
            31 => Some(Self::TcpSend),
            32 => Some(Self::TcpRecv),
            33 => Some(Self::TcpClose),
            34 => Some(Self::TcpRecvWait),
            35 => Some(Self::TcpPeek),
            36 => Some(Self::TcpPeekWait),
            40 => Some(Self::DiagQueueHealth),
            41 => Some(Self::Bind6),
            42 => Some(Self::Send6),
            43 => Some(Self::Recv6),
            44 => Some(Self::TcpOpen6),
            50 => Some(Self::TcpLocalBind),
            51 => Some(Self::TcpLocalListen),
            52 => Some(Self::TcpLocalAccept),
            53 => Some(Self::TcpShutdown),
            _ => None,
        }
    }
}

/// Stage B4-2d, diagnostic builds only: an RPC on a network connection
/// (`crate::compat_connection`) whose inline payload is one
/// `InetObservationV1`, the libOS's cumulative observation of the INET calls
/// of the connection's process. NetworkOS aggregates it and answers zero; no
/// authority, policy or Kernel state depends on it. Not a `NetSockOpcode`:
/// the v1 slots refuse it.
pub const NET_SOCK_OPCODE_INET_OBSERVATION_V1: u32 = 60;

/// Stage B4 (adoption): the RPC of an adopting ring
/// (`crate::compat_connection::NETWORK_OP_ADOPT_V1`). Its request carries a
/// request id only; the answer's `sock_id` is the socket's id on the
/// adopting connection (zero with an errno: refused) and its inline payload
/// one `SocketFactsV1`. Not a `NetSockOpcode`: the v1 slots refuse it.
pub const NET_SOCK_OPCODE_ADOPT_V1: u32 = 61;

/// What NetworkOS answers an adoption about the socket's state, from which
/// the adopting libOS rebuilds its Linux view of the socket (its own flags,
/// options and `O_NONBLOCK` are not NetworkOS's).
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct SocketFactsV1 {
    /// `SOCKET_FACT_*` bits.
    pub kind: u32,
    /// `SOCKET_PHASE_*`.
    pub phase: u32,
    pub local_port: u16,
    pub peer_port: u16,
    pub reserved: u32,
    pub local_ip: [u8; 16],
    pub peer_ip: [u8; 16],
}

/// `SocketFactsV1::kind`: a datagram socket (else a stream), an IPv6 one, a
/// loopback stream of NetworkOS's local streams, the ends shut.
pub const SOCKET_FACT_DGRAM_V1: u32 = 1;
pub const SOCKET_FACT_V6_V1: u32 = 1 << 1;
pub const SOCKET_FACT_LOCAL_V1: u32 = 1 << 2;
pub const SOCKET_FACT_SHUT_RD_V1: u32 = 1 << 3;
pub const SOCKET_FACT_SHUT_WR_V1: u32 = 1 << 4;
/// A local address is set (bound), a peer is set (connected).
pub const SOCKET_FACT_LOCAL_SET_V1: u32 = 1 << 5;
pub const SOCKET_FACT_PEER_SET_V1: u32 = 1 << 6;
/// `SocketFactsV1::phase` (zero: made, not bound).
pub const SOCKET_PHASE_BOUND_V1: u32 = 1;
pub const SOCKET_PHASE_CONNECTING_V1: u32 = 2;
pub const SOCKET_PHASE_CONNECTED_V1: u32 = 3;
pub const SOCKET_PHASE_LISTENING_V1: u32 = 4;
pub const SOCKET_PHASE_FAILED_V1: u32 = 5;
pub const SOCKET_FACTS_BYTES_V1: usize = core::mem::size_of::<SocketFactsV1>();
const _: () = assert!(SOCKET_FACTS_BYTES_V1 == 48);
const _: () = assert!(SOCKET_FACTS_BYTES_V1 <= NET_SOCK_MAX_PAYLOAD);

impl SocketFactsV1 {
    pub fn to_bytes(self) -> [u8; SOCKET_FACTS_BYTES_V1] {
        let mut out = [0u8; SOCKET_FACTS_BYTES_V1];
        out[0..4].copy_from_slice(&self.kind.to_le_bytes());
        out[4..8].copy_from_slice(&self.phase.to_le_bytes());
        out[8..10].copy_from_slice(&self.local_port.to_le_bytes());
        out[10..12].copy_from_slice(&self.peer_port.to_le_bytes());
        out[12..16].copy_from_slice(&self.reserved.to_le_bytes());
        out[16..32].copy_from_slice(&self.local_ip);
        out[32..48].copy_from_slice(&self.peer_ip);
        out
    }

    /// The facts in `raw`, or `None` for short input, an unknown bit or
    /// phase.
    pub fn from_bytes(raw: &[u8]) -> Option<Self> {
        let raw: &[u8; SOCKET_FACTS_BYTES_V1] =
            raw.get(..SOCKET_FACTS_BYTES_V1)?.try_into().ok()?;
        let facts = Self {
            kind: u32::from_le_bytes(raw[0..4].try_into().ok()?),
            phase: u32::from_le_bytes(raw[4..8].try_into().ok()?),
            local_port: u16::from_le_bytes(raw[8..10].try_into().ok()?),
            peer_port: u16::from_le_bytes(raw[10..12].try_into().ok()?),
            reserved: u32::from_le_bytes(raw[12..16].try_into().ok()?),
            local_ip: raw[16..32].try_into().ok()?,
            peer_ip: raw[32..48].try_into().ok()?,
        };
        (facts.kind < 1 << 7 && facts.phase <= SOCKET_PHASE_FAILED_V1 && facts.reserved == 0)
            .then_some(facts)
    }
}
pub const INET_OBSERVATION_VERSION_V1: u32 = 1;
/// Buckets of a size histogram: bucket `b` counts transfers of fewer than
/// `2^b` bytes (bucket 0: zero bytes); the last one counts the rest.
pub const INET_OBSERVATION_BUCKETS_V1: usize = 18;
/// Distinct (level, option) pairs recorded per process.
pub const INET_OBSERVATION_OPTIONS_V1: usize = 24;

/// Calls the libOS observes on INET descriptors (`InetObservationV1::calls`).
pub mod inet_call {
    pub const SOCKET_STREAM4: usize = 0;
    pub const SOCKET_DGRAM4: usize = 1;
    pub const SOCKET_STREAM6: usize = 2;
    pub const SOCKET_DGRAM6: usize = 3;
    /// Connects of stream sockets (a datagram socket's: `CONNECT_DGRAM`).
    pub const CONNECT_EXTERNAL: usize = 4;
    pub const CONNECT_LOOPBACK: usize = 5;
    pub const CONNECT_INPROGRESS: usize = 6;
    pub const BIND: usize = 7;
    pub const BIND_LOOPBACK: usize = 8;
    pub const LISTEN: usize = 9;
    pub const ACCEPT: usize = 10;
    pub const SENDTO: usize = 11;
    pub const RECVFROM: usize = 12;
    pub const SENDMSG: usize = 13;
    pub const RECVMSG: usize = 14;
    pub const SENDMMSG: usize = 15;
    pub const RECVMMSG: usize = 16;
    pub const READ: usize = 17;
    pub const WRITE: usize = 18;
    pub const READV: usize = 19;
    pub const WRITEV: usize = 20;
    pub const SETSOCKOPT: usize = 21;
    pub const GETSOCKOPT: usize = 22;
    pub const SHUTDOWN: usize = 23;
    pub const GETNAME: usize = 24;
    pub const IOCTL: usize = 25;
    pub const NONBLOCK_FCNTL: usize = 26;
    pub const CLOSE: usize = 27;
    pub const POLL_WAIT: usize = 28;
    pub const EPOLL_CTL: usize = 29;
    pub const SEND_EAGAIN: usize = 30;
    pub const RECV_EAGAIN: usize = 31;
    pub const RECV_EOF: usize = 32;
    pub const ERRORS: usize = 33;
    /// Uses of a descriptor by its origin: made here, inherited by fork,
    /// received in SCM_RIGHTS, or met without a record (exec or unknown).
    pub const USE_OWN: usize = 34;
    pub const USE_FORK: usize = 35;
    pub const USE_RECEIVED: usize = 36;
    pub const USE_UNKNOWN: usize = 37;
    /// Descriptors first met per origin.
    pub const FDS_FORK: usize = 38;
    pub const FDS_RECEIVED: usize = 39;
    pub const FDS_UNKNOWN: usize = 40;
    pub const DUP: usize = 41;
    pub const TCP_BYTES_SENT: usize = 42;
    pub const TCP_BYTES_RECEIVED: usize = 43;
    pub const UDP_BYTES_SENT: usize = 44;
    pub const UDP_BYTES_RECEIVED: usize = 45;
    pub const LOOPBACK_TRANSFERS: usize = 46;
    /// Receives that asked for MSG_PEEK.
    pub const RECV_PEEK: usize = 47;
    pub const CONNECT_DGRAM: usize = 48;
    /// Datagrams one call sent or received (sendmmsg and recvmmsg: `MMSG_DATAGRAMS`).
    pub const UDP_SENDS: usize = 49;
    pub const UDP_RECVS: usize = 50;
    pub const MMSG_DATAGRAMS: usize = 51;
    /// getsockopt(SO_ERROR): a non-blocking connect's completion.
    pub const SO_ERROR_GETS: usize = 52;
    /// Socket calls on an unrecorded descriptor the libOS did not classify
    /// (a Linux syscall filter may exist: it issues no call of its own).
    pub const UNCLASSIFIED: usize = 53;
    pub const WORDS: usize = 56;
}

/// A process's cumulative observation of its INET calls (stage B4-2d,
/// diagnostic). Counts only: no address, port, descriptor or payload.
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InetObservationV1 {
    pub version: u32,
    /// Bit 0: sent at the process's exit_group (its last report).
    pub flags: u32,
    pub calls: [u32; inet_call::WORDS],
    /// Union of the flag words seen on sends and on receives.
    pub send_flags: u32,
    pub recv_flags: u32,
    /// Union of the poll events asked for on INET descriptors.
    pub poll_events: u32,
    /// (level << 16 | option) of setsockopt and getsockopt, first seen first.
    pub options: [u32; INET_OBSERVATION_OPTIONS_V1],
    /// Sizes of TCP sends and receives (bytes moved by one call).
    pub tcp_send_sizes: [u32; INET_OBSERVATION_BUCKETS_V1],
    pub tcp_recv_sizes: [u32; INET_OBSERVATION_BUCKETS_V1],
    /// The program's name and role from its arguments (ASCII, zero padded),
    /// e.g. `chrome:NetworkService`.
    pub name: [u8; INET_OBSERVATION_NAME_V1],
}

pub const INET_OBSERVATION_NAME_V1: usize = 32;

impl Default for InetObservationV1 {
    fn default() -> Self {
        Self {
            version: INET_OBSERVATION_VERSION_V1,
            flags: 0,
            calls: [0; inet_call::WORDS],
            send_flags: 0,
            recv_flags: 0,
            poll_events: 0,
            options: [0; INET_OBSERVATION_OPTIONS_V1],
            tcp_send_sizes: [0; INET_OBSERVATION_BUCKETS_V1],
            tcp_recv_sizes: [0; INET_OBSERVATION_BUCKETS_V1],
            name: [0; INET_OBSERVATION_NAME_V1],
        }
    }
}

pub const INET_OBSERVATION_BYTES_V1: usize = core::mem::size_of::<InetObservationV1>();
const _: () = assert!(INET_OBSERVATION_BYTES_V1 <= NET_SOCK_MAX_PAYLOAD);

/// The histogram bucket of a transfer of `n` bytes.
pub const fn inet_observation_bucket_v1(n: u64) -> usize {
    let bits = (u64::BITS - n.leading_zeros()) as usize;
    if bits >= INET_OBSERVATION_BUCKETS_V1 {
        INET_OBSERVATION_BUCKETS_V1 - 1
    } else {
        bits
    }
}

pub const NET_QUEUE_HEALTH_VERSION_V1: u32 = 1;
pub const NET_QUEUE_HEALTH_FLAG_CONTAMINATED: u32 = 1 << 0;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetQueueHealthV1 {
    pub version: u32,
    pub flags: u32,
    pub rx_avail: u16,
    pub rx_used: u16,
    pub tx_avail: u16,
    pub tx_used: u16,
    pub rx_size: u16,
    pub tx_size: u16,
}

pub const NET_CFG_DNS_MAX: usize = 2;
pub const NET_CFG_VERSION_V2: u32 = 2;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetCfgV1 {
    pub ip: [u8; 4],
    pub mask: [u8; 4],
    pub gw: [u8; 4],
    pub dns: [[u8; 4]; NET_CFG_DNS_MAX],
    pub dns_count: u8,
    pub reserved0: [u8; 3],
    pub lease_seconds: u32,
    pub lease_start_ticks: u64,
    pub lease_expiry_ticks: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetCfgV2 {
    pub version: u32,
    pub ip4: [u8; 4],
    pub mask4: [u8; 4],
    pub gw4: [u8; 4],
    pub dns4: [[u8; 4]; NET_CFG_DNS_MAX],
    pub dns4_count: u8,
    pub reserved0: [u8; 3],
    pub ip6: [u8; 16],
    pub gw6: [u8; 16],
    pub dns6: [[u8; 16]; NET_CFG_DNS_MAX],
    pub dns6_count: u8,
    pub reserved1: [u8; 3],
    pub lease_seconds: u32,
    pub lease_start_ticks: u64,
    pub lease_expiry_ticks: u64,
}

pub const NET_DNS_RESULT_VERSION_V1: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetDnsResultV1 {
    pub version: u32,
    pub addr: [u8; 16],
    pub ttl: u32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct NetDnsOverrideV1 {
    pub ip: [u8; 4],
    pub port: u16,
    pub reserved0: u16,
}

/// Reserved NetworkOS xchan v1 slot indices.
///
/// These are wire-level lane ids, not policy. Policy that decides which process
/// may receive a lane lives in libOS/orchestrator code.
pub const NET_XCHAN_V1_SLOT_NETWORK: usize = 0;
pub const NET_XCHAN_V1_SLOT_USER_APP: usize = 1;
pub const NET_XCHAN_V1_SLOT_DIAGNOSTICS: usize = 2;
pub const NET_XCHAN_V1_SLOT_DAWN_BROWSER: usize = 3;
pub const NET_XCHAN_V1_SLOT_COUNT: usize = 4;
pub const fn is_user_network_slot(slot: usize) -> bool {
    matches!(
        slot,
        NET_XCHAN_V1_SLOT_USER_APP | NET_XCHAN_V1_SLOT_DAWN_BROWSER
    )
}

// This non-root namespace uses the native loopback-only network policy.
pub const WASM_USER_SOCKET_NAMESPACE_V1: u32 = 1;
// Logical page IDs in the browser-local user socket slot. These never name
// machine physical frames. Each launch supplies fresh authenticated tokens.
pub const WASM_USER_SOCKET_FIRST_PAGE_V1: u32 = 0x00e0_0000;
pub const NET_XCHAN_V1_PAGES_PER_RING: usize = 2;
pub const NET_XCHAN_V1_PAGES_PER_SLOT: usize = NET_XCHAN_V1_PAGES_PER_RING * 2;
pub const NET_SOCK_V1_RX_READY_NONE: u32 = 0;

/// Shared-memory RPC ring header (xchan v0).
///
/// - `head/tail`: single-producer/single-consumer indices (mod entry_count)
/// - `reserved1/reserved2/reserved3`: doorbell capability publish slot
#[repr(C)]
pub struct NetSockRingHeader {
    pub magic: u32,
    pub version: u32,
    pub entry_count: u32,
    pub entry_stride: u32,
    pub head: AtomicU32,
    pub tail: AtomicU32,
    pub seq: AtomicU64,
    pub reserved0: AtomicU32,
    pub reserved1: AtomicU32,
    pub reserved2: u64,
    pub reserved3: u64,
    pub reserved4: u64,
}

impl NetSockRingHeader {
    pub const fn empty() -> Self {
        Self {
            magic: 0,
            version: 0,
            entry_count: 0,
            entry_stride: 0,
            head: AtomicU32::new(0),
            tail: AtomicU32::new(0),
            seq: AtomicU64::new(0),
            reserved0: AtomicU32::new(0),
            reserved1: AtomicU32::new(0),
            reserved2: 0,
            reserved3: 0,
            reserved4: 0,
        }
    }
}

impl Default for NetSockRingHeader {
    fn default() -> Self {
        Self::empty()
    }
}

/// Shared-memory RPC ring header (xchan v1).
///
/// v1 extends v0 by carrying per-client metadata in the header so NetworkOS can:
/// - identify the client pid (for req-doorbell grant)
/// - observe the client's net namespace binding
///
/// `doorbell_*` fields are used as the same "publish slot" as v0 (one per ring):
/// - req ring: producer=client, consumer=NetworkOS (req doorbell is created by NetworkOS)
/// - resp ring: producer=NetworkOS, consumer=client (resp doorbell is created by client)
///
/// `heartbeat_doorbell_*` is a separate publish slot for NetworkOS -> DisplayOS health signals.
/// It must not share the response doorbell so response-only notification remains fail-closed.
///
/// `rx_ready_sock_id` is a NetworkOS -> client readiness hint for clients that use the
/// v1 polling response lane instead of a response doorbell. It carries the ready sock_id,
/// or `NET_SOCK_V1_RX_READY_NONE` when no datagram is queued.
#[repr(C)]
pub struct NetSockRingHeaderV1 {
    pub magic: u32,
    pub version: u32,
    pub entry_count: u32,
    pub entry_stride: u32,
    pub head: AtomicU32,
    pub tail: AtomicU32,
    pub seq: AtomicU64,
    pub client_pid: AtomicU32,
    pub client_net_namespace: AtomicU32,
    pub doorbell_ready: AtomicU32,
    pub reserved0: AtomicU32,
    pub doorbell_packed: u64,
    pub doorbell_mac: u64,
    pub reserved1: u64,
    pub heartbeat_doorbell_ready: AtomicU32,
    pub rx_ready_sock_id: AtomicU32,
    pub heartbeat_doorbell_packed: u64,
    pub heartbeat_doorbell_mac: u64,
}

impl NetSockRingHeaderV1 {
    pub const fn empty() -> Self {
        Self {
            magic: 0,
            version: 0,
            entry_count: 0,
            entry_stride: 0,
            head: AtomicU32::new(0),
            tail: AtomicU32::new(0),
            seq: AtomicU64::new(0),
            client_pid: AtomicU32::new(0),
            client_net_namespace: AtomicU32::new(0),
            doorbell_ready: AtomicU32::new(0),
            reserved0: AtomicU32::new(0),
            doorbell_packed: 0,
            doorbell_mac: 0,
            reserved1: 0,
            heartbeat_doorbell_ready: AtomicU32::new(0),
            rx_ready_sock_id: AtomicU32::new(NET_SOCK_V1_RX_READY_NONE),
            heartbeat_doorbell_packed: 0,
            heartbeat_doorbell_mac: 0,
        }
    }
}

impl Default for NetSockRingHeaderV1 {
    fn default() -> Self {
        Self::empty()
    }
}

/// NetworkOS-published v1 admission doorbell: a NetworkOS-owned, wake-only
/// EventTx that lets a native client wake NetworkOS before its per-client
/// request doorbell exists. NetworkOS writes it into every served slot's
/// response ring at `NET_SOCK_V1_ADMISSION_DOORBELL_OFFSET`: the span after the
/// last entry and before the tail canary, so the ring geometry is unchanged.
/// Publishing grants nothing; a client can signal it only after the Root has
/// delegated the capability. `ready` is stored last with Release ordering.
#[repr(C)]
pub struct NetSockAdmissionDoorbellV1 {
    pub ready: AtomicU32,
    pub tcp_write_blocked: AtomicU32,
    pub packed: u64,
    pub mac: u64,
}

/// Entries in one v1 ring (request or response).
pub const NET_SOCK_V1_ENTRY_COUNT: usize = 8;
const NET_SOCK_V1_RING_BYTES: usize = NET_XCHAN_V1_PAGES_PER_RING * 4096;
const NET_SOCK_V1_ENTRY_END: usize =
    (core::mem::size_of::<NetSockRingHeaderV1>() + core::mem::align_of::<NetSockRpcEntry>() - 1)
        / core::mem::align_of::<NetSockRpcEntry>()
        * core::mem::align_of::<NetSockRpcEntry>()
        + NET_SOCK_V1_ENTRY_COUNT * core::mem::size_of::<NetSockRpcEntry>();
/// Byte offset of `NetSockAdmissionDoorbellV1` in a v1 response ring.
pub const NET_SOCK_V1_ADMISSION_DOORBELL_OFFSET: usize = NET_SOCK_V1_RING_BYTES
    - core::mem::size_of::<u64>()
    - core::mem::size_of::<NetSockAdmissionDoorbellV1>();
/// A set bit denotes an external TCP socket waiting for transmit capacity.
pub const NET_SOCK_V1_TX_STATE_OFFSET: usize = NET_SOCK_V1_ADMISSION_DOORBELL_OFFSET
    + core::mem::offset_of!(NetSockAdmissionDoorbellV1, tcp_write_blocked);
/// NetworkOS is the sole publisher of external TCP read levels in the request
/// ring footer. Its response-ring counterpart holds write backpressure. Both
/// words are outside the entries and the two ring-tail canaries.
pub const NET_SOCK_V1_REQUEST_TCP_READABLE_OFFSET: usize = NET_SOCK_V1_TX_STATE_OFFSET;
const _: () = assert!(NET_SOCK_V1_ENTRY_END <= NET_SOCK_V1_ADMISSION_DOORBELL_OFFSET);
const _: () = assert!(NETOS_VIRTIO_TCP_MAX_SOCKETS <= 32);

pub fn net_sock_tx_blocked_bit(id: u32) -> Option<u32> {
    net_sock_external_tcp_bit(id)
}

pub fn net_sock_external_tcp_bit(id: u32) -> Option<u32> {
    let index = id.checked_sub(1)?;
    (index < NETOS_VIRTIO_TCP_MAX_SOCKETS as u32).then(|| 1_u32 << index)
}
const _: () = assert!(NET_SOCK_V1_ADMISSION_DOORBELL_OFFSET % 8 == 0);

/// V1 TcpClose local_port value used after Linux drops the last descriptor.
/// Success transfers FIN and slot retirement to NetworkOS. Zero keeps the
/// original polling contract for callers that need wire-close completion.
pub const NET_SOCK_V1_TCP_CLOSE_RELEASE: u16 = 1;

/// RPC entry used by both request and response rings (v0).
///
/// Interpretation depends on `opcode`:
/// - Bind(req): local_port; Bind(resp): sock_id
/// - Send(req): sock_id + dst_ip/dst_port + payload; Send(resp): errno
/// - Recv(req): sock_id; Recv(resp): src_ip/src_port + payload
#[repr(C)]
pub struct NetSockRpcEntry {
    pub status: AtomicU32,
    pub opcode: u32,
    pub errno: i32,
    pub reserved0: u32,
    pub req_id: u64,
    pub sock_id: u32,
    pub local_port: u16,
    pub reserved1: u16,
    pub src_ip: [u8; 4],
    pub dst_ip: [u8; 4],
    pub src_port: u16,
    pub dst_port: u16,
    pub payload_len: u16,
    pub reserved2: u16,
    pub payload: [u8; NET_SOCK_MAX_PAYLOAD],
}

/// New TCP peers acknowledge the actual prefix copied into their send buffer.
/// A zero count is the original v1 acknowledgement of the complete request.
pub fn net_sock_tcp_send_count(requested: u16, acknowledged: u16) -> Option<u16> {
    if acknowledged > requested {
        None
    } else if acknowledged == 0 {
        Some(requested)
    } else {
        Some(acknowledged)
    }
}

pub const fn net_sock_trace_parts(trace_id: u64) -> (u32, u16, u16) {
    (
        (trace_id & 0xFFFF_FFFF) as u32,
        ((trace_id >> 32) & 0xFFFF) as u16,
        ((trace_id >> 48) & 0xFFFF) as u16,
    )
}

pub const fn net_sock_trace_id_from_parts(lo: u32, mid: u16, hi: u16) -> u64 {
    (lo as u64) | ((mid as u64) << 32) | ((hi as u64) << 48)
}

impl NetSockRpcEntry {
    #[inline(always)]
    pub fn set_trace_id(&mut self, trace_id: u64) {
        let (lo, mid, hi) = net_sock_trace_parts(trace_id);
        self.reserved0 = lo;
        self.reserved1 = mid;
        self.reserved2 = hi;
    }

    #[inline(always)]
    pub const fn trace_id(&self) -> u64 {
        net_sock_trace_id_from_parts(self.reserved0, self.reserved1, self.reserved2)
    }
}

impl NetSockRpcEntry {
    pub const fn zeroed() -> Self {
        Self {
            status: AtomicU32::new(0),
            opcode: 0,
            errno: 0,
            reserved0: 0,
            req_id: 0,
            sock_id: 0,
            local_port: 0,
            reserved1: 0,
            src_ip: [0; 4],
            dst_ip: [0; 4],
            src_port: 0,
            dst_port: 0,
            payload_len: 0,
            reserved2: 0,
            payload: [0; NET_SOCK_MAX_PAYLOAD],
        }
    }
}

impl Default for NetSockRpcEntry {
    fn default() -> Self {
        Self::zeroed()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn socket_facts_round_trip_and_refuse_unknown_words() {
        let facts = SocketFactsV1 {
            kind: SOCKET_FACT_LOCAL_V1 | SOCKET_FACT_LOCAL_SET_V1 | SOCKET_FACT_PEER_SET_V1,
            phase: SOCKET_PHASE_CONNECTED_V1,
            local_port: 49152,
            peer_port: 8080,
            reserved: 0,
            local_ip: [7; 16],
            peer_ip: [9; 16],
        };
        let raw = facts.to_bytes();
        assert_eq!(SocketFactsV1::from_bytes(&raw), Some(facts));
        assert_eq!(SocketFactsV1::from_bytes(&raw[..47]), None);
        let mut phase = raw;
        phase[4] = SOCKET_PHASE_FAILED_V1 as u8 + 1;
        assert_eq!(SocketFactsV1::from_bytes(&phase), None);
        let mut kind = raw;
        kind[0] = 1 << 7;
        assert_eq!(SocketFactsV1::from_bytes(&kind), None);
        let mut reserved = raw;
        reserved[12] = 1;
        assert_eq!(SocketFactsV1::from_bytes(&reserved), None);
        // Not an opcode of the v1 slots, and apart from the observation's.
        assert_eq!(NetSockOpcode::from_raw(NET_SOCK_OPCODE_ADOPT_V1), None);
        assert_ne!(
            NET_SOCK_OPCODE_ADOPT_V1,
            NET_SOCK_OPCODE_INET_OBSERVATION_V1
        );
    }

    #[test]
    fn network_socket_receipt_digest_v1_binds_identity_and_payload() {
        let mut receipt = NetworkSocketReceiptV1 {
            version: NETWORK_SOCKET_RECEIPT_VERSION_V1,
            phase: NETWORK_SOCKET_RECEIPT_PHASE_SEND,
            opcode: NetSockOpcode::Send as u32,
            errno: 0,
            namespace_id: 1,
            socket_id: 2,
            local_port: 11000,
            remote_port: 11001,
            req_id: 3,
            trace_id: 4,
            payload_len: 3,
            source: NETWORK_SOCKET_RECEIPT_SOURCE_STRUCTURED_RUNTIME_EVENT,
            sequence: 5,
            payload_digest: network_socket_payload_digest_v1(b"abc"),
            event_digest: Digest256::zero(),
            receipt_digest: Digest256::zero(),
        };
        let first = network_socket_receipt_seal_v1(receipt);
        receipt.payload_digest = network_socket_payload_digest_v1(b"abd");
        let second = network_socket_receipt_seal_v1(receipt);

        assert!(!first.event_digest.is_zero());
        assert!(!first.receipt_digest.is_zero());
        assert_ne!(first.event_digest, second.event_digest);
        assert_ne!(first.receipt_digest, second.receipt_digest);
    }

    #[test]
    fn network_socket_request_consumed_digest_binds_slot_lineage_and_payload() {
        let witness = NetworkSocketRequestConsumedV1 {
            version: NETWORK_SOCKET_REQUEST_CONSUMED_VERSION_V1,
            slot_index: NET_XCHAN_V1_SLOT_USER_APP as u32,
            opcode: NetSockOpcode::Bind as u32,
            namespace_id: 7,
            client_pid: 4104,
            socket_id: 0,
            local_port: 0,
            remote_port: 0,
            req_id: 1,
            trace_id: 1,
            req_head: 1,
            req_tail: 1,
            payload_len: 4,
            source: NETWORK_EVIDENCE_SOURCE_STRUCTURED_RUNTIME_EVENT,
            sequence: 1,
            payload_digest: network_socket_payload_digest_v1(b"ping"),
            event_digest: Digest256::zero(),
            witness_digest: Digest256::zero(),
        };
        let first = network_socket_request_consumed_seal_v1(witness);
        let second = network_socket_request_consumed_seal_v1(witness);
        assert_eq!(first.event_digest, second.event_digest);
        assert_eq!(first.witness_digest, second.witness_digest);
        assert!(!first.event_digest.is_zero());
        assert!(!first.witness_digest.is_zero());

        let mut changed_slot = witness;
        changed_slot.slot_index = NET_XCHAN_V1_SLOT_NETWORK as u32;
        let changed_slot = network_socket_request_consumed_seal_v1(changed_slot);
        assert_ne!(changed_slot.witness_digest, first.witness_digest);

        let mut changed_trace = witness;
        changed_trace.trace_id = 2;
        let changed_trace = network_socket_request_consumed_seal_v1(changed_trace);
        assert_ne!(changed_trace.witness_digest, first.witness_digest);
    }
}
