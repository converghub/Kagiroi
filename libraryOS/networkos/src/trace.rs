use abi::klog2::{
    ActorId, ArtifactChunkFrameV1, ArtifactStreamDescriptorV1, KLOG2_DEFAULT_CHUNK_SIZE,
    KlogEventId, KlogNetworkSocketLossV1, KlogProducerKind,
};
#[cfg(test)]
use abi::klog2::{KLOG2_ARTIFACT_STREAM_RING_MAGIC, KLOG2_ARTIFACT_STREAM_RING_VERSION_V1};
use abi::net::{
    NETWORK_BACKPRESSURE_REASON_NONE, NETWORK_SOCKET_RECEIPT_PHASE_CLOSE,
    NETWORK_SOCKET_RECEIPT_PHASE_OPEN, NETWORK_SOCKET_RECEIPT_PHASE_RECV,
    NETWORK_SOCKET_RECEIPT_PHASE_SEND, NetSockOpcode, NetworkBackpressureReportV1,
    NetworkReplayCursorV1, NetworkSocketReceiptV1, NetworkSocketRequestConsumedV1,
    NetworkWaitsetReadinessV1,
};
#[cfg(test)]
use abi::proof::Digest256;
use abi::proof::TraceId128;
use core::cell::UnsafeCell;
use core::fmt::Write;
use core::ptr;
use core::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use libos_common::artifact_stream::{
    ArtifactStreamAckDrainStats, ArtifactStreamRecordKind, ArtifactStreamRecordV1,
    ArtifactStreamSharedRingError, init_shared_ring as init_artifact_stream_shared_ring,
    pop_record as pop_artifact_stream_record,
    push_descriptor_record as push_artifact_stream_descriptor_record,
    push_frame_record as push_artifact_stream_frame_record, shared_ring_drops_total,
    shared_ring_invalid_records_total, shared_ring_ready,
    validate_primary_xchan2_transport_authority,
};
use libos_common::cap::Capability;
#[cfg(test)]
use libos_common::cap::Rights;
use libos_common::eventtx;
use libos_common::spawn_policy;
use libos_common::trace::klog2::{
    KLOG2_MAX_FROZEN_CHUNK_SLOTS, KlogAlignedBuffer, KlogArtifactStreamInvalidationReason,
    KlogEmitError, KlogPod, KlogRing,
};
#[cfg(test)]
use libos_common::xchan2::XChan2LaneId;
use libos_common::xchan2::{
    XChan2EndpointV2, XChan2EndpointV2Binding, artifact_stream_endpoint_v2,
};
#[cfg(test)]
use sha2::{Digest, Sha256};
use spin::Mutex;

const NETWORKOS_KLOG2_BUFFER_SIZE: usize = KLOG2_DEFAULT_CHUNK_SIZE as usize;
const NETWORKOS_KLOG2_FROZEN_SLOT_COUNT: usize = KLOG2_MAX_FROZEN_CHUNK_SLOTS;
const NETWORKOS_KLOG2_FROZEN_BUFFER_SIZE: usize =
    NETWORKOS_KLOG2_BUFFER_SIZE * NETWORKOS_KLOG2_FROZEN_SLOT_COUNT;
#[cfg(test)]
const NETWORKOS_ARTIFACT_STREAM_SCHEMA_VERSION: u16 = 1;
#[cfg(test)]
const NETWORKOS_ARTIFACT_STREAM_RING_RES_ID: u32 = 0x7004_0001;
#[cfg(test)]
const NETWORKOS_ARTIFACT_STREAM_DOORBELL_RES_ID: u32 = 0xD004_0002;
#[cfg(test)]
const NETWORKOS_ARTIFACT_STREAM_ACK_DOORBELL_RES_ID: u32 = 0xD004_0003;
const NETWORKOS_ARTIFACT_STREAM_RECORD_RING_SIZE: usize = 4096;
const NETWORKOS_ARTIFACT_STREAM_RECORD_RING_WORDS: usize =
    NETWORKOS_ARTIFACT_STREAM_RECORD_RING_SIZE.div_ceil(core::mem::size_of::<u64>());
#[cfg(test)]
const NETWORKOS_ARTIFACT_STREAM_MAX_INFLIGHT: u16 = KLOG2_MAX_FROZEN_CHUNK_SLOTS as u16;
const NETWORKOS_ARTIFACT_STREAM_HOST_PAGE_SIZE: usize = 4096;
const NETWORKOS_ARTIFACT_STREAM_HOST_PAGE_MAX: usize =
    NETWORKOS_KLOG2_FROZEN_BUFFER_SIZE.div_ceil(NETWORKOS_ARTIFACT_STREAM_HOST_PAGE_SIZE) + 1;
const NETWORKOS_ARTIFACT_STREAM_HANDOFF_BUFFER_SIZE: usize = 4096;
const NETWORKOS_ARTIFACT_STREAM_DOORBELL_BLOCKED_DIAGNOSTIC_V1: &[u8] =
    b"{\"schema\":\"kagiroi.networkos.artifact_stream.doorbell_blocked.v1\",\"role\":\"diagnostic_fallback\",\"acceptance_eligible\":false,\"release_proof\":false,\"blocked\":true,\"blocking_reason\":\"eventtx_pair_atomic_create_unavailable\"}";
const ARTIFACT_STREAM_SOCKET_PHASE_OPEN_BIT: u32 = 1 << 0;
const ARTIFACT_STREAM_SOCKET_PHASE_SEND_BIT: u32 = 1 << 1;
const ARTIFACT_STREAM_SOCKET_PHASE_RECV_BIT: u32 = 1 << 2;
const ARTIFACT_STREAM_SOCKET_PHASE_CLOSE_BIT: u32 = 1 << 3;
const ARTIFACT_STREAM_SOCKET_SERVICE_PROVENANCE_REQUIRED: u32 =
    ARTIFACT_STREAM_SOCKET_PHASE_OPEN_BIT
        | ARTIFACT_STREAM_SOCKET_PHASE_SEND_BIT
        | ARTIFACT_STREAM_SOCKET_PHASE_RECV_BIT;
const ARTIFACT_STREAM_SOCKET_LIFECYCLE_REQUIRED: u32 =
    ARTIFACT_STREAM_SOCKET_SERVICE_PROVENANCE_REQUIRED | ARTIFACT_STREAM_SOCKET_PHASE_CLOSE_BIT;
const ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_MAX_LINEAGES: usize = 2;

struct NetworkOsKlogBuffer<const N: usize>(UnsafeCell<KlogAlignedBuffer<N>>);

// NetworkOS owns this ring as a single producer. The mutex serializes lazy init
// and event publication without introducing transport policy into the kernel.
unsafe impl<const N: usize> Sync for NetworkOsKlogBuffer<N> {}

#[repr(align(4096))]
struct ArtifactStreamRecordBuffer<const N: usize>(UnsafeCell<[u64; N]>);

unsafe impl<const N: usize> Sync for ArtifactStreamRecordBuffer<N> {}

#[repr(align(64))]
struct ArtifactStreamHandoffBuffer<const N: usize>(UnsafeCell<[u8; N]>);

unsafe impl<const N: usize> Sync for ArtifactStreamHandoffBuffer<N> {}

static INIT: AtomicBool = AtomicBool::new(false);
static BUFFER: NetworkOsKlogBuffer<NETWORKOS_KLOG2_BUFFER_SIZE> =
    NetworkOsKlogBuffer(UnsafeCell::new(KlogAlignedBuffer::<
        NETWORKOS_KLOG2_BUFFER_SIZE,
    >::zeroed()));
static FROZEN_BUFFER: NetworkOsKlogBuffer<NETWORKOS_KLOG2_FROZEN_BUFFER_SIZE> =
    NetworkOsKlogBuffer(UnsafeCell::new(KlogAlignedBuffer::<
        NETWORKOS_KLOG2_FROZEN_BUFFER_SIZE,
    >::zeroed()));
static RING: Mutex<Option<KlogRing<'static>>> = Mutex::new(None);
static ARTIFACT_STREAM_RECORD_RING_INIT: AtomicBool = AtomicBool::new(false);
static ARTIFACT_STREAM_RECORD_SEQ: AtomicUsize = AtomicUsize::new(1);
static ARTIFACT_STREAM_RECORD_RING: ArtifactStreamRecordBuffer<
    NETWORKOS_ARTIFACT_STREAM_RECORD_RING_WORDS,
> = ArtifactStreamRecordBuffer(UnsafeCell::new(
    [0u64; NETWORKOS_ARTIFACT_STREAM_RECORD_RING_WORDS],
));
static ARTIFACT_STREAM_ACK_RECORD_RING_INIT: AtomicBool = AtomicBool::new(false);
static ARTIFACT_STREAM_ACK_RECORD_RING: ArtifactStreamRecordBuffer<
    NETWORKOS_ARTIFACT_STREAM_RECORD_RING_WORDS,
> = ArtifactStreamRecordBuffer(UnsafeCell::new(
    [0u64; NETWORKOS_ARTIFACT_STREAM_RECORD_RING_WORDS],
));
static ARTIFACT_STREAM_DESCRIPTOR_PUBLISHED: AtomicBool = AtomicBool::new(false);
static ARTIFACT_STREAM_LAST_FRAME_CHUNK_SEQ: AtomicU64 = AtomicU64::new(u64::MAX);
static ARTIFACT_STREAM_STATUS_EMITTED: AtomicBool = AtomicBool::new(false);
static ARTIFACT_STREAM_INITIAL_SNAPSHOT_PENDING: AtomicBool = AtomicBool::new(true);
static ARTIFACT_STREAM_SOCKET_PHASE_MASK: AtomicU32 = AtomicU32::new(0);
static ARTIFACT_STREAM_SOCKET_SERVICE_PROVENANCE_SNAPSHOT_FROZEN: AtomicBool =
    AtomicBool::new(false);
static ARTIFACT_STREAM_SOCKET_LIFECYCLE_SNAPSHOT_FROZEN: AtomicBool = AtomicBool::new(false);
static ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_FROZEN: AtomicBool =
    AtomicBool::new(false);
static ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_PENDING: AtomicBool =
    AtomicBool::new(false);
static ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_INVALIDATED: AtomicBool = AtomicBool::new(false);
static ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_INVALIDATION_PENDING: AtomicBool =
    AtomicBool::new(false);
static ARTIFACT_STREAM_EVIDENCE_SNAPSHOT_PENDING: AtomicBool = AtomicBool::new(false);
static ARTIFACT_STREAM_LAST_SOCKET_RECEIPT_BUNDLE: Mutex<RetainedSocketReceiptBundle> =
    Mutex::new(RetainedSocketReceiptBundle::EMPTY);
static ARTIFACT_STREAM_LAST_SOCKET_REQUEST_CONSUMED_BUNDLE: Mutex<
    RetainedSocketRequestConsumedBundle,
> = Mutex::new(RetainedSocketRequestConsumedBundle::EMPTY);
static ARTIFACT_STREAM_TCP_REQUEST_CONSUMED_WINDOW: Mutex<RetainedTcpRequestConsumedWindow> =
    Mutex::new(RetainedTcpRequestConsumedWindow::EMPTY);
static ARTIFACT_STREAM_LAST_BACKPRESSURE_REPORT: Mutex<Option<NetworkBackpressureReportV1>> =
    Mutex::new(None);
static ARTIFACT_STREAM_BACKPRESSURE_REPORT_FLUSHED: AtomicBool = AtomicBool::new(false);
static ARTIFACT_STREAM_BACKPRESSURE_SNAPSHOT_FROZEN: AtomicBool = AtomicBool::new(false);
static ARTIFACT_STREAM_HANDOFF_BUFFER: ArtifactStreamHandoffBuffer<
    NETWORKOS_ARTIFACT_STREAM_HANDOFF_BUFFER_SIZE,
> = ArtifactStreamHandoffBuffer(UnsafeCell::new(
    [0u8; NETWORKOS_ARTIFACT_STREAM_HANDOFF_BUFFER_SIZE],
));
static ARTIFACT_STREAM_HANDOFF_LEN: AtomicUsize = AtomicUsize::new(0);
static ARTIFACT_STREAM_DOORBELL_BLOCKED_DIAGNOSTIC_PUBLISHED: AtomicBool = AtomicBool::new(false);

#[derive(Clone, Copy)]
struct ArtifactStreamDoorbellPair {
    stream: Capability,
    ack: Capability,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ArtifactStreamDoorbellPairError {
    PairAtomicCreateUnavailable,
}

#[derive(Clone, Copy)]
struct RetainedSocketReceiptBundle {
    default_open: Option<NetworkSocketReceiptV1>,
    namespaced_open: Option<NetworkSocketReceiptV1>,
    send: Option<NetworkSocketReceiptV1>,
    recv: Option<NetworkSocketReceiptV1>,
    close: Option<NetworkSocketReceiptV1>,
    negative_send: Option<NetworkSocketReceiptV1>,
}

impl RetainedSocketReceiptBundle {
    const EMPTY: Self = Self {
        default_open: None,
        namespaced_open: None,
        send: None,
        recv: None,
        close: None,
        negative_send: None,
    };

    fn as_reemit_list(&self) -> [Option<NetworkSocketReceiptV1>; 6] {
        [
            self.default_open,
            self.namespaced_open,
            self.send,
            self.recv,
            self.close,
            self.negative_send,
        ]
    }
}

#[derive(Clone, Copy)]
struct RetainedSocketRequestConsumedBundle {
    tcp_close: Option<NetworkSocketRequestConsumedV1>,
    open: Option<NetworkSocketRequestConsumedV1>,
    send: Option<NetworkSocketRequestConsumedV1>,
    recv: Option<NetworkSocketRequestConsumedV1>,
    close: Option<NetworkSocketRequestConsumedV1>,
    non_app_tcp_open: Option<NetworkSocketRequestConsumedV1>,
    non_app_tcp_send: Option<NetworkSocketRequestConsumedV1>,
    non_app_tcp_recv: Option<NetworkSocketRequestConsumedV1>,
    non_app_tcp_close: Option<NetworkSocketRequestConsumedV1>,
}

#[derive(Clone, Copy, Default)]
struct RetainedArtifactEvidenceFlush {
    any_emitted: bool,
    tcp_events_complete: bool,
}

impl RetainedSocketRequestConsumedBundle {
    const EMPTY: Self = Self {
        tcp_close: None,
        open: None,
        send: None,
        recv: None,
        close: None,
        non_app_tcp_open: None,
        non_app_tcp_send: None,
        non_app_tcp_recv: None,
        non_app_tcp_close: None,
    };

    fn as_reemit_list(
        &self,
        tcp: [Option<NetworkSocketRequestConsumedV1>; 6],
    ) -> [Option<NetworkSocketRequestConsumedV1>; 15] {
        [
            tcp[0],
            tcp[1],
            tcp[2],
            self.tcp_close,
            self.open,
            self.send,
            self.recv,
            self.close,
            self.non_app_tcp_open,
            self.non_app_tcp_send,
            self.non_app_tcp_recv,
            self.non_app_tcp_close,
            tcp[3],
            tcp[4],
            tcp[5],
        ]
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TcpRequestConsumedObservation {
    Retained { lineage_index: usize },
    Replaced { lineage_index: usize },
    Completed { lineage_index: usize },
    Rejected,
    PidReuseRejected,
    CapacityRejected,
}

#[derive(Clone, Copy)]
struct RetainedTcpRequestConsumedLineage {
    open_consumed: Option<NetworkSocketRequestConsumedV1>,
    open_receipt: Option<NetworkSocketReceiptV1>,
    send_consumed: Option<NetworkSocketRequestConsumedV1>,
    send_receipt: Option<NetworkSocketReceiptV1>,
    recv_consumed: Option<NetworkSocketRequestConsumedV1>,
    recv_receipt: Option<NetworkSocketReceiptV1>,
    completion_snapshot_announced: bool,
}

impl RetainedTcpRequestConsumedLineage {
    const EMPTY: Self = Self {
        open_consumed: None,
        open_receipt: None,
        send_consumed: None,
        send_receipt: None,
        recv_consumed: None,
        recv_receipt: None,
        completion_snapshot_announced: false,
    };

    fn client_pid(&self) -> Option<u32> {
        self.open_consumed.map(|event| event.client_pid)
    }

    fn namespace_id(&self) -> Option<u32> {
        self.open_consumed.map(|event| event.namespace_id)
    }

    fn bound_socket_id(&self) -> Option<u32> {
        self.open_receipt.map(|event| event.socket_id)
    }

    fn is_complete(&self) -> bool {
        self.open_consumed.is_some()
            && self.open_receipt.is_some()
            && self.send_consumed.is_some()
            && self.send_receipt.is_some()
            && self.recv_consumed.is_some()
            && self.recv_receipt.is_some()
    }

    fn request_events(&self) -> [Option<NetworkSocketRequestConsumedV1>; 3] {
        [self.open_consumed, self.send_consumed, self.recv_consumed]
    }

    fn receipt_events(&self) -> [Option<NetworkSocketReceiptV1>; 3] {
        [self.open_receipt, self.send_receipt, self.recv_receipt]
    }

    fn contains_consumed(&self, event: &NetworkSocketRequestConsumedV1) -> bool {
        self.request_events()
            .iter()
            .flatten()
            .any(|retained| retained == event)
    }

    fn contains_receipt(&self, event: &NetworkSocketReceiptV1) -> bool {
        self.receipt_events()
            .iter()
            .flatten()
            .any(|retained| retained == event)
    }
}

#[derive(Clone, Copy)]
struct RetainedTcpRequestConsumedWindow {
    lineages: [RetainedTcpRequestConsumedLineage;
        ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_MAX_LINEAGES],
}

impl RetainedTcpRequestConsumedWindow {
    const EMPTY: Self = Self {
        lineages: [RetainedTcpRequestConsumedLineage::EMPTY;
            ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_MAX_LINEAGES],
    };

    fn request_events(&self) -> [Option<NetworkSocketRequestConsumedV1>; 6] {
        let first = self.lineages[0].request_events();
        let second = self.lineages[1].request_events();
        [
            first[0], first[1], first[2], second[0], second[1], second[2],
        ]
    }

    fn receipt_events(&self) -> [Option<NetworkSocketReceiptV1>; 6] {
        let first = self.lineages[0].receipt_events();
        let second = self.lineages[1].receipt_events();
        [
            first[0], first[1], first[2], second[0], second[1], second[2],
        ]
    }

    fn complete_count(&self) -> usize {
        self.lineages
            .iter()
            .filter(|lineage| lineage.is_complete())
            .count()
    }

    fn all_complete(&self) -> bool {
        self.complete_count() == ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_MAX_LINEAGES
    }

    fn remaining_completion_snapshot_slots(&self) -> usize {
        self.lineages
            .iter()
            .filter(|lineage| !lineage.completion_snapshot_announced)
            .count()
    }

    fn contains_consumed(&self, event: &NetworkSocketRequestConsumedV1) -> bool {
        self.lineages
            .iter()
            .any(|lineage| lineage.contains_consumed(event))
    }

    fn contains_completed_consumed(&self, event: &NetworkSocketRequestConsumedV1) -> bool {
        self.lineages
            .iter()
            .any(|lineage| lineage.is_complete() && lineage.contains_consumed(event))
    }

    fn contains_completed_receipt(&self, event: &NetworkSocketReceiptV1) -> bool {
        self.lineages
            .iter()
            .any(|lineage| lineage.is_complete() && lineage.contains_receipt(event))
    }

    fn observe_consumed(
        &mut self,
        event: &NetworkSocketRequestConsumedV1,
    ) -> TcpRequestConsumedObservation {
        if event.slot_index != abi::net::NET_XCHAN_V1_SLOT_USER_APP as u32 || event.client_pid == 0
        {
            return TcpRequestConsumedObservation::Rejected;
        }
        match NetSockOpcode::from_raw(event.opcode) {
            Some(NetSockOpcode::TcpOpen | NetSockOpcode::TcpOpen6) => {
                // A full PID may own only one retained lineage until the host has
                // ACKed the complete two-lineage window. Duplicate open witnesses
                // and PID reuse therefore cannot replace the original boundary.
                if let Some(retained) = self
                    .lineages
                    .iter()
                    .find(|lineage| lineage.client_pid() == Some(event.client_pid))
                {
                    let exact_duplicate = retained.open_consumed.is_some_and(|open| {
                        open.namespace_id == event.namespace_id
                            && open.opcode == event.opcode
                            && open.req_id == event.req_id
                            && open.trace_id == event.trace_id
                    });
                    return if exact_duplicate {
                        TcpRequestConsumedObservation::Rejected
                    } else {
                        TcpRequestConsumedObservation::PidReuseRejected
                    };
                }
                let Some(lineage_index) = self
                    .lineages
                    .iter()
                    .position(|lineage| lineage.open_consumed.is_none())
                else {
                    return TcpRequestConsumedObservation::CapacityRejected;
                };
                self.lineages[lineage_index].open_consumed = Some(*event);
                TcpRequestConsumedObservation::Retained { lineage_index }
            }
            Some(NetSockOpcode::TcpSend) => {
                let Some(lineage_index) = self.lineage_index_for_bound_socket(event) else {
                    return TcpRequestConsumedObservation::Rejected;
                };
                let lineage = &mut self.lineages[lineage_index];
                let previous_sequence = lineage
                    .send_consumed
                    .or(lineage.open_consumed)
                    .map(|previous| previous.sequence)
                    .unwrap_or(u64::MAX);
                if lineage.open_receipt.is_none()
                    || lineage.send_receipt.is_some()
                    || event.sequence <= previous_sequence
                {
                    return TcpRequestConsumedObservation::Rejected;
                }
                let replaced = lineage.send_consumed.is_some();
                lineage.send_consumed = Some(*event);
                lineage.recv_consumed = None;
                lineage.recv_receipt = None;
                if replaced {
                    TcpRequestConsumedObservation::Replaced { lineage_index }
                } else {
                    TcpRequestConsumedObservation::Retained { lineage_index }
                }
            }
            Some(NetSockOpcode::TcpRecv | NetSockOpcode::TcpRecvWait) => {
                let Some(lineage_index) = self.lineage_index_for_bound_socket(event) else {
                    return TcpRequestConsumedObservation::Rejected;
                };
                let lineage = &mut self.lineages[lineage_index];
                let previous_sequence = lineage
                    .recv_consumed
                    .or(lineage.send_consumed)
                    .map(|previous| previous.sequence)
                    .unwrap_or(u64::MAX);
                if lineage.send_receipt.is_none()
                    || lineage.recv_receipt.is_some()
                    || event.sequence <= previous_sequence
                {
                    return TcpRequestConsumedObservation::Rejected;
                }
                let replaced = lineage.recv_consumed.is_some();
                lineage.recv_consumed = Some(*event);
                if replaced {
                    TcpRequestConsumedObservation::Replaced { lineage_index }
                } else {
                    TcpRequestConsumedObservation::Retained { lineage_index }
                }
            }
            _ => TcpRequestConsumedObservation::Rejected,
        }
    }

    fn observe_receipt(&mut self, event: &NetworkSocketReceiptV1) -> TcpRequestConsumedObservation {
        if event.errno != 0 {
            return TcpRequestConsumedObservation::Rejected;
        }
        match NetSockOpcode::from_raw(event.opcode) {
            Some(NetSockOpcode::TcpOpen | NetSockOpcode::TcpOpen6) => {
                if event.phase != NETWORK_SOCKET_RECEIPT_PHASE_OPEN {
                    return TcpRequestConsumedObservation::Rejected;
                }
                let Some(lineage_index) = self.unique_lineage_index(|lineage| {
                    lineage.open_receipt.is_none()
                        && lineage.open_consumed.is_some_and(|consumed| {
                            consumed.namespace_id == event.namespace_id
                                && consumed.req_id == event.req_id
                                && consumed.trace_id == event.trace_id
                                && consumed.opcode == event.opcode
                                && (consumed.socket_id == 0
                                    || consumed.socket_id == event.socket_id)
                        })
                }) else {
                    return TcpRequestConsumedObservation::Rejected;
                };
                if event.socket_id == 0 {
                    return TcpRequestConsumedObservation::Rejected;
                }
                self.lineages[lineage_index].open_receipt = Some(*event);
                TcpRequestConsumedObservation::Retained { lineage_index }
            }
            Some(NetSockOpcode::TcpSend) => {
                if event.phase != NETWORK_SOCKET_RECEIPT_PHASE_SEND {
                    return TcpRequestConsumedObservation::Rejected;
                }
                let Some(lineage_index) = self.unique_lineage_index(|lineage| {
                    lineage.send_receipt.is_none()
                        && lineage.send_consumed.is_some_and(|consumed| {
                            receipt_matches_consumed(event, &consumed)
                                && lineage
                                    .open_receipt
                                    .is_some_and(|open| event.sequence > open.sequence)
                        })
                }) else {
                    return TcpRequestConsumedObservation::Rejected;
                };
                self.lineages[lineage_index].send_receipt = Some(*event);
                TcpRequestConsumedObservation::Retained { lineage_index }
            }
            Some(NetSockOpcode::TcpRecv | NetSockOpcode::TcpRecvWait) => {
                if event.phase != NETWORK_SOCKET_RECEIPT_PHASE_RECV || event.payload_len == 0 {
                    return TcpRequestConsumedObservation::Rejected;
                }
                let Some(lineage_index) = self.unique_lineage_index(|lineage| {
                    lineage.recv_receipt.is_none()
                        && lineage.recv_consumed.is_some_and(|consumed| {
                            receipt_matches_consumed(event, &consumed)
                                && lineage
                                    .send_receipt
                                    .is_some_and(|send| event.sequence > send.sequence)
                        })
                }) else {
                    return TcpRequestConsumedObservation::Rejected;
                };
                self.lineages[lineage_index].recv_receipt = Some(*event);
                TcpRequestConsumedObservation::Completed { lineage_index }
            }
            _ => TcpRequestConsumedObservation::Rejected,
        }
    }

    fn lineage_index_for_bound_socket(
        &self,
        event: &NetworkSocketRequestConsumedV1,
    ) -> Option<usize> {
        self.lineages.iter().position(|lineage| {
            lineage.client_pid() == Some(event.client_pid)
                && lineage.namespace_id() == Some(event.namespace_id)
                && lineage.bound_socket_id() == Some(event.socket_id)
        })
    }

    fn unique_lineage_index(
        &self,
        mut predicate: impl FnMut(&RetainedTcpRequestConsumedLineage) -> bool,
    ) -> Option<usize> {
        let mut matching = self
            .lineages
            .iter()
            .enumerate()
            .filter_map(|(index, lineage)| predicate(lineage).then_some(index));
        let first = matching.next()?;
        matching.next().is_none().then_some(first)
    }

    fn note_completed_receipt(&mut self, event: &NetworkSocketReceiptV1) -> bool {
        let Some(lineage) = self.lineages.iter_mut().find(|lineage| {
            lineage.is_complete()
                && !lineage.completion_snapshot_announced
                && lineage.contains_receipt(event)
                && lineage.recv_receipt == Some(*event)
        }) else {
            return false;
        };
        lineage.completion_snapshot_announced = true;
        true
    }
}

fn receipt_matches_consumed(
    receipt: &NetworkSocketReceiptV1,
    consumed: &NetworkSocketRequestConsumedV1,
) -> bool {
    receipt.namespace_id == consumed.namespace_id
        && receipt.socket_id == consumed.socket_id
        && receipt.opcode == consumed.opcode
        && receipt.req_id == consumed.req_id
        && receipt.trace_id == consumed.trace_id
}

#[cfg(test)]
static NETWORKOS_TRACE_TEST_LOCK: Mutex<()> = Mutex::new(());

#[cfg(test)]
fn with_networkos_trace_test_lock<T>(f: impl FnOnce() -> T) -> T {
    let _guard = NETWORKOS_TRACE_TEST_LOCK.lock();
    f()
}

#[cfg(not(test))]
fn with_networkos_trace_test_lock<T>(f: impl FnOnce() -> T) -> T {
    f()
}

fn init() -> Result<(), KlogEmitError> {
    if INIT.load(Ordering::Acquire) {
        return Ok(());
    }
    let mut slot = RING.lock();
    if slot.is_some() {
        INIT.store(true, Ordering::Release);
        return Ok(());
    }
    unsafe {
        let ring = KlogRing::init_v2_with_frozen_chunks(
            (*BUFFER.0.get()).as_mut_slice(),
            (*FROZEN_BUFFER.0.get()).as_mut_slice(),
            NETWORKOS_KLOG2_BUFFER_SIZE,
            ActorId::NetworkOS as u32,
            KlogProducerKind::NetworkOS,
            0,
        )?;
        *slot = Some(ring);
    }
    INIT.store(true, Ordering::Release);
    Ok(())
}

#[inline(always)]
fn with_ring<T>(f: impl FnOnce(&mut KlogRing<'static>) -> T) -> Option<T> {
    if !INIT.load(Ordering::Relaxed) {
        let _ = init();
    }
    if !INIT.load(Ordering::Acquire) {
        return None;
    }
    let mut slot = RING.lock();
    slot.as_mut().map(f)
}

fn artifact_stream_record_ring_base() -> usize {
    unsafe { (*ARTIFACT_STREAM_RECORD_RING.0.get()).as_mut_ptr() as usize }
}

fn artifact_stream_record_ring_ready() -> bool {
    if !ARTIFACT_STREAM_RECORD_RING_INIT.load(Ordering::Acquire) {
        let base = artifact_stream_record_ring_base();
        if init_artifact_stream_shared_ring(base, NETWORKOS_ARTIFACT_STREAM_RECORD_RING_SIZE)
            .is_err()
        {
            return false;
        }
        ARTIFACT_STREAM_RECORD_SEQ.store(1, Ordering::Release);
        ARTIFACT_STREAM_RECORD_RING_INIT.store(true, Ordering::Release);
    }
    shared_ring_ready(artifact_stream_record_ring_base())
}

fn artifact_stream_next_record_seq() -> u64 {
    ARTIFACT_STREAM_RECORD_SEQ.fetch_add(1, Ordering::Relaxed) as u64
}

fn artifact_stream_push_descriptor_record(descriptor: &ArtifactStreamDescriptorV1) -> bool {
    if !artifact_stream_record_ring_ready() {
        return false;
    }
    push_artifact_stream_descriptor_record(
        artifact_stream_record_ring_base(),
        artifact_stream_next_record_seq(),
        descriptor,
    )
    .is_ok()
}

fn artifact_stream_push_frame_record(frame: &ArtifactChunkFrameV1) -> bool {
    if !artifact_stream_record_ring_ready() {
        return false;
    }
    push_artifact_stream_frame_record(
        artifact_stream_record_ring_base(),
        artifact_stream_next_record_seq(),
        frame,
    )
    .is_ok()
}

fn artifact_stream_ack_record_ring_base() -> usize {
    unsafe { (*ARTIFACT_STREAM_ACK_RECORD_RING.0.get()).as_mut_ptr() as usize }
}

fn artifact_stream_ack_record_ring_ready() -> bool {
    if !ARTIFACT_STREAM_ACK_RECORD_RING_INIT.load(Ordering::Acquire) {
        let base = artifact_stream_ack_record_ring_base();
        if init_artifact_stream_shared_ring(base, NETWORKOS_ARTIFACT_STREAM_RECORD_RING_SIZE)
            .is_err()
        {
            return false;
        }
        ARTIFACT_STREAM_ACK_RECORD_RING_INIT.store(true, Ordering::Release);
    }
    shared_ring_ready(artifact_stream_ack_record_ring_base())
}

fn artifact_stream_record_ring_drop_count() -> u32 {
    if !artifact_stream_record_ring_ready() {
        return 0;
    }
    shared_ring_drops_total(artifact_stream_record_ring_base())
}

fn artifact_stream_ack_record_ring_drop_count() -> u32 {
    if !artifact_stream_ack_record_ring_ready() {
        return 0;
    }
    shared_ring_drops_total(artifact_stream_ack_record_ring_base())
}

fn artifact_stream_record_ring_invalid_count() -> u32 {
    if !artifact_stream_record_ring_ready() {
        return 0;
    }
    shared_ring_invalid_records_total(artifact_stream_record_ring_base())
}

fn artifact_stream_ack_record_ring_invalid_count() -> u32 {
    if !artifact_stream_ack_record_ring_ready() {
        return 0;
    }
    shared_ring_invalid_records_total(artifact_stream_ack_record_ring_base())
}

#[cfg(test)]
fn artifact_stream_id_for_doorbell_pair(pair: ArtifactStreamDoorbellPair) -> TraceId128 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.networkos.klog2.artifact_stream.v2\0");
    hasher.update(spawn_policy::NETWORKOS_PID.to_le_bytes());
    hasher.update(pair.stream.res_id.to_le_bytes());
    hasher.update(pair.stream.rights.to_le_bytes());
    hasher.update(pair.stream.mac.to_le_bytes());
    hasher.update(pair.ack.res_id.to_le_bytes());
    hasher.update(pair.ack.rights.to_le_bytes());
    hasher.update(pair.ack.mac.to_le_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 16];
    bytes.copy_from_slice(&digest[..16]);
    TraceId128::from_bytes(bytes)
}

fn artifact_stream_frozen_ring_base() -> usize {
    unsafe { (*FROZEN_BUFFER.0.get()).as_mut_slice().as_ptr() as usize }
}

fn persist_artifact_stream_handoff_lines(lines: &[&[u8]]) -> usize {
    let mut offset = 0usize;
    unsafe {
        let buffer = (*ARTIFACT_STREAM_HANDOFF_BUFFER.0.get()).as_mut_ptr();
        for index in 0..NETWORKOS_ARTIFACT_STREAM_HANDOFF_BUFFER_SIZE {
            ptr::write_volatile(buffer.add(index), 0);
        }
        'write: for line in lines {
            for &byte in *line {
                if offset >= NETWORKOS_ARTIFACT_STREAM_HANDOFF_BUFFER_SIZE.saturating_sub(1) {
                    break 'write;
                }
                ptr::write_volatile(buffer.add(offset), byte);
                offset = offset.saturating_add(1);
            }
            if offset >= NETWORKOS_ARTIFACT_STREAM_HANDOFF_BUFFER_SIZE {
                break;
            }
            ptr::write_volatile(buffer.add(offset), b'\n');
            offset = offset.saturating_add(1);
        }
    }
    ARTIFACT_STREAM_HANDOFF_LEN.store(offset, Ordering::Release);
    offset
}

fn artifact_stream_trace_id_as_u128(stream_id: TraceId128) -> u128 {
    u128::from_be_bytes(stream_id.0)
}

#[cfg(not(test))]
fn artifact_stream_doorbell_pair_exact()
-> Result<ArtifactStreamDoorbellPair, ArtifactStreamDoorbellPairError> {
    // `event_create` is single-resource publication. Without a typed EventTx
    // destroy/rollback or pair-atomic create contract, creating the first
    // endpoint can leak it when the second creation fails. Fail closed before
    // the first syscall; generic revoke does not satisfy EventTx custody.
    Err(ArtifactStreamDoorbellPairError::PairAtomicCreateUnavailable)
}

#[cfg(test)]
fn artifact_stream_doorbell_pair_exact()
-> Result<ArtifactStreamDoorbellPair, ArtifactStreamDoorbellPairError> {
    let rights = (Rights::R | Rights::W | Rights::S).bits();
    Ok(ArtifactStreamDoorbellPair {
        stream: Capability {
            res_id: NETWORKOS_ARTIFACT_STREAM_DOORBELL_RES_ID,
            rights,
            mac: 0x4e45_5402,
        },
        ack: Capability {
            res_id: NETWORKOS_ARTIFACT_STREAM_ACK_DOORBELL_RES_ID,
            rights,
            mac: 0x4e45_5403,
        },
    })
}

fn artifact_stream_doorbell_pair() -> Option<ArtifactStreamDoorbellPair> {
    match artifact_stream_doorbell_pair_exact() {
        Ok(pair) => Some(pair),
        Err(error) => {
            if !ARTIFACT_STREAM_DOORBELL_BLOCKED_DIAGNOSTIC_PUBLISHED.swap(true, Ordering::AcqRel) {
                let _ = persist_artifact_stream_handoff_lines(&[
                    artifact_stream_doorbell_pair_error_diagnostic(error),
                ]);
            }
            None
        }
    }
}

fn artifact_stream_doorbell_pair_error_diagnostic(
    error: ArtifactStreamDoorbellPairError,
) -> &'static [u8] {
    match error {
        ArtifactStreamDoorbellPairError::PairAtomicCreateUnavailable => {
            NETWORKOS_ARTIFACT_STREAM_DOORBELL_BLOCKED_DIAGNOSTIC_V1
        }
    }
}

fn artifact_stream_doorbell_pair_has_authority(pair: ArtifactStreamDoorbellPair) -> bool {
    pair.stream.res_id != 0
        && pair.stream.rights != 0
        && pair.stream.mac != 0
        && pair.ack.res_id != 0
        && pair.ack.rights != 0
        && pair.ack.mac != 0
        && pair.stream.res_id != pair.ack.res_id
}

fn artifact_stream_descriptor_for_ring(ring: &KlogRing<'_>) -> Option<ArtifactStreamDescriptorV1> {
    #[cfg(not(test))]
    {
        let _ = ring;
        let _ = artifact_stream_doorbell_pair();
        // Phase 4 intentionally has no production ring authority.  A
        // descriptor becomes constructible only after Phase 5 supplies the
        // typed protected-ring receipt; a GenericFs resource ID is never a
        // compatibility substitute.
        None
    }
    #[cfg(test)]
    {
        artifact_stream_descriptor_for_ring_with_pair(ring, artifact_stream_doorbell_pair())
    }
}

#[cfg(test)]
fn artifact_stream_descriptor_for_ring_with_pair(
    ring: &KlogRing<'_>,
    doorbells: Option<ArtifactStreamDoorbellPair>,
) -> Option<ArtifactStreamDescriptorV1> {
    let doorbells = doorbells?;
    if !artifact_stream_doorbell_pair_has_authority(doorbells) {
        return None;
    }
    let mut descriptor = ArtifactStreamDescriptorV1 {
        schema_version: NETWORKOS_ARTIFACT_STREAM_SCHEMA_VERSION,
        flags: 0,
        stream_id: artifact_stream_id_for_doorbell_pair(doorbells),
        producer_id: spawn_policy::NETWORKOS_PID,
        producer_kind: KlogProducerKind::NetworkOS as u16,
        chunk_size: NETWORKOS_KLOG2_BUFFER_SIZE as u32,
        ring_base_res_id: NETWORKOS_ARTIFACT_STREAM_RING_RES_ID,
        ring_len: NETWORKOS_KLOG2_FROZEN_BUFFER_SIZE as u32,
        doorbell_res_id: doorbells.stream.res_id,
        ack_doorbell_res_id: doorbells.ack.res_id,
        chunk_seq_start: ring.chunk_seq(),
        max_inflight_chunks: NETWORKOS_ARTIFACT_STREAM_MAX_INFLIGHT,
        max_fragment_bytes: NETWORKOS_KLOG2_BUFFER_SIZE.min(u16::MAX as usize) as u16,
        xchan2_lane: XChan2LaneId::ArtifactStream.as_raw(),
        xchan2_reserved: 0,
        xchan2_ring_magic: KLOG2_ARTIFACT_STREAM_RING_MAGIC,
        xchan2_ring_version: KLOG2_ARTIFACT_STREAM_RING_VERSION_V1,
        descriptor_digest: Digest256::zero(),
    };
    descriptor.descriptor_digest =
        Digest256::from_bytes(artifact_stream_descriptor_digest(&descriptor));
    Some(descriptor)
}

#[cfg(test)]
fn artifact_stream_descriptor_digest(descriptor: &ArtifactStreamDescriptorV1) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.artifact_stream.descriptor.v1\0");
    hasher.update(descriptor.schema_version.to_le_bytes());
    hasher.update(descriptor.flags.to_le_bytes());
    hasher.update(descriptor.stream_id.0);
    hasher.update(descriptor.producer_id.to_le_bytes());
    hasher.update(descriptor.producer_kind.to_le_bytes());
    hasher.update(descriptor.chunk_size.to_le_bytes());
    hasher.update(descriptor.ring_base_res_id.to_le_bytes());
    hasher.update(descriptor.ring_len.to_le_bytes());
    hasher.update(descriptor.doorbell_res_id.to_le_bytes());
    hasher.update(descriptor.ack_doorbell_res_id.to_le_bytes());
    hasher.update(descriptor.chunk_seq_start.to_le_bytes());
    hasher.update(descriptor.max_inflight_chunks.to_le_bytes());
    hasher.update(descriptor.max_fragment_bytes.to_le_bytes());
    hasher.update(descriptor.xchan2_lane.to_le_bytes());
    hasher.update(descriptor.xchan2_reserved.to_le_bytes());
    hasher.update(descriptor.xchan2_ring_magic.to_le_bytes());
    hasher.update(descriptor.xchan2_ring_version.to_le_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&digest[..]);
    bytes
}

fn artifact_stream_endpoint_authority_for_descriptor(
    descriptor: &ArtifactStreamDescriptorV1,
) -> Option<(XChan2EndpointV2, XChan2EndpointV2)> {
    let pair = artifact_stream_doorbell_pair()?;
    if !artifact_stream_doorbell_pair_has_authority(pair) {
        return None;
    }
    let stream = artifact_stream_endpoint_v2(XChan2EndpointV2Binding {
        trace_id: artifact_stream_trace_id_as_u128(descriptor.stream_id),
        doorbell_res_id: pair.stream.res_id,
        doorbell_rights: pair.stream.rights,
        doorbell_mac: pair.stream.mac,
        lease_res_id: pair.ack.res_id,
        lease_epoch: eventtx::event_id_of(&pair.ack).max(1) as u64,
        lease_expiry_tick: 0,
        ring_base_uva: artifact_stream_frozen_ring_base() as u64,
        ring_len: descriptor.ring_len,
        max_inflight: descriptor.max_inflight_chunks as u32,
    });
    let ack = artifact_stream_endpoint_v2(XChan2EndpointV2Binding {
        trace_id: artifact_stream_trace_id_as_u128(descriptor.stream_id),
        doorbell_res_id: pair.ack.res_id,
        doorbell_rights: pair.ack.rights,
        doorbell_mac: pair.ack.mac,
        lease_res_id: pair.stream.res_id,
        lease_epoch: eventtx::event_id_of(&pair.stream).max(1) as u64,
        lease_expiry_tick: 0,
        ring_base_uva: artifact_stream_ack_record_ring_base() as u64,
        ring_len: NETWORKOS_ARTIFACT_STREAM_RECORD_RING_SIZE as u32,
        max_inflight: descriptor.max_inflight_chunks as u32,
    });
    validate_primary_xchan2_transport_authority(descriptor, stream, ack, 0).ok()?;
    Some((stream, ack))
}

fn emit_artifact_stream_status_line(
    ring: &KlogRing<'_>,
    descriptor: &ArtifactStreamDescriptorV1,
) -> Result<(), &'static str> {
    let (stream_endpoint, ack_endpoint) =
        artifact_stream_endpoint_authority_for_descriptor(descriptor)
            .ok_or("endpoint_authority_unavailable")?;
    let shared_pa = artifact_stream_first_physical_page(
        artifact_stream_record_ring_base(),
        NETWORKOS_ARTIFACT_STREAM_RECORD_RING_SIZE,
    )
    .ok_or("shared_record_ring_physical_page_missing")?;
    let ack_pa = artifact_stream_first_physical_page(
        artifact_stream_ack_record_ring_base(),
        NETWORKOS_ARTIFACT_STREAM_RECORD_RING_SIZE,
    )
    .ok_or("ack_record_ring_physical_page_missing")?;
    let (stream_ring_pa, stream_ring_page_count) = artifact_stream_physical_span_if_contiguous(
        artifact_stream_frozen_ring_base(),
        descriptor.ring_len as usize,
    )
    .ok_or("stream_ring_physical_span_missing")?;

    let mut line = heapless::String::<1024>::new();
    let status = ring.artifact_stream_status();
    write!(
        line,
        "{{\"schema\":\"kagiroi.networkos.klog2.artifact_stream_status.v1\",\"marker\":\"networkos.klog2.xchan2.artifact_stream\",\"role\":\"control_plane\",\"acceptance_eligible\":false,\"accepted\":true,\"producer_id\":{},\"producer_kind\":{},\"stream_id\":\"",
        descriptor.producer_id, descriptor.producer_kind,
    )
    .map_err(|_| "status_line_overflow")?;
    write_hex(&mut line, &descriptor.stream_id.0).map_err(|_| "status_line_overflow")?;
    write!(
        line,
        "\",\"chunk_seq_start\":{},\"active_chunk_seq\":{},\"frozen_chunk_count\":{},\"complete\":{},\"invalidated\":{},\"invalidation_reason\":\"{}\",\"stream_ring_len\":{},\"stream_ring_page_count\":{},\"stream_ring_physical_pages\":[{{\"index\":0,\"pa\":\"0x{:x}\",\"bytes\":{}}}],\"ack_record_ring_len\":{},\"shared_record_ring_len\":{},\"shared_record_ring_physical_pages\":[{{\"index\":0,\"pa\":\"0x{:x}\"}}],\"ack_record_ring_physical_pages\":[{{\"index\":0,\"pa\":\"0x{:x}\"}}],\"max_inflight_chunks\":{},\"record_drops\":{},\"record_invalid_records\":{},\"ack_record_drops\":{},\"ack_record_invalid_records\":{}}}",
        descriptor.chunk_seq_start,
        status.active_chunk_seq,
        status.frozen_chunk_count,
        if status.complete { "true" } else { "false" },
        if status.invalidated { "true" } else { "false" },
        status.invalidation_reason.as_str(),
        descriptor.ring_len,
        stream_ring_page_count,
        stream_ring_pa,
        descriptor.ring_len,
        NETWORKOS_ARTIFACT_STREAM_RECORD_RING_SIZE,
        NETWORKOS_ARTIFACT_STREAM_RECORD_RING_SIZE,
        shared_pa,
        ack_pa,
        descriptor.max_inflight_chunks,
        artifact_stream_record_ring_drop_count(),
        artifact_stream_record_ring_invalid_count(),
        artifact_stream_ack_record_ring_drop_count(),
        artifact_stream_ack_record_ring_invalid_count(),
    )
    .map_err(|_| "status_line_overflow")?;

    let mut stream_endpoint_line = heapless::String::<1024>::new();
    write_artifact_stream_endpoint_handoff_line(
        &mut stream_endpoint_line,
        "stream",
        stream_endpoint,
    )
    .ok_or("stream_endpoint_line_overflow")?;
    let mut ack_endpoint_line = heapless::String::<1024>::new();
    write_artifact_stream_endpoint_handoff_line(&mut ack_endpoint_line, "ack", ack_endpoint)
        .ok_or("ack_endpoint_line_overflow")?;

    let _ = persist_artifact_stream_handoff_lines(&[
        line.as_bytes(),
        stream_endpoint_line.as_bytes(),
        ack_endpoint_line.as_bytes(),
    ]);

    #[cfg(not(test))]
    {
        crate::serial_println!("{}", line);
        crate::serial_println!("{}", stream_endpoint_line);
        crate::serial_println!("{}", ack_endpoint_line);
    }
    #[cfg(test)]
    {
        let _ = (line, stream_endpoint_line, ack_endpoint_line);
    }
    Ok(())
}

fn write_artifact_stream_endpoint_handoff_line<const N: usize>(
    line: &mut heapless::String<N>,
    endpoint_role: &str,
    endpoint: XChan2EndpointV2,
) -> Option<()> {
    write!(
        line,
        "{{\"schema\":\"kagiroi.networkos.klog2.artifact_endpoint_v2.v1\",\"marker\":\"networkos.klog2.xchan2.artifact_stream.endpoint_v2\",\"role\":\"control_plane\",\"acceptance_eligible\":false,\"accepted\":true,\"endpoint_role\":\"{}\",\"version\":{},\"lane\":{},\"flags\":{},\"ring_magic\":{},\"ring_version\":{},\"trace_id_hi\":{},\"trace_id_lo\":{},\"doorbell_res_id\":{},\"doorbell_rights\":{},\"doorbell_mac\":{},\"waitset_mask\":{},\"lease_res_id\":{},\"flow_policy\":{},\"lease_epoch\":{},\"lease_expiry_tick\":{},\"ring_base_uva\":{},\"ring_len\":{},\"max_inflight\":{},\"descriptor_hash\":\"",
        endpoint_role,
        endpoint.version,
        endpoint.lane,
        endpoint.flags,
        endpoint.ring_magic,
        endpoint.ring_version,
        endpoint.trace_id_hi,
        endpoint.trace_id_lo,
        endpoint.doorbell_res_id,
        endpoint.doorbell_rights,
        endpoint.doorbell_mac,
        endpoint.waitset_mask,
        endpoint.lease_res_id,
        endpoint.flow_policy,
        endpoint.lease_epoch,
        endpoint.lease_expiry_tick,
        endpoint.ring_base_uva,
        endpoint.ring_len,
        endpoint.max_inflight,
    )
    .ok()?;
    write_hex(line, &endpoint.descriptor_hash).ok()?;
    line.push_str("\"}").ok()?;
    Some(())
}

fn write_hex<const N: usize>(out: &mut heapless::String<N>, bytes: &[u8]) -> core::fmt::Result {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    for byte in bytes {
        out.push(HEX[(byte >> 4) as usize] as char)
            .map_err(|_| core::fmt::Error)?;
        out.push(HEX[(byte & 0x0f) as usize] as char)
            .map_err(|_| core::fmt::Error)?;
    }
    Ok(())
}

fn artifact_stream_first_physical_page(base: usize, len: usize) -> Option<u64> {
    artifact_stream_physical_span_if_contiguous(base, len).map(|(pa, _)| pa)
}

fn artifact_stream_physical_span_if_contiguous(base: usize, len: usize) -> Option<(u64, usize)> {
    let page_base = base & !(NETWORKOS_ARTIFACT_STREAM_HOST_PAGE_SIZE - 1);
    let base_offset = base.saturating_sub(page_base);
    let end = base.saturating_add(len);
    let page_count = end
        .saturating_sub(page_base)
        .div_ceil(NETWORKOS_ARTIFACT_STREAM_HOST_PAGE_SIZE);
    if page_count == 0 || page_count > NETWORKOS_ARTIFACT_STREAM_HOST_PAGE_MAX {
        return None;
    }
    let mut entries = [[0u64; 2]; NETWORKOS_ARTIFACT_STREAM_HOST_PAGE_MAX];
    let written = artifact_stream_record_ring_pte_query(page_base, page_count, &mut entries);
    if written == 0 || entries[0][1] == 0 {
        return None;
    }
    let first_pa = entries[0][1];
    for (index, entry) in entries.iter().enumerate().take(page_count).skip(1) {
        if index >= written || entry[1] == 0 {
            return None;
        }
        let expected =
            first_pa.checked_add((index * NETWORKOS_ARTIFACT_STREAM_HOST_PAGE_SIZE) as u64)?;
        if entry[1] != expected {
            return None;
        }
    }
    let exact_pa = first_pa.checked_add(base_offset as u64)?;
    Some((exact_pa, page_count))
}

#[cfg(not(test))]
fn artifact_stream_record_ring_pte_query(
    page_base: usize,
    page_count: usize,
    entries: &mut [[u64; 2]; NETWORKOS_ARTIFACT_STREAM_HOST_PAGE_MAX],
) -> usize {
    kagiroi_compat_rt::sys_debug_pte_query(page_base, page_count, entries.as_mut_ptr() as usize)
        .unwrap_or(0)
}

#[cfg(test)]
fn artifact_stream_record_ring_pte_query(
    page_base: usize,
    page_count: usize,
    entries: &mut [[u64; 2]; NETWORKOS_ARTIFACT_STREAM_HOST_PAGE_MAX],
) -> usize {
    for (index, entry) in entries.iter_mut().take(page_count).enumerate() {
        *entry = [
            0,
            0x5000_0000
                + page_base as u64
                + (index * NETWORKOS_ARTIFACT_STREAM_HOST_PAGE_SIZE) as u64,
        ];
    }
    page_count
}

pub(crate) fn publish_artifact_stream_tick() -> usize {
    with_networkos_trace_test_lock(publish_artifact_stream_tick_unlocked)
}

fn publish_artifact_stream_tick_unlocked() -> usize {
    with_ring(|ring| publish_artifact_stream_tick_with_ring(ring)).unwrap_or(0)
}

fn publish_artifact_stream_tick_with_ring(ring: &mut KlogRing<'_>) -> usize {
    let mut emitted = 0usize;
    let mut frame_published = false;
    let Some(descriptor) = artifact_stream_descriptor_for_ring(ring) else {
        return 0;
    };
    if !ARTIFACT_STREAM_DESCRIPTOR_PUBLISHED.load(Ordering::Acquire) {
        let _ = ring.emit_pod(
            KlogEventId::ArtifactStreamOpened as u32,
            ActorId::NetworkOS as u32,
            spawn_policy::NETWORKOS_PID,
            descriptor.chunk_seq_start,
            descriptor.chunk_seq_start,
            &descriptor,
        );
        let _ = ring.emit_pod(
            KlogEventId::ArtifactStreamDescriptorVerified as u32,
            ActorId::NetworkOS as u32,
            spawn_policy::NETWORKOS_PID,
            descriptor.chunk_seq_start,
            descriptor.chunk_seq_start,
            &descriptor,
        );
        if artifact_stream_push_descriptor_record(&descriptor) {
            ARTIFACT_STREAM_DESCRIPTOR_PUBLISHED.store(true, Ordering::Release);
            emitted = emitted.saturating_add(1);
        }
    }

    let _ = artifact_stream_ack_record_ring_ready();
    let ack_stats = drain_networkos_artifact_stream_ack_records_into_klog_ring(
        artifact_stream_ack_record_ring_base(),
        ring,
        descriptor.stream_id,
        spawn_policy::NETWORKOS_PID,
    );
    emitted = emitted.saturating_add(ack_stats.accepted_acks as usize);

    let receipt_flush = flush_retained_socket_receipts_for_snapshot(ring);
    if receipt_flush.any_emitted {
        emitted = emitted.saturating_add(1);
    }
    let request_flush = flush_retained_socket_request_consumed_for_snapshot(ring);
    if request_flush.any_emitted {
        emitted = emitted.saturating_add(1);
    }
    if flush_retained_backpressure_report_for_snapshot(ring) {
        emitted = emitted.saturating_add(1);
    }
    let tcp_lineage_flushed =
        receipt_flush.tcp_events_complete && request_flush.tcp_events_complete;
    maybe_freeze_artifact_stream_snapshot(ring, tcp_lineage_flushed);
    if ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_PENDING.load(Ordering::Acquire)
        && ring.frozen_chunk_count() < KLOG2_MAX_FROZEN_CHUNK_SLOTS
    {
        let receipt_flush = flush_retained_socket_receipts_for_snapshot(ring);
        if receipt_flush.any_emitted {
            emitted = emitted.saturating_add(1);
        }
        let request_flush = flush_retained_socket_request_consumed_for_snapshot(ring);
        if request_flush.any_emitted {
            emitted = emitted.saturating_add(1);
        }
        let tcp_lineage_flushed =
            receipt_flush.tcp_events_complete && request_flush.tcp_events_complete;
        maybe_freeze_artifact_stream_snapshot(ring, tcp_lineage_flushed);
    }

    let mut last_published = ARTIFACT_STREAM_LAST_FRAME_CHUNK_SEQ.load(Ordering::Acquire);
    for slot_index in 0..KLOG2_MAX_FROZEN_CHUNK_SLOTS {
        let Some(snapshot) = ring.frozen_chunk_snapshot(slot_index) else {
            continue;
        };
        if last_published != u64::MAX && snapshot.chunk_seq <= last_published {
            continue;
        }
        let Some(frame) = ring.artifact_publish_frame(
            descriptor.stream_id,
            spawn_policy::NETWORKOS_PID,
            snapshot.chunk_seq,
        ) else {
            continue;
        };
        if artifact_stream_push_frame_record(&frame) {
            ARTIFACT_STREAM_LAST_FRAME_CHUNK_SEQ.store(frame.chunk_seq, Ordering::Release);
            last_published = frame.chunk_seq;
            emitted = emitted.saturating_add(1);
            frame_published = true;
            let _ = ring.emit_pod(
                KlogEventId::ArtifactChunkPublished as u32,
                ActorId::NetworkOS as u32,
                spawn_policy::NETWORKOS_PID,
                frame.chunk_seq,
                frame.chunk_seq,
                &frame,
            );
        }
    }
    let status_due = frame_published || !ARTIFACT_STREAM_STATUS_EMITTED.load(Ordering::Acquire);
    if status_due && emit_artifact_stream_status_line(ring, &descriptor).is_ok() {
        ARTIFACT_STREAM_STATUS_EMITTED.store(true, Ordering::Release);
        emitted = emitted.saturating_add(1);
    }
    emitted
}

fn maybe_freeze_artifact_stream_snapshot(ring: &mut KlogRing<'_>, tcp_lineage_flushed: bool) {
    let frozen_chunk_count = ring.frozen_chunk_count();
    if frozen_chunk_count >= KLOG2_MAX_FROZEN_CHUNK_SLOTS {
        return;
    }
    let initial_due = ARTIFACT_STREAM_INITIAL_SNAPSHOT_PENDING.load(Ordering::Acquire);
    let evidence_due = ARTIFACT_STREAM_EVIDENCE_SNAPSHOT_PENDING.load(Ordering::Acquire);
    let tcp_consumed_pending =
        ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_PENDING.load(Ordering::Acquire);
    let evidence_or_tcp_due = evidence_due || tcp_consumed_pending;
    if !initial_due && !evidence_or_tcp_due {
        return;
    }
    if evidence_due
        && !tcp_consumed_pending
        && !ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_FROZEN.load(Ordering::Acquire)
    {
        let remaining_slots = KLOG2_MAX_FROZEN_CHUNK_SLOTS.saturating_sub(frozen_chunk_count);
        let reserved_tcp_slots = reserved_tcp_request_consumed_snapshot_slots();
        if remaining_slots <= reserved_tcp_slots {
            return;
        }
    }
    if ring.freeze_current_chunk_for_artifact_snapshot().is_none() {
        return;
    }
    if initial_due {
        ARTIFACT_STREAM_INITIAL_SNAPSHOT_PENDING.store(false, Ordering::Release);
    }
    if evidence_or_tcp_due {
        let phase_mask = ARTIFACT_STREAM_SOCKET_PHASE_MASK.load(Ordering::Acquire);
        let service_complete = phase_mask & ARTIFACT_STREAM_SOCKET_SERVICE_PROVENANCE_REQUIRED
            == ARTIFACT_STREAM_SOCKET_SERVICE_PROVENANCE_REQUIRED;
        let lifecycle_complete = phase_mask & ARTIFACT_STREAM_SOCKET_LIFECYCLE_REQUIRED
            == ARTIFACT_STREAM_SOCKET_LIFECYCLE_REQUIRED;
        if service_complete {
            ARTIFACT_STREAM_SOCKET_SERVICE_PROVENANCE_SNAPSHOT_FROZEN
                .store(true, Ordering::Release);
        }
        if lifecycle_complete {
            ARTIFACT_STREAM_SOCKET_LIFECYCLE_SNAPSHOT_FROZEN.store(true, Ordering::Release);
            ARTIFACT_STREAM_SOCKET_PHASE_MASK.store(0, Ordering::Release);
        }
        let request_consumed_tcp_complete = ARTIFACT_STREAM_TCP_REQUEST_CONSUMED_WINDOW
            .lock()
            .all_complete()
            && !ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_INVALIDATED.load(Ordering::Acquire);
        if request_consumed_tcp_complete && tcp_lineage_flushed {
            ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_FROZEN
                .store(true, Ordering::Release);
        }
        if tcp_consumed_pending && tcp_lineage_flushed {
            ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_PENDING
                .store(false, Ordering::Release);
        }
        if tcp_consumed_pending && !tcp_lineage_flushed {
            ARTIFACT_STREAM_EVIDENCE_SNAPSHOT_PENDING.store(true, Ordering::Release);
        } else {
            ARTIFACT_STREAM_EVIDENCE_SNAPSHOT_PENDING.store(false, Ordering::Release);
        }
    }
}

#[cfg(test)]
pub(crate) fn artifact_stream_descriptor_published() -> bool {
    ARTIFACT_STREAM_DESCRIPTOR_PUBLISHED.load(Ordering::Acquire)
}

fn drain_networkos_artifact_stream_ack_records_into_klog_ring(
    base_uva: usize,
    ring: &mut KlogRing<'_>,
    expected_stream_id: TraceId128,
    expected_producer_id: u32,
) -> ArtifactStreamAckDrainStats {
    let mut stats = ArtifactStreamAckDrainStats::default();
    if !shared_ring_ready(base_uva) {
        stats.pop_errors = 1;
        stats.last_error = Some("not_ready");
        return stats;
    }

    let mut record = ArtifactStreamRecordV1::default();
    loop {
        match pop_artifact_stream_record(base_uva, &mut record) {
            Ok(()) => {
                stats.records_seen = stats.records_seen.saturating_add(1);
                if record.kind != ArtifactStreamRecordKind::HostAck {
                    stats.skipped_non_ack_records = stats.skipped_non_ack_records.saturating_add(1);
                    continue;
                }
                stats.ack_records = stats.ack_records.saturating_add(1);
                match record.ack() {
                    Ok(ack) => {
                        match ring.artifact_accept_host_ack(
                            ack,
                            expected_stream_id,
                            expected_producer_id,
                        ) {
                            Ok(()) => {
                                stats.accepted_acks = stats.accepted_acks.saturating_add(1);
                                let _ = ring.emit_pod(
                                    KlogEventId::ArtifactChunkAcked as u32,
                                    ActorId::NetworkOS as u32,
                                    spawn_policy::NETWORKOS_PID,
                                    ack.chunk_seq,
                                    ack.chunk_seq,
                                    &ack,
                                );
                                retire_tcp_request_consumed_window_after_host_ack(ring);
                            }
                            Err(err) => {
                                stats.rejected_acks = stats.rejected_acks.saturating_add(1);
                                stats.last_error = Some(err.as_str());
                                let _ = ring.emit_pod(
                                    KlogEventId::ArtifactAckRejected as u32,
                                    ActorId::NetworkOS as u32,
                                    spawn_policy::NETWORKOS_PID,
                                    ack.chunk_seq,
                                    ack.chunk_seq,
                                    &ack,
                                );
                            }
                        }
                    }
                    Err(err) => {
                        stats.decode_errors = stats.decode_errors.saturating_add(1);
                        stats.last_error = Some(artifact_stream_shared_ring_error_name(err));
                    }
                }
            }
            Err(ArtifactStreamSharedRingError::Empty) => break,
            Err(err) => {
                stats.pop_errors = stats.pop_errors.saturating_add(1);
                stats.last_error = Some(artifact_stream_shared_ring_error_name(err));
                if err == ArtifactStreamSharedRingError::NotReady {
                    break;
                }
            }
        }
    }
    stats
}

fn artifact_stream_shared_ring_error_name(err: ArtifactStreamSharedRingError) -> &'static str {
    match err {
        ArtifactStreamSharedRingError::NotReady => "not_ready",
        ArtifactStreamSharedRingError::Empty => "empty",
        ArtifactStreamSharedRingError::Full => "full",
        ArtifactStreamSharedRingError::TooLarge => "too_large",
        ArtifactStreamSharedRingError::InvalidRecord => "invalid_record",
        ArtifactStreamSharedRingError::WrongRecordKind => "wrong_record_kind",
    }
}

pub(crate) fn emit_network_socket_loss(event: KlogEventId, payload: &KlogNetworkSocketLossV1) {
    with_networkos_trace_test_lock(|| emit_network_socket_loss_unlocked(event, payload))
}

fn emit_network_socket_loss_unlocked(event: KlogEventId, payload: &KlogNetworkSocketLossV1) {
    let _ = with_ring(|ring| {
        ring.emit_pod(
            event as u32,
            ActorId::NetworkOS as u32,
            payload.sock_id,
            payload.first_drop_seq,
            payload.reason as u64,
            payload,
        )
    });
}

pub(crate) fn emit_network_socket_receipt(payload: &NetworkSocketReceiptV1) {
    with_networkos_trace_test_lock(|| emit_network_socket_receipt_unlocked(payload))
}

pub(crate) fn emit_network_socket_request_consumed(payload: &NetworkSocketRequestConsumedV1) {
    with_networkos_trace_test_lock(|| {
        emit_network_socket_request_consumed_unlocked(payload);
    })
}

fn emit_network_socket_request_consumed_unlocked(payload: &NetworkSocketRequestConsumedV1) {
    let reemit = retained_socket_request_consumed_for_snapshot(payload);
    let invalidate_stream = ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_INVALIDATION_PENDING
        .swap(false, Ordering::AcqRel);
    let (reemitted, _emitted) = with_ring(|ring| {
        let mut reemitted = false;
        for consumed in reemit.iter().flatten() {
            reemitted |= emit_network_socket_request_consumed_to_ring(ring, consumed);
        }
        let emitted = emit_network_socket_request_consumed_to_ring(ring, payload);
        if invalidate_stream {
            // PID reuse or a third un-ACKed lineage makes the retained proof
            // window ambiguous. Reuse the existing typed command invalidation
            // reason rather than allowing a partial lineage fallback.
            ring.invalidate_artifact_stream(
                KlogArtifactStreamInvalidationReason::GuestCommandInvalidated,
            );
        }
        (reemitted, emitted)
    })
    .unwrap_or((false, false));
    let mut reemit_due = false;
    if reemitted {
        for consumed in reemit.iter().flatten() {
            reemit_due |= note_network_socket_request_consumed_for_artifact_snapshot(consumed);
        }
    }
    let emit_due = note_network_socket_request_consumed_for_artifact_snapshot(payload);
    if reemit_due || emit_due {
        let _ = publish_artifact_stream_tick_unlocked();
    }
}

fn emit_network_socket_receipt_unlocked(payload: &NetworkSocketReceiptV1) {
    let reemit = retained_socket_receipts_for_snapshot(payload);
    let (reemitted, _emitted) = with_ring(|ring| {
        let mut reemitted = false;
        for receipt in reemit.iter().flatten() {
            reemitted |= emit_network_socket_receipt_to_ring(ring, receipt);
        }
        let emitted = emit_network_socket_receipt_to_ring(ring, payload);
        (reemitted, emitted)
    })
    .unwrap_or((false, false));
    let mut reemit_due = false;
    if reemitted {
        for receipt in reemit.iter().flatten() {
            reemit_due |= note_network_socket_receipt_for_artifact_snapshot(receipt);
        }
    }
    let emit_due = note_network_socket_receipt_for_artifact_snapshot(payload);
    if reemit_due || emit_due {
        let _ = publish_artifact_stream_tick_unlocked();
    }
}

fn retained_socket_receipts_for_snapshot(
    payload: &NetworkSocketReceiptV1,
) -> [Option<NetworkSocketReceiptV1>; 12] {
    let tcp_reemit = ARTIFACT_STREAM_TCP_REQUEST_CONSUMED_WINDOW
        .lock()
        .receipt_events();
    let mut retained = ARTIFACT_STREAM_LAST_SOCKET_RECEIPT_BUNDLE.lock();
    let reemit = retained.as_reemit_list();
    match (payload.phase, payload.errno) {
        (NETWORK_SOCKET_RECEIPT_PHASE_OPEN, 0) if payload.namespace_id == 0 => {
            retained.default_open = Some(*payload)
        }
        (NETWORK_SOCKET_RECEIPT_PHASE_OPEN, 0) => retained.namespaced_open = Some(*payload),
        (NETWORK_SOCKET_RECEIPT_PHASE_SEND, 0) => retained.send = Some(*payload),
        (NETWORK_SOCKET_RECEIPT_PHASE_RECV, 0) => retained.recv = Some(*payload),
        (NETWORK_SOCKET_RECEIPT_PHASE_CLOSE, 0) => retained.close = Some(*payload),
        (NETWORK_SOCKET_RECEIPT_PHASE_SEND, errno) if errno < 0 => {
            retained.negative_send = Some(*payload)
        }
        _ => {}
    }
    drop(retained);
    let _ = ARTIFACT_STREAM_TCP_REQUEST_CONSUMED_WINDOW
        .lock()
        .observe_receipt(payload);
    [
        reemit[0],
        reemit[1],
        reemit[2],
        reemit[3],
        reemit[4],
        reemit[5],
        tcp_reemit[0],
        tcp_reemit[1],
        tcp_reemit[2],
        tcp_reemit[3],
        tcp_reemit[4],
        tcp_reemit[5],
    ]
}

fn flush_retained_socket_receipts_for_snapshot(
    ring: &mut KlogRing<'_>,
) -> RetainedArtifactEvidenceFlush {
    if !ARTIFACT_STREAM_EVIDENCE_SNAPSHOT_PENDING.load(Ordering::Acquire)
        && !ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_PENDING.load(Ordering::Acquire)
    {
        return RetainedArtifactEvidenceFlush::default();
    }
    let generic = ARTIFACT_STREAM_LAST_SOCKET_RECEIPT_BUNDLE
        .lock()
        .as_reemit_list();
    let tcp = ARTIFACT_STREAM_TCP_REQUEST_CONSUMED_WINDOW
        .lock()
        .receipt_events();
    let mut flush = RetainedArtifactEvidenceFlush {
        any_emitted: false,
        tcp_events_complete: tcp.iter().any(|event| event.is_some()),
    };
    for receipt in tcp.iter().flatten() {
        let emitted = emit_network_socket_receipt_to_ring(ring, receipt);
        flush.any_emitted |= emitted;
        flush.tcp_events_complete &= emitted;
    }
    for receipt in generic.iter().flatten() {
        flush.any_emitted |= emit_network_socket_receipt_to_ring(ring, receipt);
    }
    flush
}

fn retained_socket_request_consumed_for_snapshot(
    payload: &NetworkSocketRequestConsumedV1,
) -> [Option<NetworkSocketRequestConsumedV1>; 15] {
    let (tcp_reemit, observation) = {
        let mut window = ARTIFACT_STREAM_TCP_REQUEST_CONSUMED_WINDOW.lock();
        let reemit = window.request_events();
        let observation = window.observe_consumed(payload);
        (reemit, observation)
    };
    if matches!(
        observation,
        TcpRequestConsumedObservation::PidReuseRejected
            | TcpRequestConsumedObservation::CapacityRejected
    ) {
        ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_INVALIDATED.store(true, Ordering::Release);
        ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_INVALIDATION_PENDING
            .store(true, Ordering::Release);
        ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_FROZEN.store(false, Ordering::Release);
    }
    let mut retained = ARTIFACT_STREAM_LAST_SOCKET_REQUEST_CONSUMED_BUNDLE.lock();
    let reemit = retained.as_reemit_list(tcp_reemit);
    let app_slot = payload.slot_index == abi::net::NET_XCHAN_V1_SLOT_USER_APP as u32;
    match NetSockOpcode::from_raw(payload.opcode) {
        Some(NetSockOpcode::TcpOpen | NetSockOpcode::TcpOpen6) if app_slot => {}
        Some(NetSockOpcode::TcpSend) if app_slot => {}
        Some(NetSockOpcode::TcpRecv | NetSockOpcode::TcpRecvWait) if app_slot => {}
        Some(NetSockOpcode::TcpClose) if app_slot => retained.tcp_close = Some(*payload),
        Some(NetSockOpcode::TcpOpen | NetSockOpcode::TcpOpen6) => {
            retained.non_app_tcp_open = Some(*payload)
        }
        Some(NetSockOpcode::TcpSend) => retained.non_app_tcp_send = Some(*payload),
        Some(NetSockOpcode::TcpRecv | NetSockOpcode::TcpRecvWait) => {
            retained.non_app_tcp_recv = Some(*payload)
        }
        Some(NetSockOpcode::TcpClose) => retained.non_app_tcp_close = Some(*payload),
        _ => match socket_request_consumed_phase_for_opcode(payload.opcode) {
            Some(NETWORK_SOCKET_RECEIPT_PHASE_OPEN) => retained.open = Some(*payload),
            Some(NETWORK_SOCKET_RECEIPT_PHASE_SEND) => retained.send = Some(*payload),
            Some(NETWORK_SOCKET_RECEIPT_PHASE_RECV) => retained.recv = Some(*payload),
            Some(NETWORK_SOCKET_RECEIPT_PHASE_CLOSE) => retained.close = Some(*payload),
            _ => {}
        },
    }
    reemit
}

fn flush_retained_socket_request_consumed_for_snapshot(
    ring: &mut KlogRing<'_>,
) -> RetainedArtifactEvidenceFlush {
    if !ARTIFACT_STREAM_EVIDENCE_SNAPSHOT_PENDING.load(Ordering::Acquire)
        && !ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_PENDING.load(Ordering::Acquire)
    {
        return RetainedArtifactEvidenceFlush::default();
    }
    let tcp = ARTIFACT_STREAM_TCP_REQUEST_CONSUMED_WINDOW
        .lock()
        .request_events();
    let generic = ARTIFACT_STREAM_LAST_SOCKET_REQUEST_CONSUMED_BUNDLE
        .lock()
        .as_reemit_list(tcp);
    let mut flush = RetainedArtifactEvidenceFlush {
        any_emitted: false,
        tcp_events_complete: tcp.iter().any(|event| event.is_some()),
    };
    for consumed in tcp.iter().flatten() {
        let emitted = emit_network_socket_request_consumed_to_ring(ring, consumed);
        flush.any_emitted |= emitted;
        flush.tcp_events_complete &= emitted;
    }
    // Positions 0..=2 and 12..=14 mirror the two TCP lineages and were
    // already emitted above. The remaining entries preserve legacy generic
    // and diagnostics evidence without making it part of TCP completeness.
    for index in 3..12 {
        if let Some(consumed) = generic[index].as_ref() {
            flush.any_emitted |= emit_network_socket_request_consumed_to_ring(ring, consumed);
        }
    }
    flush
}

fn emit_network_socket_request_consumed_to_ring(
    ring: &mut KlogRing<'_>,
    payload: &NetworkSocketRequestConsumedV1,
) -> bool {
    let completed_tcp_lineage_evidence = ARTIFACT_STREAM_TCP_REQUEST_CONSUMED_WINDOW
        .lock()
        .contains_completed_consumed(payload);
    if !completed_tcp_lineage_evidence
        && !non_tcp_evidence_can_emit_without_using_reserved_snapshot_slot::<
            NetworkSocketRequestConsumedV1,
        >(ring)
    {
        return false;
    }
    ring.emit_pod(
        KlogEventId::NetworkSocketRequestConsumed as u32,
        ActorId::NetworkOS as u32,
        payload.socket_id,
        payload.trace_id,
        payload.slot_index as u64,
        payload,
    )
    .is_ok()
}

fn emit_network_socket_receipt_to_ring(
    ring: &mut KlogRing<'_>,
    payload: &NetworkSocketReceiptV1,
) -> bool {
    let completed_tcp_lineage_evidence = ARTIFACT_STREAM_TCP_REQUEST_CONSUMED_WINDOW
        .lock()
        .contains_completed_receipt(payload);
    if !completed_tcp_lineage_evidence
        && !non_tcp_evidence_can_emit_without_using_reserved_snapshot_slot::<NetworkSocketReceiptV1>(
            ring,
        )
    {
        return false;
    }
    ring.emit_pod(
        KlogEventId::NetworkSocketReceipt as u32,
        ActorId::NetworkOS as u32,
        payload.socket_id,
        payload.trace_id,
        payload.phase as u64,
        payload,
    )
    .is_ok()
}

fn non_tcp_evidence_can_emit_without_using_reserved_snapshot_slot<T: KlogPod>(
    ring: &KlogRing<'_>,
) -> bool {
    let reserved_slots = reserved_tcp_request_consumed_snapshot_slots();
    if reserved_slots == 0 {
        return true;
    }
    let non_tcp_frozen_limit = KLOG2_MAX_FROZEN_CHUNK_SLOTS.saturating_sub(reserved_slots);
    ring.frozen_chunk_count() < non_tcp_frozen_limit
        || ring.can_emit_pod_without_chunk_rotation::<T>()
}

fn note_network_socket_receipt_for_artifact_snapshot(receipt: &NetworkSocketReceiptV1) -> bool {
    let tcp_completion_due = ARTIFACT_STREAM_TCP_REQUEST_CONSUMED_WINDOW
        .lock()
        .note_completed_receipt(receipt);
    if tcp_completion_due {
        ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_PENDING.store(true, Ordering::Release);
        ARTIFACT_STREAM_EVIDENCE_SNAPSHOT_PENDING.store(true, Ordering::Release);
    }
    let Some(bit) = artifact_stream_socket_phase_bit(receipt.phase) else {
        return tcp_completion_due;
    };
    if receipt.phase == NETWORK_SOCKET_RECEIPT_PHASE_SEND && receipt.errno < 0 {
        ARTIFACT_STREAM_EVIDENCE_SNAPSHOT_PENDING.store(true, Ordering::Release);
        return true;
    }
    if receipt.errno != 0 {
        return false;
    }
    let previous = ARTIFACT_STREAM_SOCKET_PHASE_MASK.fetch_or(bit, Ordering::AcqRel);
    let next = previous | bit;
    let newly_observed = previous & bit == 0;
    if !ARTIFACT_STREAM_SOCKET_SERVICE_PROVENANCE_SNAPSHOT_FROZEN.load(Ordering::Acquire)
        && next & ARTIFACT_STREAM_SOCKET_SERVICE_PROVENANCE_REQUIRED
            == ARTIFACT_STREAM_SOCKET_SERVICE_PROVENANCE_REQUIRED
    {
        ARTIFACT_STREAM_EVIDENCE_SNAPSHOT_PENDING.store(true, Ordering::Release);
        return true;
    }
    if ARTIFACT_STREAM_SOCKET_LIFECYCLE_SNAPSHOT_FROZEN.load(Ordering::Acquire) {
        return tcp_completion_due;
    }
    if next & ARTIFACT_STREAM_SOCKET_LIFECYCLE_REQUIRED == ARTIFACT_STREAM_SOCKET_LIFECYCLE_REQUIRED
    {
        ARTIFACT_STREAM_EVIDENCE_SNAPSHOT_PENDING.store(true, Ordering::Release);
        return true;
    }
    if newly_observed
        && !ARTIFACT_STREAM_SOCKET_SERVICE_PROVENANCE_SNAPSHOT_FROZEN.load(Ordering::Acquire)
        && matches!(
            receipt.phase,
            NETWORK_SOCKET_RECEIPT_PHASE_SEND | NETWORK_SOCKET_RECEIPT_PHASE_RECV
        )
    {
        ARTIFACT_STREAM_EVIDENCE_SNAPSHOT_PENDING.store(true, Ordering::Release);
        return true;
    }
    tcp_completion_due
}

fn retained_backpressure_report_for_snapshot(
    payload: &NetworkBackpressureReportV1,
) -> Option<NetworkBackpressureReportV1> {
    if payload.reason_code != NETWORK_BACKPRESSURE_REASON_NONE {
        if ARTIFACT_STREAM_BACKPRESSURE_SNAPSHOT_FROZEN.load(Ordering::Acquire) {
            return None;
        }
        *ARTIFACT_STREAM_LAST_BACKPRESSURE_REPORT.lock() = Some(*payload);
        ARTIFACT_STREAM_BACKPRESSURE_REPORT_FLUSHED.store(false, Ordering::Release);
    }
    None
}

fn flush_retained_backpressure_report_for_snapshot(ring: &mut KlogRing<'_>) -> bool {
    if !ARTIFACT_STREAM_EVIDENCE_SNAPSHOT_PENDING.load(Ordering::Acquire) {
        return false;
    }
    if ring.frozen_chunk_count() >= KLOG2_MAX_FROZEN_CHUNK_SLOTS {
        return false;
    }
    if ARTIFACT_STREAM_BACKPRESSURE_REPORT_FLUSHED.load(Ordering::Acquire) {
        return false;
    }
    let Some(report) = *ARTIFACT_STREAM_LAST_BACKPRESSURE_REPORT.lock() else {
        return false;
    };
    let emitted = emit_network_backpressure_report_to_ring(ring, &report);
    if emitted {
        ARTIFACT_STREAM_BACKPRESSURE_REPORT_FLUSHED.store(true, Ordering::Release);
        ARTIFACT_STREAM_BACKPRESSURE_SNAPSHOT_FROZEN.store(true, Ordering::Release);
    }
    emitted
}

fn note_network_backpressure_for_artifact_snapshot(report: &NetworkBackpressureReportV1) -> bool {
    if report.reason_code == NETWORK_BACKPRESSURE_REASON_NONE {
        return false;
    }
    if ARTIFACT_STREAM_BACKPRESSURE_SNAPSHOT_FROZEN.load(Ordering::Acquire) {
        return false;
    }
    ARTIFACT_STREAM_EVIDENCE_SNAPSHOT_PENDING.store(true, Ordering::Release);
    true
}

fn artifact_stream_socket_phase_bit(phase: u32) -> Option<u32> {
    match phase {
        NETWORK_SOCKET_RECEIPT_PHASE_OPEN => Some(ARTIFACT_STREAM_SOCKET_PHASE_OPEN_BIT),
        NETWORK_SOCKET_RECEIPT_PHASE_SEND => Some(ARTIFACT_STREAM_SOCKET_PHASE_SEND_BIT),
        NETWORK_SOCKET_RECEIPT_PHASE_RECV => Some(ARTIFACT_STREAM_SOCKET_PHASE_RECV_BIT),
        NETWORK_SOCKET_RECEIPT_PHASE_CLOSE => Some(ARTIFACT_STREAM_SOCKET_PHASE_CLOSE_BIT),
        _ => None,
    }
}

fn socket_request_consumed_phase_for_opcode(opcode: u32) -> Option<u32> {
    match NetSockOpcode::from_raw(opcode) {
        Some(
            NetSockOpcode::Bind
            | NetSockOpcode::Bind6
            | NetSockOpcode::TcpOpen
            | NetSockOpcode::TcpOpen6,
        ) => Some(NETWORK_SOCKET_RECEIPT_PHASE_OPEN),
        Some(NetSockOpcode::Send | NetSockOpcode::Send6 | NetSockOpcode::TcpSend) => {
            Some(NETWORK_SOCKET_RECEIPT_PHASE_SEND)
        }
        Some(
            NetSockOpcode::Recv
            | NetSockOpcode::Recv6
            | NetSockOpcode::RecvAvailable
            | NetSockOpcode::TcpRecv
            | NetSockOpcode::TcpRecvWait,
        ) => Some(NETWORK_SOCKET_RECEIPT_PHASE_RECV),
        Some(NetSockOpcode::Close | NetSockOpcode::TcpClose) => {
            Some(NETWORK_SOCKET_RECEIPT_PHASE_CLOSE)
        }
        _ => None,
    }
}

fn note_network_socket_request_consumed_for_artifact_snapshot(
    consumed: &NetworkSocketRequestConsumedV1,
) -> bool {
    let _retained = ARTIFACT_STREAM_TCP_REQUEST_CONSUMED_WINDOW
        .lock()
        .contains_consumed(consumed);
    // Consumed witnesses alone cannot prove a successful network operation.
    // The completion snapshot is requested only after an exact successful,
    // non-empty recv receipt has been joined to the retained PID lineage.
    false
}

fn reserved_tcp_request_consumed_snapshot_slots() -> usize {
    if ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_FROZEN.load(Ordering::Acquire) {
        return 0;
    }
    ARTIFACT_STREAM_TCP_REQUEST_CONSUMED_WINDOW
        .lock()
        .remaining_completion_snapshot_slots()
}

fn retire_tcp_request_consumed_window_after_host_ack(ring: &KlogRing<'_>) {
    if ring.frozen_chunk_count() != 0
        || !ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_FROZEN.load(Ordering::Acquire)
    {
        return;
    }
    *ARTIFACT_STREAM_TCP_REQUEST_CONSUMED_WINDOW.lock() = RetainedTcpRequestConsumedWindow::EMPTY;
    ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_INVALIDATED.store(false, Ordering::Release);
    ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_INVALIDATION_PENDING
        .store(false, Ordering::Release);
    ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_PENDING.store(false, Ordering::Release);
    ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_FROZEN.store(false, Ordering::Release);
    ARTIFACT_STREAM_LAST_SOCKET_REQUEST_CONSUMED_BUNDLE
        .lock()
        .tcp_close = None;
}

pub(crate) fn emit_network_backpressure_report(payload: &NetworkBackpressureReportV1) {
    with_networkos_trace_test_lock(|| emit_network_backpressure_report_unlocked(payload))
}

fn emit_network_backpressure_report_unlocked(payload: &NetworkBackpressureReportV1) {
    let reemit = retained_backpressure_report_for_snapshot(payload);
    let (reemitted, emitted) = with_ring(|ring| {
        let reemitted = reemit
            .as_ref()
            .is_some_and(|report| emit_network_backpressure_report_to_ring(ring, report));
        let emitted = emit_network_backpressure_report_to_ring(ring, payload);
        (reemitted, emitted)
    })
    .unwrap_or((false, false));
    let reemit_due = reemitted
        && reemit
            .as_ref()
            .is_some_and(note_network_backpressure_for_artifact_snapshot);
    let emit_due = emitted && note_network_backpressure_for_artifact_snapshot(payload);
    if reemit_due || emit_due {
        let _ = publish_artifact_stream_tick_unlocked();
    }
}

fn emit_network_backpressure_report_to_ring(
    ring: &mut KlogRing<'_>,
    payload: &NetworkBackpressureReportV1,
) -> bool {
    ring.emit_pod(
        KlogEventId::NetworkBackpressureReport as u32,
        ActorId::NetworkOS as u32,
        payload.socket_id,
        payload.trace_id,
        u64::from(payload.reason_code),
        payload,
    )
    .is_ok()
}

pub(crate) fn emit_network_waitset_readiness(payload: &NetworkWaitsetReadinessV1) {
    with_networkos_trace_test_lock(|| emit_network_waitset_readiness_unlocked(payload))
}

fn emit_network_waitset_readiness_unlocked(payload: &NetworkWaitsetReadinessV1) {
    let _ = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::NetworkWaitsetReadiness as u32,
            ActorId::NetworkOS as u32,
            payload.socket_id,
            payload.trace_id,
            payload.waitset_bits,
            payload,
        )
    });
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) fn emit_flow_counters(sample: &abi::net::stream::FlowCounters) {
    let _ = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::NetworkStreamFlowCounters as u32,
            ActorId::NetworkOS as u32,
            sample.socket,
            sample.request,
            sample.epoch,
            sample,
        )
    });
}

#[cfg(all(target_arch = "aarch64", target_os = "none"))]
pub(crate) fn emit_stream_reads(batch: &abi::net::stream::ReadBatch) {
    let _ = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::NetworkStreamReadBatch as u32,
            ActorId::NetworkOS as u32,
            batch.socket,
            batch.request,
            batch.epoch,
            batch,
        )
    });
}

pub(crate) fn emit_network_replay_cursor(payload: &NetworkReplayCursorV1) {
    with_networkos_trace_test_lock(|| emit_network_replay_cursor_unlocked(payload))
}

fn emit_network_replay_cursor_unlocked(payload: &NetworkReplayCursorV1) {
    let _ = with_ring(|ring| {
        ring.emit_pod(
            KlogEventId::NetworkReplayCursor as u32,
            ActorId::NetworkOS as u32,
            payload.socket_id,
            payload.stream_id,
            payload.ack_frontier,
            payload,
        )
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use abi::klog2::schema_event;
    use abi::net::{
        NETWORK_BACKPRESSURE_QUEUE_KIND_RESPONSE_LANE, NETWORK_BACKPRESSURE_REASON_TX_QUEUE_FULL,
        NETWORK_BACKPRESSURE_REPORT_VERSION_V1, NETWORK_EVIDENCE_SOURCE_STRUCTURED_RUNTIME_EVENT,
        NETWORK_SOCKET_RECEIPT_PHASE_CLOSE, NETWORK_SOCKET_RECEIPT_PHASE_OPEN,
        NETWORK_SOCKET_RECEIPT_PHASE_RECV, NETWORK_SOCKET_RECEIPT_PHASE_SEND,
        NETWORK_SOCKET_RECEIPT_SOURCE_STRUCTURED_RUNTIME_EVENT, NETWORK_SOCKET_RECEIPT_VERSION_V1,
        NETWORK_SOCKET_REQUEST_CONSUMED_VERSION_V1, NetSockOpcode, NetworkBackpressureReportV1,
        NetworkSocketRequestConsumedV1, network_backpressure_report_seal_v1,
        network_socket_payload_digest_v1, network_socket_receipt_seal_v1,
        network_socket_request_consumed_seal_v1,
    };
    use libos_common::trace::klog2::KlogConsumerAck;

    #[test]
    fn artifact_stream_descriptor_requires_doorbell_pair() {
        let mut backing = KlogAlignedBuffer::<512>::zeroed();
        let ring = KlogRing::init_v2(
            backing.as_mut_slice(),
            spawn_policy::NETWORKOS_PID,
            KlogProducerKind::NetworkOS,
            0,
        )
        .expect("ring");
        assert!(
            artifact_stream_descriptor_for_ring_with_pair(&ring, None).is_none(),
            "pair-blocked NetworkOS path must not publish a descriptor"
        );
    }

    #[test]
    fn artifact_stream_doorbell_blocker_is_diagnostic_only() {
        let diagnostic = artifact_stream_doorbell_pair_error_diagnostic(
            ArtifactStreamDoorbellPairError::PairAtomicCreateUnavailable,
        );
        for required in [
            b"\"role\":\"diagnostic_fallback\"".as_slice(),
            b"\"acceptance_eligible\":false".as_slice(),
            b"\"release_proof\":false".as_slice(),
            b"\"blocked\":true".as_slice(),
            b"\"blocking_reason\":\"eventtx_pair_atomic_create_unavailable\"".as_slice(),
        ] {
            assert!(
                diagnostic
                    .windows(required.len())
                    .any(|window| window == required),
                "doorbell blocker diagnostic lost required fail-closed field"
            );
        }
    }

    #[test]
    fn networkos_artifact_stream_tick_publishes_descriptor_and_frame_records() {
        let _guard = NETWORKOS_TRACE_TEST_LOCK.lock();
        reset_artifact_stream_snapshot_state_for_test();
        const TEST_BUFFER_SIZE: usize = 4096;
        const TEST_FROZEN_BUFFER_SIZE: usize = TEST_BUFFER_SIZE * KLOG2_MAX_FROZEN_CHUNK_SLOTS;
        let mut buffer = KlogAlignedBuffer::<TEST_BUFFER_SIZE>::zeroed();
        let mut frozen = KlogAlignedBuffer::<TEST_FROZEN_BUFFER_SIZE>::zeroed();
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buffer.as_mut_slice(),
            frozen.as_mut_slice(),
            TEST_BUFFER_SIZE,
            ActorId::NetworkOS as u32,
            KlogProducerKind::NetworkOS,
            0,
        )
        .expect("init test ring");

        emit_socket_receipt_to_ring(
            &mut ring,
            NETWORK_SOCKET_RECEIPT_PHASE_OPEN,
            NetSockOpcode::Bind,
            9,
        );
        emit_socket_receipt_to_ring(
            &mut ring,
            NETWORK_SOCKET_RECEIPT_PHASE_SEND,
            NetSockOpcode::Send,
            10,
        );
        emit_socket_receipt_to_ring(
            &mut ring,
            NETWORK_SOCKET_RECEIPT_PHASE_RECV,
            NetSockOpcode::Recv,
            11,
        );
        emit_socket_receipt_to_ring(
            &mut ring,
            NETWORK_SOCKET_RECEIPT_PHASE_CLOSE,
            NetSockOpcode::TcpClose,
            12,
        );

        let emitted = publish_artifact_stream_tick_with_ring(&mut ring);

        assert!(emitted >= 2);
        assert!(artifact_stream_descriptor_published());
        assert!(artifact_stream_record_ring_ready());
        assert!(artifact_stream_ack_record_ring_ready());
        assert_eq!(artifact_stream_record_ring_drop_count(), 0);
        assert_eq!(artifact_stream_record_ring_invalid_count(), 0);
        assert_eq!(artifact_stream_ack_record_ring_drop_count(), 0);
        assert_eq!(artifact_stream_ack_record_ring_invalid_count(), 0);

        assert!(ring_contains_schema_event_in_ring(
            &ring,
            KlogEventId::ArtifactStreamOpened
        ));
        assert!(ring_contains_schema_event_in_ring(
            &ring,
            KlogEventId::ArtifactStreamDescriptorVerified
        ));
        assert!(ring_contains_schema_event_in_ring(
            &ring,
            KlogEventId::ArtifactChunkPublished
        ));
        assert!(artifact_stream_handoff_buffer_contains(
            b"networkos.klog2.xchan2.artifact_stream"
        ));
        assert!(artifact_stream_handoff_buffer_contains(
            b"networkos.klog2.xchan2.artifact_stream.endpoint_v2"
        ));
    }

    #[test]
    fn networkos_service_provenance_snapshot_freezes_before_close() {
        let _guard = NETWORKOS_TRACE_TEST_LOCK.lock();
        reset_artifact_stream_snapshot_state_for_test();
        mark_tcp_request_consumed_snapshot_complete_for_test();
        const TEST_BUFFER_SIZE: usize = 4096;
        const TEST_FROZEN_BUFFER_SIZE: usize = TEST_BUFFER_SIZE * KLOG2_MAX_FROZEN_CHUNK_SLOTS;
        let mut buffer = KlogAlignedBuffer::<TEST_BUFFER_SIZE>::zeroed();
        let mut frozen = KlogAlignedBuffer::<TEST_FROZEN_BUFFER_SIZE>::zeroed();
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buffer.as_mut_slice(),
            frozen.as_mut_slice(),
            TEST_BUFFER_SIZE,
            ActorId::NetworkOS as u32,
            KlogProducerKind::NetworkOS,
            0,
        )
        .expect("init test ring");

        let _ = publish_artifact_stream_tick_with_ring(&mut ring);
        assert_eq!(ring.frozen_chunk_count(), 1);

        emit_socket_receipt_to_ring(
            &mut ring,
            NETWORK_SOCKET_RECEIPT_PHASE_OPEN,
            NetSockOpcode::Bind,
            201,
        );
        emit_socket_receipt_to_ring(
            &mut ring,
            NETWORK_SOCKET_RECEIPT_PHASE_SEND,
            NetSockOpcode::Send,
            202,
        );
        emit_socket_receipt_to_ring(
            &mut ring,
            NETWORK_SOCKET_RECEIPT_PHASE_RECV,
            NetSockOpcode::Recv,
            203,
        );

        let _ = publish_artifact_stream_tick_with_ring(&mut ring);

        assert_eq!(ring.frozen_chunk_count(), 2);
        assert!(ARTIFACT_STREAM_SOCKET_SERVICE_PROVENANCE_SNAPSHOT_FROZEN.load(Ordering::Acquire));
        assert!(!ARTIFACT_STREAM_SOCKET_LIFECYCLE_SNAPSHOT_FROZEN.load(Ordering::Acquire));
        assert!(ring_frozen_contains_schema_event(
            &ring,
            KlogEventId::NetworkSocketReceipt
        ));

        emit_socket_receipt_to_ring(
            &mut ring,
            NETWORK_SOCKET_RECEIPT_PHASE_CLOSE,
            NetSockOpcode::TcpClose,
            204,
        );
        let _ = publish_artifact_stream_tick_with_ring(&mut ring);

        assert_eq!(ring.frozen_chunk_count(), 3);
        assert!(ARTIFACT_STREAM_SOCKET_LIFECYCLE_SNAPSHOT_FROZEN.load(Ordering::Acquire));
    }

    #[test]
    fn networkos_recv_eagain_does_not_satisfy_service_provenance_snapshot() {
        let _guard = NETWORKOS_TRACE_TEST_LOCK.lock();
        reset_artifact_stream_snapshot_state_for_test();
        const TEST_BUFFER_SIZE: usize = 4096;
        const TEST_FROZEN_BUFFER_SIZE: usize = TEST_BUFFER_SIZE * KLOG2_MAX_FROZEN_CHUNK_SLOTS;
        let mut buffer = KlogAlignedBuffer::<TEST_BUFFER_SIZE>::zeroed();
        let mut frozen = KlogAlignedBuffer::<TEST_FROZEN_BUFFER_SIZE>::zeroed();
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buffer.as_mut_slice(),
            frozen.as_mut_slice(),
            TEST_BUFFER_SIZE,
            ActorId::NetworkOS as u32,
            KlogProducerKind::NetworkOS,
            0,
        )
        .expect("init test ring");

        let _ = publish_artifact_stream_tick_with_ring(&mut ring);
        assert_eq!(ring.frozen_chunk_count(), 1);

        emit_socket_receipt_to_ring(
            &mut ring,
            NETWORK_SOCKET_RECEIPT_PHASE_OPEN,
            NetSockOpcode::Bind,
            211,
        );
        emit_socket_receipt_to_ring(
            &mut ring,
            NETWORK_SOCKET_RECEIPT_PHASE_SEND,
            NetSockOpcode::Send,
            212,
        );
        emit_socket_receipt_to_ring_with_errno(
            &mut ring,
            NETWORK_SOCKET_RECEIPT_PHASE_RECV,
            NetSockOpcode::Recv,
            213,
            -(abi::errno::EAGAIN as i32),
        );
        let _ = publish_artifact_stream_tick_with_ring(&mut ring);

        assert_eq!(ring.frozen_chunk_count(), 2);
        assert!(!ARTIFACT_STREAM_SOCKET_SERVICE_PROVENANCE_SNAPSHOT_FROZEN.load(Ordering::Acquire));
        assert!(!ARTIFACT_STREAM_SOCKET_LIFECYCLE_SNAPSHOT_FROZEN.load(Ordering::Acquire));

        emit_socket_receipt_to_ring(
            &mut ring,
            NETWORK_SOCKET_RECEIPT_PHASE_CLOSE,
            NetSockOpcode::TcpClose,
            214,
        );
        let _ = publish_artifact_stream_tick_with_ring(&mut ring);

        assert_eq!(ring.frozen_chunk_count(), 2);
        assert!(!ARTIFACT_STREAM_SOCKET_SERVICE_PROVENANCE_SNAPSHOT_FROZEN.load(Ordering::Acquire));
        assert!(!ARTIFACT_STREAM_SOCKET_LIFECYCLE_SNAPSHOT_FROZEN.load(Ordering::Acquire));
    }

    #[test]
    fn networkos_retained_backpressure_report_not_flushed_while_frozen_full() {
        let _guard = NETWORKOS_TRACE_TEST_LOCK.lock();
        reset_artifact_stream_snapshot_state_for_test();
        mark_tcp_request_consumed_snapshot_complete_for_test();
        const TEST_BUFFER_SIZE: usize = 4096;
        const TEST_FROZEN_BUFFER_SIZE: usize = TEST_BUFFER_SIZE * KLOG2_MAX_FROZEN_CHUNK_SLOTS;
        let mut buffer = KlogAlignedBuffer::<TEST_BUFFER_SIZE>::zeroed();
        let mut frozen = KlogAlignedBuffer::<TEST_FROZEN_BUFFER_SIZE>::zeroed();
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buffer.as_mut_slice(),
            frozen.as_mut_slice(),
            TEST_BUFFER_SIZE,
            ActorId::NetworkOS as u32,
            KlogProducerKind::NetworkOS,
            0,
        )
        .expect("init test ring");

        for index in 0..KLOG2_MAX_FROZEN_CHUNK_SLOTS {
            emit_socket_receipt_to_ring_with_errno(
                &mut ring,
                NETWORK_SOCKET_RECEIPT_PHASE_SEND,
                NetSockOpcode::Send,
                200 + index as u64,
                -(abi::errno::EPERM as i32),
            );
            let _ = publish_artifact_stream_tick_with_ring(&mut ring);
        }
        assert_eq!(ring.frozen_chunk_count(), KLOG2_MAX_FROZEN_CHUNK_SLOTS);

        let backpressure = backpressure_report_payload(99);
        assert!(retained_backpressure_report_for_snapshot(&backpressure).is_none());
        assert!(note_network_backpressure_for_artifact_snapshot(
            &backpressure
        ));

        let _ = publish_artifact_stream_tick_with_ring(&mut ring);
        assert!(!ARTIFACT_STREAM_BACKPRESSURE_REPORT_FLUSHED.load(Ordering::Acquire));

        let none = backpressure_report_payload_with_reason(100, NETWORK_BACKPRESSURE_REASON_NONE);
        emit_network_backpressure_report_to_ring(&mut ring, &none);

        let acked = ring
            .frozen_chunk_snapshot(0)
            .expect("frozen snapshot to ack");
        assert!(ring.ack_consumer_cursor(KlogConsumerAck {
            chunk_seq: acked.chunk_seq,
            committed_offset: acked.committed_offset,
        }));

        let _ = publish_artifact_stream_tick_with_ring(&mut ring);

        assert!(ARTIFACT_STREAM_BACKPRESSURE_REPORT_FLUSHED.load(Ordering::Acquire));
        assert!(ring_frozen_contains_digest(
            &ring,
            &backpressure.report_digest.0
        ));
    }

    #[test]
    fn networkos_successful_receipt_cache_survives_later_snapshots() {
        let _guard = NETWORKOS_TRACE_TEST_LOCK.lock();
        reset_artifact_stream_snapshot_state_for_test();

        let open = socket_receipt_payload_with_errno(
            NETWORK_SOCKET_RECEIPT_PHASE_OPEN,
            NetSockOpcode::Bind,
            30,
            0,
        );
        let mut default_open = open;
        default_open.namespace_id = 0;
        let mut namespaced_open = open;
        namespaced_open.req_id = 35;
        namespaced_open.sequence = 35;
        namespaced_open.namespace_id = 67;
        let send = socket_receipt_payload_with_errno(
            NETWORK_SOCKET_RECEIPT_PHASE_SEND,
            NetSockOpcode::Send,
            31,
            0,
        );
        let recv = socket_receipt_payload_with_errno(
            NETWORK_SOCKET_RECEIPT_PHASE_RECV,
            NetSockOpcode::Recv,
            32,
            0,
        );
        let close = socket_receipt_payload_with_errno(
            NETWORK_SOCKET_RECEIPT_PHASE_CLOSE,
            NetSockOpcode::TcpClose,
            33,
            0,
        );
        let negative = socket_receipt_payload_with_errno(
            NETWORK_SOCKET_RECEIPT_PHASE_SEND,
            NetSockOpcode::Send,
            34,
            -(abi::errno::EPERM as i32),
        );

        assert!(
            retained_socket_receipts_for_snapshot(&default_open)
                .into_iter()
                .all(|receipt| receipt.is_none())
        );
        assert_eq!(
            retained_socket_receipts_for_snapshot(&namespaced_open)[0]
                .expect("default open receipt retained after namespaced open")
                .req_id,
            default_open.req_id
        );
        let retained_after_send = retained_socket_receipts_for_snapshot(&send);
        assert_eq!(
            retained_after_send[0]
                .expect("default open receipt retained after send")
                .req_id,
            default_open.req_id
        );
        assert_eq!(
            retained_after_send[1]
                .expect("namespaced open receipt retained after send")
                .req_id,
            namespaced_open.req_id
        );
        let retained_after_recv = retained_socket_receipts_for_snapshot(&recv);
        assert_eq!(
            retained_after_recv[0]
                .expect("open receipt retained after recv")
                .req_id,
            default_open.req_id
        );
        assert_eq!(
            retained_after_recv[2]
                .expect("successful send receipt retained after recv")
                .req_id,
            send.req_id
        );
        let retained_after_close = retained_socket_receipts_for_snapshot(&close);
        assert_eq!(
            retained_after_close[3]
                .expect("recv receipt retained after close")
                .req_id,
            recv.req_id
        );

        let retained_after_negative = retained_socket_receipts_for_snapshot(&negative);
        assert_eq!(
            retained_after_negative[2]
                .expect("negative send does not replace successful send")
                .req_id,
            send.req_id
        );
        assert_eq!(
            retained_after_negative[4]
                .expect("close receipt retained after negative send")
                .req_id,
            close.req_id
        );
        assert_eq!(
            retained_socket_receipts_for_snapshot(&recv)[5]
                .expect("negative send is co-retained with lifecycle receipts")
                .req_id,
            negative.req_id
        );
    }

    #[test]
    fn networkos_app_tcp_request_consumed_cache_survives_diagnostics_tcp_traffic() {
        let _guard = NETWORKOS_TRACE_TEST_LOCK.lock();
        reset_artifact_stream_snapshot_state_for_test();

        let app_tcp_open = socket_request_consumed_payload(NetSockOpcode::TcpOpen, 80);
        let diagnostics_tcp_open = socket_request_consumed_payload_with_slot(
            NetSockOpcode::TcpOpen,
            81,
            abi::net::NET_XCHAN_V1_SLOT_DIAGNOSTICS as u32,
        );
        let app_tcp_send = socket_request_consumed_payload(NetSockOpcode::TcpSend, 82);

        assert!(
            retained_socket_request_consumed_for_snapshot(&app_tcp_open)
                .into_iter()
                .all(|consumed| consumed.is_none())
        );

        let retained_after_diagnostics =
            retained_socket_request_consumed_for_snapshot(&diagnostics_tcp_open);
        assert_eq!(
            retained_after_diagnostics[0]
                .expect("app tcp open request-consumed survives diagnostics tcp open")
                .req_id,
            app_tcp_open.req_id
        );

        let retained_after_app_send = retained_socket_request_consumed_for_snapshot(&app_tcp_send);
        assert_eq!(
            retained_after_app_send[0]
                .expect("diagnostics tcp open does not replace app tcp open")
                .req_id,
            app_tcp_open.req_id
        );
        assert_eq!(
            retained_after_app_send[8]
                .expect("diagnostics tcp open remains diagnostic-only retained evidence")
                .req_id,
            diagnostics_tcp_open.req_id
        );
    }

    #[test]
    fn networkos_diagnostics_tcp_request_consumed_does_not_advance_app_snapshot() {
        let _guard = NETWORKOS_TRACE_TEST_LOCK.lock();
        reset_artifact_stream_snapshot_state_for_test();

        let diagnostics_tcp_open = socket_request_consumed_payload_with_slot(
            NetSockOpcode::TcpOpen,
            84,
            abi::net::NET_XCHAN_V1_SLOT_DIAGNOSTICS as u32,
        );

        assert!(!note_network_socket_request_consumed_for_artifact_snapshot(
            &diagnostics_tcp_open
        ));
        assert_eq!(
            ARTIFACT_STREAM_TCP_REQUEST_CONSUMED_WINDOW
                .lock()
                .complete_count(),
            0
        );
        assert!(
            !ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_PENDING.load(Ordering::Acquire)
        );
        assert!(!ARTIFACT_STREAM_EVIDENCE_SNAPSHOT_PENDING.load(Ordering::Acquire));
    }

    #[test]
    fn networkos_retains_two_complete_distinct_full_pid_tcp_lineages() {
        let mut window = RetainedTcpRequestConsumedWindow::EMPTY;

        let first =
            complete_tcp_lineage_for_test(&mut window, 4104, 7, 41, 100, 1, NetSockOpcode::TcpRecv);
        let second = complete_tcp_lineage_for_test(
            &mut window,
            4105,
            8,
            42,
            200,
            4,
            NetSockOpcode::TcpRecvWait,
        );

        assert_eq!(window.complete_count(), 2);
        assert!(window.all_complete());
        let requests = window.request_events();
        assert_eq!(requests[0], Some(first[0]));
        assert_eq!(requests[1], Some(first[1]));
        assert_eq!(requests[2], Some(first[2]));
        assert_eq!(requests[3], Some(second[0]));
        assert_eq!(requests[4], Some(second[1]));
        assert_eq!(requests[5], Some(second[2]));
        assert_ne!(
            requests[0].unwrap().client_pid,
            requests[3].unwrap().client_pid
        );
        assert_ne!(
            requests[1].unwrap().socket_id,
            requests[4].unwrap().socket_id
        );
        assert_ne!(
            requests[0].unwrap().namespace_id,
            requests[3].unwrap().namespace_id
        );
        let receipts = window.receipt_events();
        assert!(receipts.into_iter().all(|receipt| receipt.is_some()));
        assert!(window.note_completed_receipt(&receipts[2].unwrap()));
        assert!(window.note_completed_receipt(&receipts[5].unwrap()));
        assert_eq!(window.remaining_completion_snapshot_slots(), 0);
        assert_eq!(
            window.complete_count(),
            2,
            "lineages remain retained until host ACK"
        );
    }

    #[test]
    fn networkos_rejects_same_full_pid_reuse_before_host_ack() {
        let mut window = RetainedTcpRequestConsumedWindow::EMPTY;
        let first = tcp_lineage_consumed(NetSockOpcode::TcpOpen, 4104, 7, 0, 100, 1, 4);
        let reused = tcp_lineage_consumed(NetSockOpcode::TcpOpen, 4104, 8, 0, 200, 2, 4);

        assert_eq!(
            window.observe_consumed(&first),
            TcpRequestConsumedObservation::Retained { lineage_index: 0 }
        );
        assert_eq!(
            window.observe_consumed(&reused),
            TcpRequestConsumedObservation::PidReuseRejected
        );
        assert_eq!(window.lineages[0].open_consumed, Some(first));
        assert!(window.lineages[1].open_consumed.is_none());
    }

    #[test]
    fn networkos_rejects_mixed_pid_socket_and_namespace_tcp_phases() {
        let mut window = RetainedTcpRequestConsumedWindow::EMPTY;
        let open = tcp_lineage_consumed(NetSockOpcode::TcpOpen, 4104, 7, 0, 100, 1, 4);
        assert_eq!(
            window.observe_consumed(&open),
            TcpRequestConsumedObservation::Retained { lineage_index: 0 }
        );
        let open_receipt =
            tcp_lineage_receipt(&open, NETWORK_SOCKET_RECEIPT_PHASE_OPEN, 1, 41, 0, 0);
        assert_eq!(
            window.observe_receipt(&open_receipt),
            TcpRequestConsumedObservation::Retained { lineage_index: 0 }
        );

        for mixed in [
            tcp_lineage_consumed(NetSockOpcode::TcpSend, 4105, 7, 41, 101, 2, 4),
            tcp_lineage_consumed(NetSockOpcode::TcpSend, 4104, 8, 41, 101, 2, 4),
            tcp_lineage_consumed(NetSockOpcode::TcpSend, 4104, 7, 99, 101, 2, 4),
        ] {
            assert_eq!(
                window.observe_consumed(&mixed),
                TcpRequestConsumedObservation::Rejected
            );
        }

        let send = tcp_lineage_consumed(NetSockOpcode::TcpSend, 4104, 7, 41, 101, 2, 4);
        assert_eq!(
            window.observe_consumed(&send),
            TcpRequestConsumedObservation::Retained { lineage_index: 0 }
        );
        let send_receipt =
            tcp_lineage_receipt(&send, NETWORK_SOCKET_RECEIPT_PHASE_SEND, 2, 41, 0, 4);
        assert_eq!(
            window.observe_receipt(&send_receipt),
            TcpRequestConsumedObservation::Retained { lineage_index: 0 }
        );

        let wrong_socket_recv =
            tcp_lineage_consumed(NetSockOpcode::TcpRecv, 4104, 7, 99, 102, 3, 4);
        assert_eq!(
            window.observe_consumed(&wrong_socket_recv),
            TcpRequestConsumedObservation::Rejected
        );
        let recv = tcp_lineage_consumed(NetSockOpcode::TcpRecv, 4104, 7, 41, 102, 3, 4);
        assert_eq!(
            window.observe_consumed(&recv),
            TcpRequestConsumedObservation::Retained { lineage_index: 0 }
        );
        let mut wrong_namespace_receipt =
            tcp_lineage_receipt(&recv, NETWORK_SOCKET_RECEIPT_PHASE_RECV, 3, 41, 0, 8);
        wrong_namespace_receipt.namespace_id = 8;
        wrong_namespace_receipt = network_socket_receipt_seal_v1(wrong_namespace_receipt);
        assert_eq!(
            window.observe_receipt(&wrong_namespace_receipt),
            TcpRequestConsumedObservation::Rejected
        );
        let recv_receipt =
            tcp_lineage_receipt(&recv, NETWORK_SOCKET_RECEIPT_PHASE_RECV, 3, 41, 0, 8);
        assert_eq!(
            window.observe_receipt(&recv_receipt),
            TcpRequestConsumedObservation::Completed { lineage_index: 0 }
        );
        assert_eq!(window.complete_count(), 1);

        let mut ambiguous_window = RetainedTcpRequestConsumedWindow::EMPTY;
        let first_open = tcp_lineage_consumed(NetSockOpcode::TcpOpen, 4201, 9, 0, 500, 10, 4);
        let second_open = tcp_lineage_consumed(NetSockOpcode::TcpOpen, 4202, 9, 0, 500, 11, 4);
        assert_eq!(
            ambiguous_window.observe_consumed(&first_open),
            TcpRequestConsumedObservation::Retained { lineage_index: 0 }
        );
        assert_eq!(
            ambiguous_window.observe_consumed(&second_open),
            TcpRequestConsumedObservation::Retained { lineage_index: 1 }
        );
        let ambiguous_receipt =
            tcp_lineage_receipt(&first_open, NETWORK_SOCKET_RECEIPT_PHASE_OPEN, 20, 51, 0, 0);
        assert_eq!(
            ambiguous_window.observe_receipt(&ambiguous_receipt),
            TcpRequestConsumedObservation::Rejected,
            "receipt without a unique full-PID lineage must fail closed"
        );
    }

    #[test]
    fn networkos_rejects_incomplete_or_out_of_order_tcp_lineage() {
        let mut window = RetainedTcpRequestConsumedWindow::EMPTY;
        let open = tcp_lineage_consumed(NetSockOpcode::TcpOpen, 4104, 7, 0, 100, 10, 4);
        assert_eq!(
            window.observe_consumed(&open),
            TcpRequestConsumedObservation::Retained { lineage_index: 0 }
        );
        let open_receipt =
            tcp_lineage_receipt(&open, NETWORK_SOCKET_RECEIPT_PHASE_OPEN, 10, 41, 0, 0);
        assert_eq!(
            window.observe_receipt(&open_receipt),
            TcpRequestConsumedObservation::Retained { lineage_index: 0 }
        );

        let recv_before_send =
            tcp_lineage_consumed(NetSockOpcode::TcpRecv, 4104, 7, 41, 101, 11, 4);
        assert_eq!(
            window.observe_consumed(&recv_before_send),
            TcpRequestConsumedObservation::Rejected
        );
        let out_of_order_send =
            tcp_lineage_consumed(NetSockOpcode::TcpSend, 4104, 7, 41, 102, 10, 4);
        assert_eq!(
            window.observe_consumed(&out_of_order_send),
            TcpRequestConsumedObservation::Rejected
        );

        let send = tcp_lineage_consumed(NetSockOpcode::TcpSend, 4104, 7, 41, 103, 11, 4);
        assert_eq!(
            window.observe_consumed(&send),
            TcpRequestConsumedObservation::Retained { lineage_index: 0 }
        );
        let send_receipt =
            tcp_lineage_receipt(&send, NETWORK_SOCKET_RECEIPT_PHASE_SEND, 11, 41, 0, 4);
        assert_eq!(
            window.observe_receipt(&send_receipt),
            TcpRequestConsumedObservation::Retained { lineage_index: 0 }
        );
        let legacy_zero_capacity_recv =
            tcp_lineage_consumed(NetSockOpcode::TcpRecv, 4104, 7, 41, 104, 12, 0);
        assert_eq!(
            window.observe_consumed(&legacy_zero_capacity_recv),
            TcpRequestConsumedObservation::Retained { lineage_index: 0 }
        );
        let recv = tcp_lineage_consumed(NetSockOpcode::TcpRecv, 4104, 7, 41, 105, 13, 4);
        assert_eq!(
            window.observe_consumed(&recv),
            TcpRequestConsumedObservation::Replaced { lineage_index: 0 }
        );
        let empty_receipt =
            tcp_lineage_receipt(&recv, NETWORK_SOCKET_RECEIPT_PHASE_RECV, 12, 41, 0, 0);
        assert_eq!(
            window.observe_receipt(&empty_receipt),
            TcpRequestConsumedObservation::Rejected
        );
        let out_of_order_receipt =
            tcp_lineage_receipt(&recv, NETWORK_SOCKET_RECEIPT_PHASE_RECV, 10, 41, 0, 8);
        assert_eq!(
            window.observe_receipt(&out_of_order_receipt),
            TcpRequestConsumedObservation::Rejected
        );
        assert_eq!(window.complete_count(), 0);
    }

    #[test]
    fn networkos_rejects_third_tcp_lineage_at_explicit_window_bound() {
        let mut window = RetainedTcpRequestConsumedWindow::EMPTY;
        for (index, pid) in [4104, 4105].into_iter().enumerate() {
            let open = tcp_lineage_consumed(
                NetSockOpcode::TcpOpen,
                pid,
                7 + index as u32,
                0,
                100 + index as u64,
                1 + index as u64,
                4,
            );
            assert_eq!(
                window.observe_consumed(&open),
                TcpRequestConsumedObservation::Retained {
                    lineage_index: index
                }
            );
        }
        let third = tcp_lineage_consumed(NetSockOpcode::TcpOpen, 4106, 9, 0, 300, 3, 4);
        assert_eq!(
            window.observe_consumed(&third),
            TcpRequestConsumedObservation::CapacityRejected
        );
        assert_eq!(
            window
                .lineages
                .iter()
                .filter(|lineage| lineage.open_consumed.is_some())
                .count(),
            ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_MAX_LINEAGES
        );
        assert!(
            window
                .lineages
                .iter()
                .all(|lineage| lineage.client_pid() != Some(4106))
        );
    }

    #[test]
    fn networkos_tcp_request_consumed_without_receipts_does_not_freeze_success_snapshot() {
        let _guard = NETWORKOS_TRACE_TEST_LOCK.lock();
        reset_artifact_stream_snapshot_state_for_test();
        const TEST_BUFFER_SIZE: usize = 4096;
        const TEST_FROZEN_BUFFER_SIZE: usize = TEST_BUFFER_SIZE * KLOG2_MAX_FROZEN_CHUNK_SLOTS;
        let mut buffer = KlogAlignedBuffer::<TEST_BUFFER_SIZE>::zeroed();
        let mut frozen = KlogAlignedBuffer::<TEST_FROZEN_BUFFER_SIZE>::zeroed();
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buffer.as_mut_slice(),
            frozen.as_mut_slice(),
            TEST_BUFFER_SIZE,
            ActorId::NetworkOS as u32,
            KlogProducerKind::NetworkOS,
            0,
        )
        .expect("init test ring");

        let _ = publish_artifact_stream_tick_with_ring(&mut ring);
        assert_eq!(ring.frozen_chunk_count(), 1);

        let open = emit_socket_request_consumed_to_ring(&mut ring, NetSockOpcode::TcpOpen, 60);
        let send = emit_socket_request_consumed_to_ring(&mut ring, NetSockOpcode::TcpSend, 61);
        let recv = emit_socket_request_consumed_to_ring(&mut ring, NetSockOpcode::TcpRecv, 62);

        assert_eq!(ring.frozen_chunk_count(), 1);
        assert!(!ring_frozen_contains_digest(&ring, &open.witness_digest.0));
        assert!(!ring_frozen_contains_digest(&ring, &send.witness_digest.0));
        assert!(!ring_frozen_contains_digest(&ring, &recv.witness_digest.0));
        assert!(
            !ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_FROZEN.load(Ordering::Acquire)
        );

        let _ = emit_socket_request_consumed_to_ring(&mut ring, NetSockOpcode::TcpRecv, 63);

        assert_eq!(ring.frozen_chunk_count(), 1);
    }

    #[test]
    fn networkos_reserves_snapshot_capacity_for_late_tcp_request_consumed() {
        let _guard = NETWORKOS_TRACE_TEST_LOCK.lock();
        reset_artifact_stream_snapshot_state_for_test();
        const TEST_BUFFER_SIZE: usize = 4096;
        const TEST_FROZEN_BUFFER_SIZE: usize = TEST_BUFFER_SIZE * KLOG2_MAX_FROZEN_CHUNK_SLOTS;
        let mut buffer = KlogAlignedBuffer::<TEST_BUFFER_SIZE>::zeroed();
        let mut frozen = KlogAlignedBuffer::<TEST_FROZEN_BUFFER_SIZE>::zeroed();
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buffer.as_mut_slice(),
            frozen.as_mut_slice(),
            TEST_BUFFER_SIZE,
            ActorId::NetworkOS as u32,
            KlogProducerKind::NetworkOS,
            0,
        )
        .expect("init test ring");

        let _ = publish_artifact_stream_tick_with_ring(&mut ring);
        assert_eq!(ring.frozen_chunk_count(), 1);

        for index in 0..KLOG2_MAX_FROZEN_CHUNK_SLOTS {
            emit_socket_receipt_to_ring_with_errno(
                &mut ring,
                NETWORK_SOCKET_RECEIPT_PHASE_SEND,
                NetSockOpcode::Send,
                300 + index as u64,
                -(abi::errno::EPERM as i32),
            );
            let _ = publish_artifact_stream_tick_with_ring(&mut ring);
        }

        assert!(
            ring.frozen_chunk_count() <= KLOG2_MAX_FROZEN_CHUNK_SLOTS - 2,
            "non-TCP evidence must reserve one completion snapshot for each retained TCP lineage"
        );

        let open = emit_socket_request_consumed_to_ring(&mut ring, NetSockOpcode::TcpOpen, 80);
        assert!(ring.frozen_chunk_count() <= KLOG2_MAX_FROZEN_CHUNK_SLOTS - 2);
        assert!(!ring_frozen_contains_digest(&ring, &open.witness_digest.0));

        for index in 0..KLOG2_MAX_FROZEN_CHUNK_SLOTS {
            emit_socket_receipt_to_ring_with_errno(
                &mut ring,
                NETWORK_SOCKET_RECEIPT_PHASE_SEND,
                NetSockOpcode::Send,
                400 + index as u64,
                -(abi::errno::EPERM as i32),
            );
            let _ = publish_artifact_stream_tick_with_ring(&mut ring);
        }
        assert!(
            ring.frozen_chunk_count() <= KLOG2_MAX_FROZEN_CHUNK_SLOTS - 2,
            "non-TCP evidence must continue preserving both lineage completion slots"
        );

        assert_eq!(reserved_tcp_request_consumed_snapshot_slots(), 2);
    }

    fn reset_artifact_stream_snapshot_state_for_test() {
        reset_artifact_stream_shared_rings_for_test();
        ARTIFACT_STREAM_DESCRIPTOR_PUBLISHED.store(false, Ordering::Release);
        ARTIFACT_STREAM_LAST_FRAME_CHUNK_SEQ.store(u64::MAX, Ordering::Release);
        ARTIFACT_STREAM_STATUS_EMITTED.store(false, Ordering::Release);
        ARTIFACT_STREAM_HANDOFF_LEN.store(0, Ordering::Release);
        ARTIFACT_STREAM_INITIAL_SNAPSHOT_PENDING.store(true, Ordering::Release);
        ARTIFACT_STREAM_SOCKET_PHASE_MASK.store(0, Ordering::Release);
        ARTIFACT_STREAM_SOCKET_SERVICE_PROVENANCE_SNAPSHOT_FROZEN.store(false, Ordering::Release);
        ARTIFACT_STREAM_SOCKET_LIFECYCLE_SNAPSHOT_FROZEN.store(false, Ordering::Release);
        ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_FROZEN.store(false, Ordering::Release);
        ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_PENDING
            .store(false, Ordering::Release);
        ARTIFACT_STREAM_EVIDENCE_SNAPSHOT_PENDING.store(false, Ordering::Release);
        *ARTIFACT_STREAM_LAST_SOCKET_RECEIPT_BUNDLE.lock() = RetainedSocketReceiptBundle::EMPTY;
        *ARTIFACT_STREAM_LAST_SOCKET_REQUEST_CONSUMED_BUNDLE.lock() =
            RetainedSocketRequestConsumedBundle::EMPTY;
        *ARTIFACT_STREAM_TCP_REQUEST_CONSUMED_WINDOW.lock() =
            RetainedTcpRequestConsumedWindow::EMPTY;
        ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_INVALIDATED.store(false, Ordering::Release);
        ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_INVALIDATION_PENDING
            .store(false, Ordering::Release);
        *ARTIFACT_STREAM_LAST_BACKPRESSURE_REPORT.lock() = None;
        ARTIFACT_STREAM_BACKPRESSURE_REPORT_FLUSHED.store(false, Ordering::Release);
        ARTIFACT_STREAM_BACKPRESSURE_SNAPSHOT_FROZEN.store(false, Ordering::Release);
    }

    fn mark_tcp_request_consumed_snapshot_complete_for_test() {
        ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_PENDING
            .store(false, Ordering::Release);
        ARTIFACT_STREAM_SOCKET_REQUEST_CONSUMED_TCP_SNAPSHOT_FROZEN.store(true, Ordering::Release);
    }

    fn reset_artifact_stream_shared_rings_for_test() {
        init_artifact_stream_shared_ring(
            artifact_stream_record_ring_base(),
            NETWORKOS_ARTIFACT_STREAM_RECORD_RING_SIZE,
        )
        .expect("reset artifact stream record ring");
        ARTIFACT_STREAM_RECORD_SEQ.store(1, Ordering::Release);
        ARTIFACT_STREAM_RECORD_RING_INIT.store(true, Ordering::Release);

        init_artifact_stream_shared_ring(
            artifact_stream_ack_record_ring_base(),
            NETWORKOS_ARTIFACT_STREAM_RECORD_RING_SIZE,
        )
        .expect("reset artifact stream ack record ring");
        ARTIFACT_STREAM_ACK_RECORD_RING_INIT.store(true, Ordering::Release);
    }

    fn emit_socket_receipt_to_ring(
        ring: &mut KlogRing<'_>,
        phase: u32,
        opcode: NetSockOpcode,
        sequence: u64,
    ) {
        emit_socket_receipt_to_ring_with_errno(ring, phase, opcode, sequence, 0);
    }

    fn emit_socket_receipt_to_ring_with_errno(
        ring: &mut KlogRing<'_>,
        phase: u32,
        opcode: NetSockOpcode,
        sequence: u64,
        errno: i32,
    ) {
        let payload = socket_receipt_payload_with_errno(phase, opcode, sequence, errno);
        let _ = emit_network_socket_receipt_to_ring(ring, &payload);
        let _ = note_network_socket_receipt_for_artifact_snapshot(&payload);
    }

    fn socket_receipt_payload_with_errno(
        phase: u32,
        opcode: NetSockOpcode,
        sequence: u64,
        errno: i32,
    ) -> NetworkSocketReceiptV1 {
        network_socket_receipt_seal_v1(NetworkSocketReceiptV1 {
            version: NETWORK_SOCKET_RECEIPT_VERSION_V1,
            phase,
            opcode: opcode as u32,
            errno,
            namespace_id: 1,
            socket_id: 0xabc,
            local_port: 11000,
            remote_port: 11001,
            req_id: sequence,
            trace_id: 0x1122_3344_5566_7788,
            payload_len: 4,
            source: NETWORK_SOCKET_RECEIPT_SOURCE_STRUCTURED_RUNTIME_EVENT,
            sequence,
            payload_digest: network_socket_payload_digest_v1(b"ping"),
            event_digest: Default::default(),
            receipt_digest: Default::default(),
        })
    }

    fn emit_socket_request_consumed_to_ring(
        ring: &mut KlogRing<'_>,
        opcode: NetSockOpcode,
        req_id: u64,
    ) -> NetworkSocketRequestConsumedV1 {
        let payload = socket_request_consumed_payload(opcode, req_id);
        let reemit = retained_socket_request_consumed_for_snapshot(&payload);
        let mut snapshot_due = false;
        for consumed in reemit.iter().flatten() {
            if emit_network_socket_request_consumed_to_ring(ring, consumed) {
                snapshot_due |=
                    note_network_socket_request_consumed_for_artifact_snapshot(consumed);
            }
        }
        let _ = emit_network_socket_request_consumed_to_ring(ring, &payload);
        snapshot_due |= note_network_socket_request_consumed_for_artifact_snapshot(&payload);
        if snapshot_due {
            let _ = publish_artifact_stream_tick_with_ring(ring);
        }
        payload
    }

    fn socket_request_consumed_payload(
        opcode: NetSockOpcode,
        req_id: u64,
    ) -> NetworkSocketRequestConsumedV1 {
        socket_request_consumed_payload_with_slot(
            opcode,
            req_id,
            abi::net::NET_XCHAN_V1_SLOT_USER_APP as u32,
        )
    }

    fn socket_request_consumed_payload_with_slot(
        opcode: NetSockOpcode,
        req_id: u64,
        slot_index: u32,
    ) -> NetworkSocketRequestConsumedV1 {
        network_socket_request_consumed_seal_v1(NetworkSocketRequestConsumedV1 {
            version: NETWORK_SOCKET_REQUEST_CONSUMED_VERSION_V1,
            slot_index,
            opcode: opcode as u32,
            namespace_id: 1,
            client_pid: 4104,
            socket_id: 1,
            local_port: 49152,
            remote_port: 443,
            req_id,
            trace_id: req_id,
            req_head: req_id as u32,
            req_tail: req_id as u32,
            payload_len: 4,
            source: NETWORK_SOCKET_RECEIPT_SOURCE_STRUCTURED_RUNTIME_EVENT,
            sequence: req_id,
            payload_digest: network_socket_payload_digest_v1(b"ping"),
            event_digest: Default::default(),
            witness_digest: Default::default(),
        })
    }

    fn tcp_lineage_consumed(
        opcode: NetSockOpcode,
        client_pid: u32,
        namespace_id: u32,
        socket_id: u32,
        req_id: u64,
        producer_event_seq: u64,
        payload_len: u32,
    ) -> NetworkSocketRequestConsumedV1 {
        network_socket_request_consumed_seal_v1(NetworkSocketRequestConsumedV1 {
            version: NETWORK_SOCKET_REQUEST_CONSUMED_VERSION_V1,
            slot_index: abi::net::NET_XCHAN_V1_SLOT_USER_APP as u32,
            opcode: opcode as u32,
            namespace_id,
            client_pid,
            socket_id,
            local_port: 49152,
            remote_port: 443,
            req_id,
            trace_id: req_id ^ 0x5a5a_0000,
            req_head: producer_event_seq as u32,
            req_tail: producer_event_seq as u32,
            payload_len,
            source: NETWORK_SOCKET_RECEIPT_SOURCE_STRUCTURED_RUNTIME_EVENT,
            sequence: producer_event_seq,
            payload_digest: network_socket_payload_digest_v1(b"ping"),
            event_digest: Default::default(),
            witness_digest: Default::default(),
        })
    }

    fn tcp_lineage_receipt(
        consumed: &NetworkSocketRequestConsumedV1,
        phase: u32,
        producer_event_seq: u64,
        socket_id: u32,
        errno: i32,
        payload_len: u32,
    ) -> NetworkSocketReceiptV1 {
        network_socket_receipt_seal_v1(NetworkSocketReceiptV1 {
            version: NETWORK_SOCKET_RECEIPT_VERSION_V1,
            phase,
            opcode: consumed.opcode,
            errno,
            namespace_id: consumed.namespace_id,
            socket_id,
            local_port: consumed.local_port,
            remote_port: consumed.remote_port,
            req_id: consumed.req_id,
            trace_id: consumed.trace_id,
            payload_len,
            source: NETWORK_SOCKET_RECEIPT_SOURCE_STRUCTURED_RUNTIME_EVENT,
            sequence: producer_event_seq,
            payload_digest: network_socket_payload_digest_v1(b"pong"),
            event_digest: Default::default(),
            receipt_digest: Default::default(),
        })
    }

    fn complete_tcp_lineage_for_test(
        window: &mut RetainedTcpRequestConsumedWindow,
        client_pid: u32,
        namespace_id: u32,
        socket_id: u32,
        req_id_start: u64,
        producer_event_seq_start: u64,
        recv_opcode: NetSockOpcode,
    ) -> [NetworkSocketRequestConsumedV1; 3] {
        let open = tcp_lineage_consumed(
            NetSockOpcode::TcpOpen,
            client_pid,
            namespace_id,
            0,
            req_id_start,
            producer_event_seq_start,
            4,
        );
        let lineage_index = window
            .lineages
            .iter()
            .position(|lineage| lineage.open_consumed.is_none())
            .expect("bounded lineage slot");
        assert_eq!(
            window.observe_consumed(&open),
            TcpRequestConsumedObservation::Retained { lineage_index }
        );
        let open_receipt = tcp_lineage_receipt(
            &open,
            NETWORK_SOCKET_RECEIPT_PHASE_OPEN,
            producer_event_seq_start,
            socket_id,
            0,
            0,
        );
        assert_eq!(
            window.observe_receipt(&open_receipt),
            TcpRequestConsumedObservation::Retained { lineage_index }
        );

        let send = tcp_lineage_consumed(
            NetSockOpcode::TcpSend,
            client_pid,
            namespace_id,
            socket_id,
            req_id_start + 1,
            producer_event_seq_start + 1,
            4,
        );
        assert_eq!(
            window.observe_consumed(&send),
            TcpRequestConsumedObservation::Retained { lineage_index }
        );
        let send_receipt = tcp_lineage_receipt(
            &send,
            NETWORK_SOCKET_RECEIPT_PHASE_SEND,
            producer_event_seq_start + 1,
            socket_id,
            0,
            4,
        );
        assert_eq!(
            window.observe_receipt(&send_receipt),
            TcpRequestConsumedObservation::Retained { lineage_index }
        );

        let recv = tcp_lineage_consumed(
            recv_opcode,
            client_pid,
            namespace_id,
            socket_id,
            req_id_start + 2,
            producer_event_seq_start + 2,
            4,
        );
        assert_eq!(
            window.observe_consumed(&recv),
            TcpRequestConsumedObservation::Retained { lineage_index }
        );
        let recv_receipt = tcp_lineage_receipt(
            &recv,
            NETWORK_SOCKET_RECEIPT_PHASE_RECV,
            producer_event_seq_start + 2,
            socket_id,
            0,
            8,
        );
        assert_eq!(
            window.observe_receipt(&recv_receipt),
            TcpRequestConsumedObservation::Completed { lineage_index }
        );
        [open, send, recv]
    }

    fn backpressure_report_payload(sequence: u64) -> NetworkBackpressureReportV1 {
        backpressure_report_payload_with_reason(sequence, NETWORK_BACKPRESSURE_REASON_TX_QUEUE_FULL)
    }

    fn backpressure_report_payload_with_reason(
        sequence: u64,
        reason_code: u16,
    ) -> NetworkBackpressureReportV1 {
        network_backpressure_report_seal_v1(NetworkBackpressureReportV1 {
            version: NETWORK_BACKPRESSURE_REPORT_VERSION_V1,
            reason_code,
            queue_kind: NETWORK_BACKPRESSURE_QUEUE_KIND_RESPONSE_LANE,
            namespace_id: 68,
            socket_id: 0xabc,
            local_port: 11986,
            remote_port: 0,
            req_id: sequence,
            trace_id: 0x1122_3344_5566_7700 + sequence,
            observed_depth: 1,
            capacity: 1,
            waitset_bits: abi::waitset::WAITSET_TIMER0,
            source: NETWORK_EVIDENCE_SOURCE_STRUCTURED_RUNTIME_EVENT,
            reserved0: 0,
            sequence,
            drop_range_digest: Default::default(),
            evidence_digest: Default::default(),
            report_digest: Default::default(),
        })
    }

    fn artifact_stream_handoff_buffer_contains(needle: &[u8]) -> bool {
        let len = ARTIFACT_STREAM_HANDOFF_LEN
            .load(Ordering::Acquire)
            .min(NETWORKOS_ARTIFACT_STREAM_HANDOFF_BUFFER_SIZE);
        unsafe {
            let buffer = &*ARTIFACT_STREAM_HANDOFF_BUFFER.0.get();
            buffer[..len]
                .windows(needle.len())
                .any(|window| window == needle)
        }
    }

    fn ring_frozen_contains_schema_event(ring: &KlogRing<'_>, event: KlogEventId) -> bool {
        let event = schema_event(event as u32).to_le_bytes();
        for slot_index in 0..KLOG2_MAX_FROZEN_CHUNK_SLOTS {
            let Some(bytes) = ring.frozen_chunk_bytes(slot_index) else {
                continue;
            };
            if bytes.windows(event.len()).any(|window| window == event) {
                return true;
            }
        }
        false
    }

    fn ring_frozen_slot_contains_digest(
        ring: &KlogRing<'_>,
        slot_index: usize,
        digest: &[u8; 32],
    ) -> bool {
        ring.frozen_chunk_bytes(slot_index)
            .is_some_and(|bytes| bytes.windows(digest.len()).any(|window| window == digest))
    }

    fn ring_frozen_contains_digest(ring: &KlogRing<'_>, digest: &[u8; 32]) -> bool {
        (0..KLOG2_MAX_FROZEN_CHUNK_SLOTS)
            .any(|slot_index| ring_frozen_slot_contains_digest(ring, slot_index, digest))
    }

    fn ring_contains_schema_event_in_ring(ring: &KlogRing<'_>, event: KlogEventId) -> bool {
        let event_bytes = schema_event(event as u32).to_le_bytes();
        if ring
            .committed_bytes()
            .windows(event_bytes.len())
            .any(|window| window == event_bytes)
        {
            return true;
        }
        ring_frozen_contains_schema_event(ring, event)
    }
}
