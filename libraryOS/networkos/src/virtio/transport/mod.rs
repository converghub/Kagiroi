#[cfg(feature = "codex-host-callback")]
mod callback;
extern crate alloc;

use super::pci_layout::{VirtioNetConfig, VirtioPciCommonCfg};
use super::queue::{
    DmaArena, Queue, QueueContractFailureV1, QueuePairCleanupCustodyV1, QueuePublicationIdentityV1,
    VirtioNetHdrMrgRxbuf,
};
use super::stats::TelemetryStream;
use crate::arch::{DMA_UVA_BASE, PCI_MMIO_BASE, SCHED_HZ, mfence, mfence_lfence};
use crate::net::local_tcp::{Client as LocalClient, LocalTcp};
use crate::net::socket::NetSockState;
use crate::net::{
    DEFAULT_DNS_IP, DEFAULT_GATEWAY_IP, DEFAULT_IP, DEFAULT_NETMASK, DHCP_CLIENT_PORT,
    DHCP_SERVER_PORT, DNS_CLIENT_PORT, DNS_DEFAULT_PORT, DNS_MAX_CNAME_DEPTH, DNS_TTL_MAX,
    DNS_TTL_MIN, IcmpEchoRequestInput, Ipv4Addr, Ipv6Addr, MacAddr, NamespaceRoute,
    NetNamespacePolicy, TCP_DEFAULT_WINDOW, TcpSegmentInput, TcpSegmentV6Input, UDP_ECHO_PORT,
    UdpDatagramInput, UdpDatagramV6Input, UdpStatusReplyInput, build_arp_reply, build_arp_request,
    build_icmp_echo_request, build_tcp_segment, build_tcp_segment_v6, build_udp_datagram,
    build_udp_datagram_v6, build_udp_status_reply,
};
use crate::proto::dhcp::{DhcpClient, DhcpOffer, DhcpPhase};
use crate::proto::dns::{DNS_QTYPE_A, DNS_QTYPE_AAAA, DnsClient, DnsOverride, DnsPhase};
use crate::proto::tcp::{TcpConn, TcpPhase};
use crate::serial_println;
use abi::bootchk::BootchkQueueError;
use abi::net::{NET_QUEUE_HEALTH_FLAG_CONTAMINATED, NET_QUEUE_HEALTH_VERSION_V1, NetQueueHealthV1};
use abi::proof::Digest256;
use alloc::boxed::Box;
use alloc::vec;
use alloc::vec::Vec;
use core::mem;
use core::ptr;
use core::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use kagiroi_compat_rt as lc;
use kagiroi_compat_rt::net_socket::{
    NetSockRingSnapshotV1, NetSockRpcMsg, NetSockServerIpc, NetSockServerIpcV1Slot,
};
use kagiroi_compat_rt::{map_caps_slice, sys_exo_map_caps};
use libos_common::bootinfo::BootInfo;
use libos_common::cap::{Capability, Perm, Rights};
use libos_common::diagnostics;
use libos_common::dma::{DmaCapabilityRoleV1, DmaManager, lease_boot_dma_role};
use libos_common::query_telemetry;
use libos_common::resid::ResId;
use libos_common::task::WaitSet;
use libos_common::telemetry_ring as diag_ring;
use libos_common::{Error, Result};
use memoryos::pager;
use spin::Mutex;

mod connection;
mod dhcp;
mod dns;
mod pci;
mod queue_reset;
mod receive_order;
mod rx;
mod send_window;
mod socket;
mod status;
pub(crate) mod stream_rx;
mod tcp;
mod tcp_info;
mod tx;

use pci::*;
pub(crate) use socket::trace_sent_v1_response;
use status::{NetStats, StatusCache, StatusRateLimiter};

pub(super) struct TcpIngestInput<'a> {
    pub(super) src_ip: Ipv4Addr,
    pub(super) src_port: u16,
    pub(super) dst_port: u16,
    pub(super) seq: u32,
    pub(super) ack: u32,
    pub(super) flags: u16,
    pub(super) window: u16,
    pub(super) options: &'a [u8],
    pub(super) payload: &'a [u8],
}

pub(super) struct TcpIngestV6Input<'a> {
    pub(super) src_ip: Ipv6Addr,
    pub(super) src_port: u16,
    pub(super) dst_port: u16,
    pub(super) seq: u32,
    pub(super) ack: u32,
    pub(super) flags: u16,
    pub(super) window: u16,
    pub(super) options: &'a [u8],
    pub(super) payload: &'a [u8],
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TcpIngressReady {
    pub(super) slot_index: usize,
    pub(super) sock_id: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct TcpOpenCompletion {
    pub(super) tcp_slot_index: usize,
    pub(super) owner_slot_index: usize,
    pub(super) opcode: u32,
    pub(super) req_id: u64,
    pub(super) trace_id: u64,
    pub(super) dst_ip: Ipv4Addr,
    pub(super) dst_ip6: Ipv6Addr,
    pub(super) dst_port: u16,
    pub(super) errno: i32,
    pub(super) sock_id: u32,
}

#[derive(Debug, PartialEq, Eq)]
pub(super) struct TxPublicationReceiptV1 {
    pub(super) publication: QueuePublicationIdentityV1,
}

#[derive(Debug)]
#[allow(
    dead_code,
    reason = "typed publication failures retain exact queue and notify identities for diagnostic custody"
)]
pub(super) enum TxPublicationErrorV1 {
    Rejected(Error),
    QueueContract(QueueContractFailureV1),
    Indeterminate {
        publication: QueuePublicationIdentityV1,
        notify_error: Error,
    },
}

pub(super) type TxPublicationResultV1 =
    core::result::Result<TxPublicationReceiptV1, TxPublicationErrorV1>;

impl From<Error> for TxPublicationErrorV1 {
    fn from(error: Error) -> Self {
        Self::Rejected(error)
    }
}

fn boot_probe_requires_constructor_abort_v1(
    error: &TxPublicationErrorV1,
    device_lease_live: bool,
) -> bool {
    !device_lease_live
        || matches!(
            error,
            TxPublicationErrorV1::QueueContract(_)
                | TxPublicationErrorV1::Indeterminate { .. }
                | TxPublicationErrorV1::Rejected(Error::PermissionDenied)
        )
}

// virtio-net の DMA は、まず「デバイス書き戻り可視性」を優先して UC でマップする。
// 受信（used ring / RX buffer）はデバイス所有であり、WB+clflush による同期は
// writeback が混ざるとデバイス書き込みを潰し得るため、少なくとも bringup 段階では避ける。
const DMA_MAP_UC_DEFAULT: bool = true;

static NETWORK_RX_READY_WAITSET_READINESS_SEQ: AtomicU64 = AtomicU64::new(0);

#[inline(always)]
fn network_rx_ready_waitset_trace_id(
    namespace_id: u32,
    slot_index: usize,
    socket_id: u32,
    sequence: u64,
) -> u64 {
    let trace_id = 0x5258_5244_5900_0000u64
        ^ ((u64::from(namespace_id) & 0xffff) << 40)
        ^ (((slot_index as u64) & 0xffff) << 24)
        ^ ((u64::from(socket_id) & 0xffff) << 8)
        ^ (sequence & 0xff);
    if trace_id == 0 {
        sequence.max(1)
    } else {
        trace_id
    }
}

#[inline(always)]
fn network_rx_ready_waitset_readiness_payload(
    namespace_id: u32,
    slot_index: usize,
    socket_id: u32,
    local_port: u16,
    remote_port: u16,
    reason_code: u16,
    waitset_bits: u64,
    sequence: u64,
) -> abi::net::NetworkWaitsetReadinessV1 {
    abi::net::network_waitset_readiness_seal_v1(abi::net::NetworkWaitsetReadinessV1 {
        version: abi::net::NETWORK_WAITSET_READINESS_VERSION_V1,
        reason_code,
        queue_kind: abi::net::NETWORK_BACKPRESSURE_QUEUE_KIND_RX_READY_HINT,
        namespace_id,
        socket_id,
        local_port,
        remote_port,
        req_id: sequence.max(1),
        trace_id: network_rx_ready_waitset_trace_id(namespace_id, slot_index, socket_id, sequence),
        waitset_bits,
        wake_reason: u32::from(reason_code),
        source: abi::net::NETWORK_EVIDENCE_SOURCE_STRUCTURED_RUNTIME_EVENT,
        sequence,
        evidence_digest: Default::default(),
        readiness_digest: Default::default(),
    })
}

#[inline(always)]
fn emit_network_rx_ready_waitset_readiness(
    namespace_id: u32,
    slot_index: usize,
    socket_id: u32,
    local_port: u16,
    remote_port: u16,
    reason_code: u16,
    waitset_bits: u64,
) {
    if socket_id == 0 {
        return;
    }
    let sequence = NETWORK_RX_READY_WAITSET_READINESS_SEQ.fetch_add(1, AtomicOrdering::Relaxed) + 1;
    let payload = network_rx_ready_waitset_readiness_payload(
        namespace_id,
        slot_index,
        socket_id,
        local_port,
        remote_port,
        reason_code,
        waitset_bits,
        sequence,
    );
    crate::trace::emit_network_waitset_readiness(&payload);
}

fn write_be16(buf: &mut [u8], value: u16) {
    buf[0] = (value >> 8) as u8;
    buf[1] = value as u8;
}

fn write_be32(buf: &mut [u8], value: u32) {
    buf[0] = (value >> 24) as u8;
    buf[1] = (value >> 16) as u8;
    buf[2] = (value >> 8) as u8;
    buf[3] = value as u8;
}

const TELEMETRY_STREAM_PORT: u16 = 10001;
const TELEMETRY_STREAM_SRC_PORT: u16 = 10002;
pub(crate) const TELEMETRY_STREAM_POLL_INTERVAL: u64 = 64;
pub(crate) const TELEMETRY_STREAM_TICK_INTERVAL: u64 = 120;
pub(crate) const TELEMETRY_STREAM_BACKOFF_SAMPLES: u64 = 256;
const TELEMETRY_STREAM_PROC_ENTRIES: usize = 8;
const TELEMETRY_STREAM_MAX_PAYLOAD: usize = 1024;
const ARP_INTERVAL_TICKS: u64 = 256;
const ND_INTERVAL_TICKS: u64 = 256;
const ND_CACHE_SIZE: usize = 8;
const TCP_MAX_SOCKETS: usize = abi::net::NETOS_VIRTIO_TCP_MAX_SOCKETS;

// MMIO ページを順に 4KiB ずつ配置
const PCI_MMIO_STRIDE: usize = 0x1000;
const MAX_MAPPED_CAPS: usize = 6;

const VIRTIO_PCI_VENDOR_ID: u16 = 0x1AF4;
const VIRTIO_PCI_NET_MODERN_DEVICE_ID: u16 = 0x1041;

const VIRTIO_STATUS_ACKNOWLEDGE: u8 = 1;
const VIRTIO_STATUS_DRIVER: u8 = 2;
const VIRTIO_STATUS_DRIVER_OK: u8 = 4;
const VIRTIO_STATUS_FEATURES_OK: u8 = 8;

const VIRTIO_F_VERSION_1: u64 = 1 << 32;
// QEMU `iommu_platform=on` 経路ではこの feature を受理しないと FEATURES_OK が落ちる。
const VIRTIO_F_ACCESS_PLATFORM: u64 = 1 << 33;
const VIRTIO_NET_F_MAC: u64 = 1 << 5;
const VIRTIO_NET_F_MRG_RXBUF: u64 = 1 << 15;
const VIRTIO_NET_F_STATUS: u64 = 1 << 16;

pub(crate) const VIRTQ_DESC_F_WRITE: u16 = 2;

const TX_QUEUE_SIZE: u16 = 8;
const MAX_RX_QUEUE_SIZE: u16 = 256;

// Select only queues that fit the exact verified DMA partition. Keep the TX
// queue independent: its publication budget is the number of actual TX slots.
fn rx_queue_depth(maximum: u16, pages: usize) -> Option<u16> {
    let limit = match pages {
        abi::net::NETWORK_DMA_BURST_PAGES => MAX_RX_QUEUE_SIZE,
        abi::net::NETWORK_DMA_LEGACY_PAGES => 16,
        _ => return None,
    };
    [MAX_RX_QUEUE_SIZE, 128, 64, 32, 16, 8]
        .into_iter()
        .find(|&size| size <= maximum.min(limit))
}
pub(crate) const TX_HDR_LEN: usize = 12; // virtio-net hdr (mrg_rxbuf layout; TX では末尾は 0 埋め)
pub(crate) const RX_HDR_LEN_MRG: usize = 12; // virtio_net_hdr_mrg_rxbuf (RX)
pub(crate) const ETHERNET_HEADER_LEN: usize = 14;
const NET_PAYLOAD_LEN: usize = 1600; // Ethernet MTU(1500) + VLAN等の余裕込み
pub(crate) const NET_BUF_STRIDE: usize = RX_HDR_LEN_MRG + NET_PAYLOAD_LEN;
#[derive(Default)]
struct MappedCap {
    cap_page_idx: usize,
    base_uva: usize,
    #[allow(
        dead_code,
        reason = "exact producer capability remains recovery provenance while the mapping is live or quarantined"
    )]
    capability: Capability,
}

const NET_INIT_QUEUE_CAPACITY_V1: usize = 2;
const NET_REQUIRED_QUEUE_COUNT_V1: u16 = 2;
const VIRTIO_MSIX_NO_VECTOR_V1: u16 = 0xFFFF;
const NET_DEVICE_RESET_OBSERVATION_LIMIT_V1: usize = 8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NetDeviceStopFailureV1 {
    DeviceLeaseUnavailable,
    DeviceLeaseGenerationExhausted,
    StaleDeviceLease,
    MissingInterruptCustody,
    QueueSelectMismatch,
    QueueResetMismatch,
    QueueConfigurationMismatch,
    InterruptConfigurationDiverged,
    InterruptMaskMismatch,
    DeviceResetMismatch,
    DmaUnregisterFailed,
    DmaUnmapFailed,
    ConfigUnmapFailed,
    IllegalDeviceTransition,
    IllegalCloseTransition,
    CleanupIdentityMismatch,
    TxPublicationIndeterminate,
    CommitMissingDmaManager,
    CommitMissingDmaMapping,
    CommitMissingDeviceLease,
    CommitMissingCloseReceipt,
    CommitMissingInterruptCustody,
    CommitMissingConfigCustody,
    CommitQueueCustodyAlreadyExtracted,
    QueueContractViolation(QueueContractFailureV1),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NetDeviceIdentityV1 {
    owner_pid: u32,
    generation: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NetDeviceLeasePhaseV1 {
    Initializing,
    Live,
    Closing,
    Retired,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum NetClosePhaseV1 {
    Open,
    DeviceStopNotRequired,
    InterruptMasked,
    DeviceReset,
    QueuesObserved,
    DmaRetired,
    DmaUnmapped,
    ConfigUnmapped,
    Complete,
}

#[allow(
    dead_code,
    reason = "exact interrupt before-state remains recovery provenance"
)]
#[derive(Clone, Copy)]
struct NetInterruptBeforeStateV1 {
    common_addr: usize,
    msix_entry_addr: usize,
    entry_words: [u32; 4],
    msix_config: u16,
    queue_select: u16,
    queue_vectors: [u16; NET_INIT_QUEUE_CAPACITY_V1],
    queue_vectors_observed: u16,
    queue_count: u16,
}

#[allow(dead_code, reason = "partial programming prefix is retained exactly")]
#[derive(Clone, Copy)]
struct NetInterruptProgrammedStateV1 {
    msix_config_after: u16,
    msix_config_observed: bool,
    queue_vectors_after: [u16; NET_INIT_QUEUE_CAPACITY_V1],
    queue_vectors_observed: u16,
    queue_select_after: u16,
    queue_select_observed: bool,
}

#[allow(dead_code, reason = "interrupt custody remains live or quarantined")]
struct NetInterruptConfigurationReceiptV1 {
    before: NetInterruptBeforeStateV1,
    programmed: NetInterruptProgrammedStateV1,
}

#[allow(
    dead_code,
    reason = "partial interrupt close readbacks are recovery provenance"
)]
#[derive(Clone, Copy)]
struct NetInterruptStopReceiptV1 {
    entry_words_before_close: [u32; 4],
    entry_words_before_observed: bool,
    entry_words_after: [u32; 4],
    entry_words_after_observed: bool,
    msix_config_after: u16,
    msix_config_observed: bool,
    queue_vectors_after: [u16; NET_INIT_QUEUE_CAPACITY_V1],
    queue_vectors_observed: u16,
    queue_select_after: u16,
    queue_select_observed: bool,
}

impl NetInterruptStopReceiptV1 {
    const fn empty() -> Self {
        Self {
            entry_words_before_close: [0; 4],
            entry_words_before_observed: false,
            entry_words_after: [0; 4],
            entry_words_after_observed: false,
            msix_config_after: 0,
            msix_config_observed: false,
            queue_vectors_after: [VIRTIO_MSIX_NO_VECTOR_V1; NET_INIT_QUEUE_CAPACITY_V1],
            queue_vectors_observed: 0,
            queue_select_after: 0,
            queue_select_observed: false,
        }
    }
}

#[allow(
    dead_code,
    reason = "post-reset queue observations are recovery provenance"
)]
#[derive(Clone, Copy)]
struct NetQueueStopReceiptV1 {
    queue_count: u16,
    queue_select_before: u16,
    queue_select_before_observed: bool,
    enable_after_reset: [u16; NET_INIT_QUEUE_CAPACITY_V1],
    queues_observed: u16,
    queue_select_after: u16,
    queue_select_after_observed: bool,
}

impl NetQueueStopReceiptV1 {
    const fn empty() -> Self {
        Self {
            queue_count: 0,
            queue_select_before: 0,
            queue_select_before_observed: false,
            enable_after_reset: [u16::MAX; NET_INIT_QUEUE_CAPACITY_V1],
            queues_observed: 0,
            queue_select_after: 0,
            queue_select_after_observed: false,
        }
    }
}

#[allow(dead_code, reason = "device reset readback is recovery provenance")]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NetDeviceResetReceiptV1 {
    status_before: u8,
    status_before_observed: bool,
    reset_write_submitted: bool,
    status_observations: [u8; NET_DEVICE_RESET_OBSERVATION_LIMIT_V1],
    observations: u8,
}

impl NetDeviceResetReceiptV1 {
    const fn empty() -> Self {
        Self {
            status_before: 0,
            status_before_observed: false,
            reset_write_submitted: false,
            status_observations: [u8::MAX; NET_DEVICE_RESET_OBSERVATION_LIMIT_V1],
            observations: 0,
        }
    }
}

#[allow(
    dead_code,
    reason = "exact successful mapping closes remain in the prefix receipt"
)]
#[derive(Clone, Copy)]
struct NetConfigMappingCloseReceiptV1 {
    cap_page_idx: usize,
    base_uva: usize,
    capability_res_id: u32,
}

#[allow(
    dead_code,
    reason = "progressive close receipt is retained through quarantine"
)]
struct NetDeviceCloseReceiptV1 {
    identity: NetDeviceIdentityV1,
    phase: NetClosePhaseV1,
    device_stop_not_required: bool,
    initial_reset: NetDeviceResetReceiptV1,
    interrupt: NetInterruptStopReceiptV1,
    reset: NetDeviceResetReceiptV1,
    queues: NetQueueStopReceiptV1,
    dma_region_id: Option<u32>,
    dma_region_retired: bool,
    dma_mapping_closed: bool,
    cfg_mapping_expected: u8,
    cfg_mapping_closed: u8,
    cfg_receipts: [Option<NetConfigMappingCloseReceiptV1>; MAX_MAPPED_CAPS],
    indeterminate_tx: [Option<QueuePublicationIdentityV1>; TX_QUEUE_SIZE as usize],
    indeterminate_rx: Vec<Option<QueuePublicationIdentityV1>>,
    incomplete: Option<NetDeviceStopFailureV1>,
}

impl NetDeviceCloseReceiptV1 {
    fn new(identity: NetDeviceIdentityV1) -> Self {
        Self {
            identity,
            phase: NetClosePhaseV1::Open,
            device_stop_not_required: false,
            initial_reset: NetDeviceResetReceiptV1::empty(),
            interrupt: NetInterruptStopReceiptV1::empty(),
            reset: NetDeviceResetReceiptV1::empty(),
            queues: NetQueueStopReceiptV1::empty(),
            dma_region_id: None,
            dma_region_retired: false,
            dma_mapping_closed: false,
            cfg_mapping_expected: 0,
            cfg_mapping_closed: 0,
            cfg_receipts: [None; MAX_MAPPED_CAPS],
            indeterminate_tx: [None; TX_QUEUE_SIZE as usize],
            indeterminate_rx: Vec::new(),
            incomplete: None,
        }
    }

    fn expect_phase(
        &self,
        expected: NetClosePhaseV1,
    ) -> core::result::Result<(), NetDeviceStopFailureV1> {
        if self.phase == expected {
            Ok(())
        } else {
            Err(NetDeviceStopFailureV1::StaleDeviceLease)
        }
    }

    fn advance(
        &mut self,
        expected: NetClosePhaseV1,
        next: NetClosePhaseV1,
    ) -> core::result::Result<(), NetDeviceStopFailureV1> {
        self.expect_phase(expected)?;
        if !legal_close_transition_v1(expected, next) {
            return Err(NetDeviceStopFailureV1::IllegalCloseTransition);
        }
        self.phase = next;
        Ok(())
    }

    fn mark_device_stop_not_required(
        &mut self,
    ) -> core::result::Result<(), NetDeviceStopFailureV1> {
        self.expect_phase(NetClosePhaseV1::Open)?;
        self.device_stop_not_required = true;
        self.advance(
            NetClosePhaseV1::Open,
            NetClosePhaseV1::DeviceStopNotRequired,
        )?;
        self.advance(
            NetClosePhaseV1::DeviceStopNotRequired,
            NetClosePhaseV1::QueuesObserved,
        )?;
        Ok(())
    }

    fn record_cfg_close_infallible(&mut self, mapping: &MappedCap) {
        let index = usize::from(self.cfg_mapping_closed);
        let capability_res_id =
            unsafe { ptr::read_unaligned(ptr::addr_of!(mapping.capability.res_id)) };
        self.cfg_receipts[index] = Some(NetConfigMappingCloseReceiptV1 {
            cap_page_idx: mapping.cap_page_idx,
            base_uva: mapping.base_uva,
            capability_res_id,
        });
        self.cfg_mapping_closed = self.cfg_mapping_closed.saturating_add(1);
    }

    fn record_indeterminate_tx(
        &mut self,
        publication: QueuePublicationIdentityV1,
    ) -> core::result::Result<(), NetDeviceStopFailureV1> {
        let index = usize::from(publication.descriptor_id);
        if publication.queue_index != 1
            || publication.device_generation != self.identity.generation
            || index >= self.indeterminate_tx.len()
        {
            return Err(NetDeviceStopFailureV1::CleanupIdentityMismatch);
        }
        if let Some(existing) = self.indeterminate_tx[index] {
            return if existing == publication {
                Ok(())
            } else {
                Err(NetDeviceStopFailureV1::CleanupIdentityMismatch)
            };
        }
        self.indeterminate_tx[index] = Some(publication);
        Ok(())
    }

    // Reserve before the first publication. Rollback records never allocate.
    fn prepare_rx(&mut self, depth: u16) -> Result<()> {
        if !(8..=MAX_RX_QUEUE_SIZE).contains(&depth)
            || !depth.is_power_of_two()
            || !self.indeterminate_rx.is_empty()
        {
            return Err(Error::InvalidArgument);
        }
        self.indeterminate_rx
            .try_reserve_exact(usize::from(depth))
            .map_err(|_| Error::IOError)?;
        self.indeterminate_rx.resize(usize::from(depth), None);
        Ok(())
    }

    fn record_indeterminate_rx(
        &mut self,
        publication: QueuePublicationIdentityV1,
    ) -> core::result::Result<(), NetDeviceStopFailureV1> {
        let index = usize::from(publication.descriptor_id);
        if publication.queue_index != 0
            || publication.device_generation != self.identity.generation
            || index >= self.indeterminate_rx.len()
        {
            return Err(NetDeviceStopFailureV1::CleanupIdentityMismatch);
        }
        if let Some(existing) = self.indeterminate_rx[index] {
            return if existing == publication {
                Ok(())
            } else {
                Err(NetDeviceStopFailureV1::CleanupIdentityMismatch)
            };
        }
        self.indeterminate_rx[index] = Some(publication);
        Ok(())
    }
}

const fn legal_device_transition_v1(
    from: NetDeviceLeasePhaseV1,
    to: NetDeviceLeasePhaseV1,
) -> bool {
    matches!(
        (from, to),
        (
            NetDeviceLeasePhaseV1::Initializing,
            NetDeviceLeasePhaseV1::Live | NetDeviceLeasePhaseV1::Closing
        ) | (NetDeviceLeasePhaseV1::Live, NetDeviceLeasePhaseV1::Closing)
            | (
                NetDeviceLeasePhaseV1::Closing,
                NetDeviceLeasePhaseV1::Retired
            )
    )
}

const fn legal_close_transition_v1(from: NetClosePhaseV1, to: NetClosePhaseV1) -> bool {
    matches!(
        (from, to),
        (NetClosePhaseV1::Open, NetClosePhaseV1::InterruptMasked)
            | (
                NetClosePhaseV1::Open,
                NetClosePhaseV1::DeviceStopNotRequired
            )
            | (
                NetClosePhaseV1::DeviceStopNotRequired,
                NetClosePhaseV1::QueuesObserved
            )
            | (
                NetClosePhaseV1::InterruptMasked,
                NetClosePhaseV1::DeviceReset
            )
            | (
                NetClosePhaseV1::DeviceReset,
                NetClosePhaseV1::QueuesObserved
            )
            | (NetClosePhaseV1::QueuesObserved, NetClosePhaseV1::DmaRetired)
            | (NetClosePhaseV1::DmaRetired, NetClosePhaseV1::DmaUnmapped)
            | (
                NetClosePhaseV1::DmaUnmapped,
                NetClosePhaseV1::ConfigUnmapped
            )
            | (NetClosePhaseV1::ConfigUnmapped, NetClosePhaseV1::Complete)
    )
}

fn validate_dataplane_generations_v1(
    identity: NetDeviceIdentityV1,
    phase: NetDeviceLeasePhaseV1,
    rx_generation: u64,
    tx_generation: u64,
) -> core::result::Result<(), QueueContractFailureV1> {
    if phase != NetDeviceLeasePhaseV1::Live
        || rx_generation != identity.generation
        || tx_generation != identity.generation
    {
        Err(QueueContractFailureV1::WrongGeneration)
    } else {
        Ok(())
    }
}

const fn queue_contract_quarantine_reason_v1(
    failure: QueueContractFailureV1,
) -> NetDeviceStopFailureV1 {
    NetDeviceStopFailureV1::QueueContractViolation(failure)
}

fn validate_cleanup_identity_v1(
    lease_identity: NetDeviceIdentityV1,
    lease_phase: NetDeviceLeasePhaseV1,
    receipt_identity: NetDeviceIdentityV1,
) -> core::result::Result<(), NetDeviceStopFailureV1> {
    if lease_phase == NetDeviceLeasePhaseV1::Closing && lease_identity == receipt_identity {
        Ok(())
    } else {
        Err(NetDeviceStopFailureV1::CleanupIdentityMismatch)
    }
}

#[allow(dead_code, reason = "quarantine owns every exact cleanup authority")]
enum NetQueueCleanupCustodyV1 {
    PreQueueInit,
    Pair(QueuePairCleanupCustodyV1),
}

#[allow(dead_code, reason = "quarantine owns every exact cleanup authority")]
type NetworkEndpointDma =
    libos_common::dma::PollingEndpointDma<{ abi::iommu_bootinfo::PURPOSE_NETWORK }>;
#[allow(dead_code, reason = "all device authority remains in the quarantine")]
struct NetCleanupAuthorityV1 {
    endpoint_dma: Option<NetworkEndpointDma>,
    dma_manager: Option<DmaManager>,
    dma_mapping_bytes: usize,
    cfg_mappings: Vec<MappedCap>,
    interrupt_configuration: Option<NetInterruptConfigurationReceiptV1>,
    queue_custody: NetQueueCleanupCustodyV1,
    close_receipt: NetDeviceCloseReceiptV1,
    failure: NetDeviceStopFailureV1,
}

#[allow(
    dead_code,
    reason = "quarantine slot intentionally retains exact identity and cleanup authority until an explicit recovery design exists"
)]
enum NetDeviceSlotV1 {
    Vacant,
    Initializing(NetDeviceIdentityV1),
    Live(NetDeviceIdentityV1),
    Closing(NetDeviceIdentityV1),
    Quarantined {
        identity: NetDeviceIdentityV1,
        authority: NetCleanupAuthorityV1,
    },
}

struct NetDeviceLeaseRegistryV1 {
    next_generation: u64,
    slot: NetDeviceSlotV1,
}

impl NetDeviceLeaseRegistryV1 {
    const fn new() -> Self {
        Self {
            next_generation: 1,
            slot: NetDeviceSlotV1::Vacant,
        }
    }

    fn reserve(
        &mut self,
        owner_pid: u32,
    ) -> core::result::Result<NetDeviceIdentityV1, NetDeviceStopFailureV1> {
        if !matches!(self.slot, NetDeviceSlotV1::Vacant) {
            return Err(NetDeviceStopFailureV1::DeviceLeaseUnavailable);
        }
        let generation = self.next_generation;
        self.next_generation = generation
            .checked_add(1)
            .ok_or(NetDeviceStopFailureV1::DeviceLeaseGenerationExhausted)?;
        let identity = NetDeviceIdentityV1 {
            owner_pid,
            generation,
        };
        self.slot = NetDeviceSlotV1::Initializing(identity);
        Ok(identity)
    }

    fn transition(
        &mut self,
        identity: NetDeviceIdentityV1,
        expected: NetDeviceLeasePhaseV1,
        next: NetDeviceLeasePhaseV1,
    ) -> core::result::Result<(), NetDeviceStopFailureV1> {
        if !legal_device_transition_v1(expected, next) {
            return Err(NetDeviceStopFailureV1::IllegalDeviceTransition);
        }
        let matches_expected = match (&self.slot, expected) {
            (NetDeviceSlotV1::Initializing(current), NetDeviceLeasePhaseV1::Initializing)
            | (NetDeviceSlotV1::Live(current), NetDeviceLeasePhaseV1::Live)
            | (NetDeviceSlotV1::Closing(current), NetDeviceLeasePhaseV1::Closing) => {
                *current == identity
            }
            _ => false,
        };
        if !matches_expected {
            return Err(NetDeviceStopFailureV1::StaleDeviceLease);
        }
        self.slot = match next {
            NetDeviceLeasePhaseV1::Live => NetDeviceSlotV1::Live(identity),
            NetDeviceLeasePhaseV1::Closing => NetDeviceSlotV1::Closing(identity),
            NetDeviceLeasePhaseV1::Retired => NetDeviceSlotV1::Vacant,
            NetDeviceLeasePhaseV1::Initializing => {
                return Err(NetDeviceStopFailureV1::StaleDeviceLease);
            }
        };
        Ok(())
    }

    fn require_closing(
        &self,
        identity: NetDeviceIdentityV1,
    ) -> core::result::Result<(), NetDeviceStopFailureV1> {
        if matches!(&self.slot, NetDeviceSlotV1::Closing(current) if *current == identity) {
            Ok(())
        } else {
            Err(NetDeviceStopFailureV1::CleanupIdentityMismatch)
        }
    }

    fn quarantine(
        &mut self,
        identity: NetDeviceIdentityV1,
        expected: NetDeviceLeasePhaseV1,
        authority: NetCleanupAuthorityV1,
    ) -> core::result::Result<(), NetCleanupAuthorityV1> {
        let matches_expected = match (&self.slot, expected) {
            (NetDeviceSlotV1::Initializing(current), NetDeviceLeasePhaseV1::Initializing)
            | (NetDeviceSlotV1::Live(current), NetDeviceLeasePhaseV1::Live)
            | (NetDeviceSlotV1::Closing(current), NetDeviceLeasePhaseV1::Closing) => {
                *current == identity
            }
            _ => false,
        };
        if !matches_expected {
            return Err(authority);
        }
        self.slot = NetDeviceSlotV1::Quarantined {
            identity,
            authority,
        };
        Ok(())
    }
}

static NET_DEVICE_LEASE_REGISTRY_V1: Mutex<NetDeviceLeaseRegistryV1> =
    Mutex::new(NetDeviceLeaseRegistryV1::new());

struct NetDeviceLeaseV1 {
    identity: NetDeviceIdentityV1,
    phase: NetDeviceLeasePhaseV1,
}

struct NetClosingLeaseV1<'a> {
    lease: &'a mut NetDeviceLeaseV1,
}

impl NetClosingLeaseV1<'_> {
    fn validate_receipt(
        &self,
        receipt: &NetDeviceCloseReceiptV1,
    ) -> core::result::Result<(), NetDeviceStopFailureV1> {
        validate_cleanup_identity_v1(self.lease.identity, self.lease.phase, receipt.identity)?;
        NET_DEVICE_LEASE_REGISTRY_V1
            .lock()
            .require_closing(self.lease.identity)
    }

    fn complete(self) -> core::result::Result<(), NetDeviceStopFailureV1> {
        self.lease.complete_close()
    }
}

impl NetDeviceLeaseV1 {
    fn acquire(owner_pid: u32) -> core::result::Result<Self, NetDeviceStopFailureV1> {
        let identity = NET_DEVICE_LEASE_REGISTRY_V1.lock().reserve(owner_pid)?;
        Ok(Self {
            identity,
            phase: NetDeviceLeasePhaseV1::Initializing,
        })
    }

    const fn identity(&self) -> NetDeviceIdentityV1 {
        self.identity
    }

    fn commit_live_with<F>(
        &mut self,
        transition: F,
    ) -> core::result::Result<(), NetDeviceStopFailureV1>
    where
        F: FnOnce(NetDeviceIdentityV1) -> core::result::Result<(), NetDeviceStopFailureV1>,
    {
        transition(self.identity)?;
        self.phase = NetDeviceLeasePhaseV1::Live;
        Ok(())
    }

    fn commit_live(&mut self) -> core::result::Result<(), NetDeviceStopFailureV1> {
        self.commit_live_with(|identity| {
            NET_DEVICE_LEASE_REGISTRY_V1.lock().transition(
                identity,
                NetDeviceLeasePhaseV1::Initializing,
                NetDeviceLeasePhaseV1::Live,
            )
        })
    }

    fn begin_close<'a>(
        &'a mut self,
        receipt: &NetDeviceCloseReceiptV1,
    ) -> core::result::Result<NetClosingLeaseV1<'a>, NetDeviceStopFailureV1> {
        if self.identity != receipt.identity {
            return Err(NetDeviceStopFailureV1::CleanupIdentityMismatch);
        }
        let expected = self.phase;
        if !matches!(
            expected,
            NetDeviceLeasePhaseV1::Initializing | NetDeviceLeasePhaseV1::Live
        ) {
            return Err(NetDeviceStopFailureV1::StaleDeviceLease);
        }
        NET_DEVICE_LEASE_REGISTRY_V1.lock().transition(
            self.identity,
            expected,
            NetDeviceLeasePhaseV1::Closing,
        )?;
        self.phase = NetDeviceLeasePhaseV1::Closing;
        let closing = NetClosingLeaseV1 { lease: self };
        closing.validate_receipt(receipt)?;
        Ok(closing)
    }

    fn complete_close(&mut self) -> core::result::Result<(), NetDeviceStopFailureV1> {
        NET_DEVICE_LEASE_REGISTRY_V1.lock().transition(
            self.identity,
            NetDeviceLeasePhaseV1::Closing,
            NetDeviceLeasePhaseV1::Retired,
        )?;
        self.phase = NetDeviceLeasePhaseV1::Retired;
        Ok(())
    }

    fn quarantine(
        self,
        authority: NetCleanupAuthorityV1,
    ) -> core::result::Result<(), (Self, NetCleanupAuthorityV1)> {
        match NET_DEVICE_LEASE_REGISTRY_V1
            .lock()
            .quarantine(self.identity, self.phase, authority)
        {
            Ok(()) => Ok(()),
            Err(authority) => Err((self, authority)),
        }
    }
}

fn fail_stop_retaining_authority(retained: (NetDeviceLeaseV1, NetCleanupAuthorityV1)) -> ! {
    let _retained = retained;
    let _ = lc::exo_abort();
    loop {
        core::hint::spin_loop();
    }
}

impl NetInterruptConfigurationReceiptV1 {
    fn capture(
        common: *mut VirtioPciCommonCfg,
        msix_table: *mut u8,
        queue_count: u16,
        dedicated_intx: bool,
    ) -> core::result::Result<Self, (NetDeviceStopFailureV1, Option<Self>)> {
        if common.is_null()
            || (msix_table.is_null() && !dedicated_intx)
            || queue_count == 0
            || usize::from(queue_count) > NET_INIT_QUEUE_CAPACITY_V1
        {
            return Err((NetDeviceStopFailureV1::MissingInterruptCustody, None));
        }
        let entry0 = msix_table as *mut u32;
        let mut entry_words = [0u32; 4];
        let (msix_config, queue_select) = unsafe {
            if !entry0.is_null() {
                for (index, word) in entry_words.iter_mut().enumerate() {
                    *word = ptr::read_volatile(entry0.add(index));
                }
            }
            (
                ptr::read_volatile(&(*common).msix_config),
                ptr::read_volatile(&(*common).queue_select),
            )
        };
        let mut receipt = Self {
            before: NetInterruptBeforeStateV1 {
                common_addr: common as usize,
                msix_entry_addr: entry0 as usize,
                entry_words,
                msix_config,
                queue_select,
                queue_vectors: [VIRTIO_MSIX_NO_VECTOR_V1; NET_INIT_QUEUE_CAPACITY_V1],
                queue_vectors_observed: 0,
                queue_count,
            },
            programmed: NetInterruptProgrammedStateV1 {
                msix_config_after: msix_config,
                msix_config_observed: false,
                queue_vectors_after: [VIRTIO_MSIX_NO_VECTOR_V1; NET_INIT_QUEUE_CAPACITY_V1],
                queue_vectors_observed: 0,
                queue_select_after: queue_select,
                queue_select_observed: false,
            },
        };
        unsafe {
            for queue in 0..queue_count {
                ptr::write_volatile(&mut (*common).queue_select, queue);
                if ptr::read_volatile(&(*common).queue_select) != queue {
                    ptr::write_volatile(&mut (*common).queue_select, queue_select);
                    return Err((NetDeviceStopFailureV1::QueueSelectMismatch, Some(receipt)));
                }
                receipt.before.queue_vectors[usize::from(queue)] =
                    ptr::read_volatile(&(*common).queue_msix_vector);
                receipt.before.queue_vectors_observed = queue + 1;
            }
            ptr::write_volatile(&mut (*common).queue_select, queue_select);
            if ptr::read_volatile(&(*common).queue_select) != queue_select {
                return Err((NetDeviceStopFailureV1::QueueSelectMismatch, Some(receipt)));
            }
        }
        receipt.programmed.queue_vectors_after = receipt.before.queue_vectors;
        Ok(receipt)
    }

    fn expected_msix_config(&self) -> u16 {
        if self.programmed.msix_config_observed {
            self.programmed.msix_config_after
        } else {
            self.before.msix_config
        }
    }

    fn expected_queue_vector(&self, queue: u16) -> u16 {
        if queue < self.programmed.queue_vectors_observed {
            self.programmed.queue_vectors_after[usize::from(queue)]
        } else {
            self.before.queue_vectors[usize::from(queue)]
        }
    }

    fn configure_polling_only_exact(&mut self) -> core::result::Result<(), NetDeviceStopFailureV1> {
        let common = self.before.common_addr as *mut VirtioPciCommonCfg;
        unsafe {
            ptr::write_volatile(&mut (*common).msix_config, VIRTIO_MSIX_NO_VECTOR_V1);
            self.programmed.msix_config_after = ptr::read_volatile(&(*common).msix_config);
            self.programmed.msix_config_observed = true;
            if self.programmed.msix_config_after != VIRTIO_MSIX_NO_VECTOR_V1 {
                return Err(NetDeviceStopFailureV1::InterruptConfigurationDiverged);
            }
            for queue in 0..self.before.queue_count {
                ptr::write_volatile(&mut (*common).queue_select, queue);
                if ptr::read_volatile(&(*common).queue_select) != queue {
                    return Err(NetDeviceStopFailureV1::QueueSelectMismatch);
                }
                ptr::write_volatile(&mut (*common).queue_msix_vector, VIRTIO_MSIX_NO_VECTOR_V1);
                self.programmed.queue_vectors_after[usize::from(queue)] =
                    ptr::read_volatile(&(*common).queue_msix_vector);
                self.programmed.queue_vectors_observed = queue + 1;
                if self.programmed.queue_vectors_after[usize::from(queue)]
                    != VIRTIO_MSIX_NO_VECTOR_V1
                {
                    return Err(NetDeviceStopFailureV1::InterruptConfigurationDiverged);
                }
            }
            ptr::write_volatile(&mut (*common).queue_select, self.before.queue_select);
            self.programmed.queue_select_after = ptr::read_volatile(&(*common).queue_select);
            self.programmed.queue_select_observed = true;
            if self.programmed.queue_select_after != self.before.queue_select {
                return Err(NetDeviceStopFailureV1::QueueSelectMismatch);
            }
        }
        Ok(())
    }

    fn close_exact(
        &self,
        receipt: &mut NetInterruptStopReceiptV1,
    ) -> core::result::Result<(), NetDeviceStopFailureV1> {
        let common = self.before.common_addr as *mut VirtioPciCommonCfg;
        let entry0 = self.before.msix_entry_addr as *mut u32;
        unsafe {
            if !entry0.is_null() {
                for (index, word) in receipt.entry_words_before_close.iter_mut().enumerate() {
                    *word = ptr::read_volatile(entry0.add(index));
                }
                receipt.entry_words_before_observed = true;
            }
            if (receipt.entry_words_before_observed
                && receipt.entry_words_before_close != self.before.entry_words)
                || ptr::read_volatile(&(*common).msix_config) != self.expected_msix_config()
            {
                return Err(NetDeviceStopFailureV1::InterruptConfigurationDiverged);
            }
            for queue in 0..self.before.queue_count {
                ptr::write_volatile(&mut (*common).queue_select, queue);
                if ptr::read_volatile(&(*common).queue_select) != queue {
                    return Err(NetDeviceStopFailureV1::QueueSelectMismatch);
                }
                if ptr::read_volatile(&(*common).queue_msix_vector)
                    != self.expected_queue_vector(queue)
                {
                    return Err(NetDeviceStopFailureV1::InterruptConfigurationDiverged);
                }
            }

            if !entry0.is_null() {
                ptr::write_volatile(entry0.add(3), receipt.entry_words_before_close[3] | 1);
                mfence();
                for (index, word) in receipt.entry_words_after.iter_mut().enumerate() {
                    *word = ptr::read_volatile(entry0.add(index));
                }
                receipt.entry_words_after_observed = true;
                if receipt.entry_words_after[..3] != receipt.entry_words_before_close[..3]
                    || receipt.entry_words_after[3] & 1 == 0
                {
                    return Err(NetDeviceStopFailureV1::InterruptMaskMismatch);
                }
            }
            ptr::write_volatile(&mut (*common).msix_config, VIRTIO_MSIX_NO_VECTOR_V1);
            receipt.msix_config_after = ptr::read_volatile(&(*common).msix_config);
            receipt.msix_config_observed = true;
            for queue in 0..self.before.queue_count {
                ptr::write_volatile(&mut (*common).queue_select, queue);
                if ptr::read_volatile(&(*common).queue_select) != queue {
                    return Err(NetDeviceStopFailureV1::QueueSelectMismatch);
                }
                ptr::write_volatile(&mut (*common).queue_msix_vector, VIRTIO_MSIX_NO_VECTOR_V1);
                receipt.queue_vectors_after[usize::from(queue)] =
                    ptr::read_volatile(&(*common).queue_msix_vector);
                receipt.queue_vectors_observed = queue + 1;
            }
            ptr::write_volatile(&mut (*common).queue_select, self.before.queue_select);
            receipt.queue_select_after = ptr::read_volatile(&(*common).queue_select);
            receipt.queue_select_observed = true;
        }
        validate_interrupt_mask_readback_v1(
            receipt
                .entry_words_after_observed
                .then_some(receipt.entry_words_after[3]),
            receipt.msix_config_after,
            &receipt.queue_vectors_after,
            self.before.queue_count,
        )?;
        if receipt.queue_select_after != self.before.queue_select {
            return Err(NetDeviceStopFailureV1::QueueSelectMismatch);
        }
        Ok(())
    }
}

fn validate_queue_reset_readback_v1(
    enable_after_reset: &[u16; NET_INIT_QUEUE_CAPACITY_V1],
    queue_count: u16,
) -> core::result::Result<(), NetDeviceStopFailureV1> {
    if queue_count == 0
        || usize::from(queue_count) > NET_INIT_QUEUE_CAPACITY_V1
        || enable_after_reset[..usize::from(queue_count)]
            .iter()
            .any(|enable| *enable != 0)
    {
        Err(NetDeviceStopFailureV1::QueueResetMismatch)
    } else {
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NetQueueConfigurationReadbackV1 {
    size: u16,
    enable: u16,
    vector: u16,
    desc: u64,
    avail: u64,
    used: u64,
}

fn validate_queue_preflight_v1(
    queue_count: u16,
    selected: u16,
    maximum_size: u16,
    initial_enable: u16,
    expected_index: u16,
    software_size: u16,
) -> core::result::Result<(), NetDeviceStopFailureV1> {
    if selected != expected_index {
        return Err(NetDeviceStopFailureV1::QueueSelectMismatch);
    }
    if queue_count < NET_REQUIRED_QUEUE_COUNT_V1
        || software_size == 0
        || maximum_size < software_size
        || initial_enable != 0
    {
        return Err(NetDeviceStopFailureV1::QueueConfigurationMismatch);
    }
    Ok(())
}

fn validate_queue_configuration_readback_v1(
    observed: NetQueueConfigurationReadbackV1,
    expected_size: u16,
    expected_desc: u64,
    expected_avail: u64,
    expected_used: u64,
) -> core::result::Result<(), NetDeviceStopFailureV1> {
    if observed.size != expected_size
        || observed.enable != 0
        || observed.vector != VIRTIO_MSIX_NO_VECTOR_V1
        || observed.desc != expected_desc
        || observed.avail != expected_avail
        || observed.used != expected_used
    {
        return Err(NetDeviceStopFailureV1::QueueConfigurationMismatch);
    }
    Ok(())
}

fn validate_queue_enable_preflight_v1(
    selected: u16,
    size: u16,
    enable_before: u16,
    expected_index: u16,
    expected_size: u16,
) -> core::result::Result<(), NetDeviceStopFailureV1> {
    if selected != expected_index || size != expected_size || enable_before != 0 {
        return Err(NetDeviceStopFailureV1::QueueConfigurationMismatch);
    }
    Ok(())
}

fn validate_queue_enable_readback_v1(
    selected: u16,
    size: u16,
    enable_before: u16,
    enable_after: u16,
    expected_index: u16,
    expected_size: u16,
) -> core::result::Result<(), NetDeviceStopFailureV1> {
    validate_queue_enable_preflight_v1(
        selected,
        size,
        enable_before,
        expected_index,
        expected_size,
    )?;
    if enable_after != 1 {
        return Err(NetDeviceStopFailureV1::QueueConfigurationMismatch);
    }
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct NetNotifyAddressV1 {
    byte_offset: usize,
    address: usize,
    end: usize,
}

const fn valid_notify_multiplier_v1(multiplier: u32) -> bool {
    multiplier == 0 || (multiplier >= 2 && multiplier.is_power_of_two())
}

fn calculate_notify_address_v1(
    base: usize,
    length: u32,
    queue_notify_off: u16,
    multiplier: u32,
) -> Result<NetNotifyAddressV1> {
    if base == 0
        || base % core::mem::align_of::<u16>() != 0
        || !valid_notify_multiplier_v1(multiplier)
    {
        return Err(Error::InvalidArgument);
    }
    let length = usize::try_from(length).map_err(|_| Error::InvalidArgument)?;
    let mapped_end = base.checked_add(length).ok_or(Error::InvalidArgument)?;
    let byte_offset = usize::from(queue_notify_off)
        .checked_mul(multiplier as usize)
        .ok_or(Error::InvalidArgument)?;
    let address = base
        .checked_add(byte_offset)
        .ok_or(Error::InvalidArgument)?;
    if address % core::mem::align_of::<u16>() != 0 {
        return Err(Error::InvalidArgument);
    }
    let end = address
        .checked_add(core::mem::size_of::<u16>())
        .ok_or(Error::InvalidArgument)?;
    if end > mapped_end {
        return Err(Error::InvalidArgument);
    }
    Ok(NetNotifyAddressV1 {
        byte_offset,
        address,
        end,
    })
}

fn validate_interrupt_mask_readback_v1(
    entry_control_after: Option<u32>,
    msix_config_after: u16,
    queue_vectors_after: &[u16; NET_INIT_QUEUE_CAPACITY_V1],
    queue_count: u16,
) -> core::result::Result<(), NetDeviceStopFailureV1> {
    if usize::from(queue_count) > NET_INIT_QUEUE_CAPACITY_V1
        || entry_control_after.is_some_and(|control| control & 1 == 0)
        || msix_config_after != VIRTIO_MSIX_NO_VECTOR_V1
        || queue_vectors_after[..usize::from(queue_count)]
            .iter()
            .any(|vector| *vector != VIRTIO_MSIX_NO_VECTOR_V1)
    {
        Err(NetDeviceStopFailureV1::InterruptMaskMismatch)
    } else {
        Ok(())
    }
}

fn observe_device_reset_to_zero_v1<F>(
    receipt: &mut NetDeviceResetReceiptV1,
    mut read_status: F,
) -> core::result::Result<(), NetDeviceStopFailureV1>
where
    F: FnMut() -> u8,
{
    for index in 0..NET_DEVICE_RESET_OBSERVATION_LIMIT_V1 {
        let status = read_status();
        receipt.status_observations[index] = status;
        receipt.observations = u8::try_from(index + 1).unwrap_or(u8::MAX);
        if status == 0 {
            return Ok(());
        }
    }
    Err(NetDeviceStopFailureV1::DeviceResetMismatch)
}

fn reset_device_to_zero_v1(
    common: *mut VirtioPciCommonCfg,
    receipt: &mut NetDeviceResetReceiptV1,
) -> core::result::Result<(), NetDeviceStopFailureV1> {
    if common.is_null() {
        return Err(NetDeviceStopFailureV1::DeviceResetMismatch);
    }
    receipt.status_before = unsafe { ptr::read_volatile(&(*common).device_status) };
    receipt.status_before_observed = true;
    unsafe { ptr::write_volatile(&mut (*common).device_status, 0) };
    receipt.reset_write_submitted = true;
    mfence();
    observe_device_reset_to_zero_v1(receipt, || {
        mfence_lfence();
        unsafe { ptr::read_volatile(&(*common).device_status) }
    })
}

fn read_stable_mac_samples_v1<G, M>(mut read_generation: G, mut read_mac: M) -> Result<[u8; 6]>
where
    G: FnMut() -> u8,
    M: FnMut() -> [u8; 6],
{
    const MAX_CONFIG_GENERATION_RETRIES_V1: usize = 8;
    for _ in 0..MAX_CONFIG_GENERATION_RETRIES_V1 {
        let generation_before = read_generation();
        let mac = read_mac();
        let generation_after = read_generation();
        if generation_before == generation_after {
            return Ok(mac);
        }
    }
    Err(Error::IOError)
}

fn read_stable_mac_v1(
    common: *mut VirtioPciCommonCfg,
    device_cfg: *mut VirtioNetConfig,
) -> Result<[u8; 6]> {
    if common.is_null() || device_cfg.is_null() {
        return Err(Error::InvalidArgument);
    }
    read_stable_mac_samples_v1(
        || {
            mfence_lfence();
            unsafe { ptr::read_volatile(&(*common).config_generation) }
        },
        || {
            mfence_lfence();
            let mut mac = [0u8; 6];
            let mac_ptr = unsafe { ptr::addr_of!((*device_cfg).mac).cast::<u8>() };
            for (index, byte) in mac.iter_mut().enumerate() {
                *byte = unsafe { ptr::read_volatile(mac_ptr.add(index)) };
            }
            mac
        },
    )
}

fn observe_queues_after_reset_v1(
    common_addr: usize,
    queue_count: u16,
    receipt: &mut NetQueueStopReceiptV1,
) -> core::result::Result<(), NetDeviceStopFailureV1> {
    if common_addr == 0 || queue_count == 0 || usize::from(queue_count) > NET_INIT_QUEUE_CAPACITY_V1
    {
        return Err(NetDeviceStopFailureV1::QueueResetMismatch);
    }
    let common = common_addr as *mut VirtioPciCommonCfg;
    receipt.queue_count = queue_count;
    receipt.queue_select_before = unsafe { ptr::read_volatile(&(*common).queue_select) };
    receipt.queue_select_before_observed = true;
    unsafe {
        for queue in 0..queue_count {
            ptr::write_volatile(&mut (*common).queue_select, queue);
            if ptr::read_volatile(&(*common).queue_select) != queue {
                return Err(NetDeviceStopFailureV1::QueueSelectMismatch);
            }
            receipt.enable_after_reset[usize::from(queue)] =
                ptr::read_volatile(&(*common).queue_enable);
            receipt.queues_observed = queue + 1;
        }
        ptr::write_volatile(&mut (*common).queue_select, receipt.queue_select_before);
        receipt.queue_select_after = ptr::read_volatile(&(*common).queue_select);
        receipt.queue_select_after_observed = true;
    }
    if receipt.queue_select_after != receipt.queue_select_before {
        return Err(NetDeviceStopFailureV1::QueueSelectMismatch);
    }
    validate_queue_reset_readback_v1(&receipt.enable_after_reset, queue_count)
}

fn stop_device_exact_v1(
    interrupt_configuration: &NetInterruptConfigurationReceiptV1,
    receipt: &mut NetDeviceCloseReceiptV1,
) -> core::result::Result<(), NetDeviceStopFailureV1> {
    receipt.expect_phase(NetClosePhaseV1::Open)?;
    interrupt_configuration.close_exact(&mut receipt.interrupt)?;
    receipt.advance(NetClosePhaseV1::Open, NetClosePhaseV1::InterruptMasked)?;

    let common = interrupt_configuration.before.common_addr as *mut VirtioPciCommonCfg;
    reset_device_to_zero_v1(common, &mut receipt.reset)?;
    receipt.advance(
        NetClosePhaseV1::InterruptMasked,
        NetClosePhaseV1::DeviceReset,
    )?;

    observe_queues_after_reset_v1(
        interrupt_configuration.before.common_addr,
        interrupt_configuration.before.queue_count,
        &mut receipt.queues,
    )?;
    receipt.advance(
        NetClosePhaseV1::DeviceReset,
        NetClosePhaseV1::QueuesObserved,
    )?;
    Ok(())
}

struct NetInitAttemptV1 {
    mapped: Vec<MappedCap>,
    endpoint_dma: Option<NetworkEndpointDma>,
    dma_manager: Option<DmaManager>,
    dma_mapped_bytes: usize,
    status_started: bool,
    interrupt_configuration: Option<NetInterruptConfigurationReceiptV1>,
    queue_custody: Option<QueuePairCleanupCustodyV1>,
    close_receipt: Option<NetDeviceCloseReceiptV1>,
    device_lease: Option<NetDeviceLeaseV1>,
    rollback_done: bool,
    committed: bool,
}

#[derive(Clone, Copy)]
struct NetInitCommitPreconditionsV1 {
    dma_manager: bool,
    dma_mapping: bool,
    device_lease: bool,
    close_receipt: bool,
    interrupt_custody: bool,
    config_custody: bool,
    queue_custody_unclaimed: bool,
}

fn validate_net_init_commit_preconditions_v1(
    input: NetInitCommitPreconditionsV1,
) -> core::result::Result<(), NetDeviceStopFailureV1> {
    if !input.dma_manager {
        return Err(NetDeviceStopFailureV1::CommitMissingDmaManager);
    }
    if !input.dma_mapping {
        return Err(NetDeviceStopFailureV1::CommitMissingDmaMapping);
    }
    if !input.device_lease {
        return Err(NetDeviceStopFailureV1::CommitMissingDeviceLease);
    }
    if !input.close_receipt {
        return Err(NetDeviceStopFailureV1::CommitMissingCloseReceipt);
    }
    if !input.interrupt_custody {
        return Err(NetDeviceStopFailureV1::CommitMissingInterruptCustody);
    }
    if !input.config_custody {
        return Err(NetDeviceStopFailureV1::CommitMissingConfigCustody);
    }
    if !input.queue_custody_unclaimed {
        return Err(NetDeviceStopFailureV1::CommitQueueCustodyAlreadyExtracted);
    }
    Ok(())
}

impl NetInitAttemptV1 {
    fn new() -> Result<Self> {
        let owner_pid = kagiroi_rt::process::getpid().map_err(|_| Error::PermissionDenied)?;
        let mut mapped = Vec::new();
        mapped
            .try_reserve_exact(MAX_MAPPED_CAPS)
            .map_err(|_| Error::IOError)?;
        let device_lease =
            NetDeviceLeaseV1::acquire(owner_pid).map_err(|failure| match failure {
                NetDeviceStopFailureV1::DeviceLeaseUnavailable => Error::PermissionDenied,
                _ => Error::IOError,
            })?;
        let identity = device_lease.identity();
        Ok(Self {
            mapped,
            endpoint_dma: None,
            dma_manager: None,
            dma_mapped_bytes: 0,
            status_started: false,
            interrupt_configuration: None,
            queue_custody: None,
            close_receipt: Some(NetDeviceCloseReceiptV1::new(identity)),
            device_lease: Some(device_lease),
            rollback_done: false,
            committed: false,
        })
    }

    fn identity(&self) -> NetDeviceIdentityV1 {
        self.device_lease
            .as_ref()
            .map(NetDeviceLeaseV1::identity)
            .or_else(|| self.close_receipt.as_ref().map(|receipt| receipt.identity))
            .unwrap_or(NetDeviceIdentityV1 {
                owner_pid: 0,
                generation: 0,
            })
    }

    fn quarantine_current(&mut self, failure: NetDeviceStopFailureV1) {
        self.rollback_done = true;
        let mut close_receipt = self
            .close_receipt
            .take()
            .unwrap_or_else(|| NetDeviceCloseReceiptV1::new(self.identity()));
        close_receipt.incomplete = Some(failure);
        let authority = NetCleanupAuthorityV1 {
            endpoint_dma: self.endpoint_dma.take(),
            dma_manager: self.dma_manager.take(),
            dma_mapping_bytes: self.dma_mapped_bytes,
            cfg_mappings: core::mem::take(&mut self.mapped),
            interrupt_configuration: self.interrupt_configuration.take(),
            queue_custody: self
                .queue_custody
                .take()
                .map(NetQueueCleanupCustodyV1::Pair)
                .unwrap_or(NetQueueCleanupCustodyV1::PreQueueInit),
            close_receipt,
            failure,
        };
        let Some(lease) = self.device_lease.take() else {
            let _authority = authority;
            let _ = lc::exo_abort();
            loop {
                core::hint::spin_loop();
            }
        };
        if let Err(retained) = lease.quarantine(authority) {
            fail_stop_retaining_authority(retained);
        }
    }

    fn capture_interrupt_custody(
        &mut self,
        common: *mut VirtioPciCommonCfg,
        msix_table: *mut u8,
        queue_count: u16,
    ) -> Result<()> {
        match NetInterruptConfigurationReceiptV1::capture(
            common,
            msix_table,
            queue_count,
            self.endpoint_dma.is_some(),
        ) {
            Ok(receipt) => {
                self.interrupt_configuration = Some(receipt);
                Ok(())
            }
            Err((failure, partial_receipt)) => {
                self.interrupt_configuration = partial_receipt;
                self.rollback_done = true;
                self.quarantine_current(failure);
                Err(Error::IOError)
            }
        }
    }

    fn capture_queue_custody(
        &mut self,
        net: &mut VirtioNet,
    ) -> core::result::Result<(), NetDeviceStopFailureV1> {
        if self.queue_custody.is_none() {
            self.queue_custody = Some(
                net.take_cleanup_pair()
                    .map_err(NetDeviceStopFailureV1::QueueContractViolation)?,
            );
        }
        Ok(())
    }

    fn fail_stop_queue_pair_preflight(
        &mut self,
        net: &mut VirtioNet,
        failure: NetDeviceStopFailureV1,
    ) -> ! {
        let _ = lc::exo_abort();
        loop {
            let _ = core::hint::black_box(&failure);
            let _ = core::hint::black_box(&self.device_lease);
            let _ = core::hint::black_box(&self.queue_custody);
            let _ = core::hint::black_box(&net.rx);
            let _ = core::hint::black_box(&net.tx);
            core::hint::spin_loop();
        }
    }

    fn quarantine_with_queue_custody(
        &mut self,
        net: &mut VirtioNet,
        failure: NetDeviceStopFailureV1,
    ) {
        match self.capture_queue_custody(net) {
            Ok(()) => self.quarantine_current(failure),
            Err(custody_failure) => self.fail_stop_queue_pair_preflight(net, custody_failure),
        }
    }

    fn configure_polling_only_exact(&mut self) -> Result<()> {
        self.interrupt_configuration
            .as_mut()
            .ok_or(Error::PermissionDenied)?
            .configure_polling_only_exact()
            .map_err(|_| Error::IOError)
    }

    fn reset_for_initialization(&mut self, common: *mut VirtioPciCommonCfg) -> Result<()> {
        self.status_started = true;
        let reset_result = {
            let receipt = self.close_receipt.as_mut().ok_or(Error::PermissionDenied)?;
            reset_device_to_zero_v1(common, &mut receipt.initial_reset)
        };
        if let Err(failure) = reset_result {
            self.quarantine_current(failure);
            return Err(Error::IOError);
        }
        Ok(())
    }

    fn rollback_resources(&mut self) -> core::result::Result<(), NetDeviceStopFailureV1> {
        let receipt_identity = self
            .close_receipt
            .as_ref()
            .ok_or(NetDeviceStopFailureV1::StaleDeviceLease)?;
        let closing = self
            .device_lease
            .as_mut()
            .ok_or(NetDeviceStopFailureV1::StaleDeviceLease)?
            .begin_close(receipt_identity)?;

        if self.status_started {
            let interrupt_configuration = self
                .interrupt_configuration
                .as_ref()
                .ok_or(NetDeviceStopFailureV1::MissingInterruptCustody)?;
            stop_device_exact_v1(
                interrupt_configuration,
                self.close_receipt
                    .as_mut()
                    .ok_or(NetDeviceStopFailureV1::StaleDeviceLease)?,
            )?;
        } else {
            self.close_receipt
                .as_mut()
                .ok_or(NetDeviceStopFailureV1::StaleDeviceLease)?
                .mark_device_stop_not_required()?;
        }

        if let Some(endpoint) = self.endpoint_dma.as_mut() {
            endpoint
                .retire_after_reset()
                .map_err(|_| NetDeviceStopFailureV1::MissingInterruptCustody)?;
        }
        if let Some(manager) = self.dma_manager.as_mut() {
            let region_id = manager
                .regions()
                .first()
                .map(|region| region.id())
                .ok_or(NetDeviceStopFailureV1::DmaUnregisterFailed)?;
            self.close_receipt.as_mut().unwrap().dma_region_id = Some(region_id);
            manager
                .unregister_region(region_id)
                .map_err(|_| NetDeviceStopFailureV1::DmaUnregisterFailed)?;
            self.close_receipt.as_mut().unwrap().dma_region_retired = true;
        } else if self.dma_mapped_bytes != 0 {
            return Err(NetDeviceStopFailureV1::DmaUnregisterFailed);
        }
        self.close_receipt
            .as_mut()
            .unwrap()
            .advance(NetClosePhaseV1::QueuesObserved, NetClosePhaseV1::DmaRetired)?;

        if self.dma_mapped_bytes != 0 {
            lc::sys_munmap(DMA_UVA_BASE, self.dma_mapped_bytes)
                .map_err(|_| NetDeviceStopFailureV1::DmaUnmapFailed)?;
            self.dma_mapped_bytes = 0;
            self.close_receipt.as_mut().unwrap().dma_mapping_closed = true;
        }
        self.close_receipt
            .as_mut()
            .unwrap()
            .advance(NetClosePhaseV1::DmaRetired, NetClosePhaseV1::DmaUnmapped)?;

        self.close_receipt.as_mut().unwrap().cfg_mapping_expected =
            u8::try_from(self.mapped.len()).unwrap_or(u8::MAX);
        while let Some(mapping) = self.mapped.pop() {
            if usize::from(self.close_receipt.as_ref().unwrap().cfg_mapping_closed)
                >= MAX_MAPPED_CAPS
            {
                self.mapped.push(mapping);
                return Err(NetDeviceStopFailureV1::ConfigUnmapFailed);
            }
            if lc::sys_munmap(mapping.base_uva, 4096).is_err() {
                self.mapped.push(mapping);
                return Err(NetDeviceStopFailureV1::ConfigUnmapFailed);
            }
            self.close_receipt
                .as_mut()
                .unwrap()
                .record_cfg_close_infallible(&mapping);
        }
        self.close_receipt.as_mut().unwrap().advance(
            NetClosePhaseV1::DmaUnmapped,
            NetClosePhaseV1::ConfigUnmapped,
        )?;
        self.dma_manager = None;
        self.interrupt_configuration = None;
        self.close_receipt
            .as_mut()
            .unwrap()
            .advance(NetClosePhaseV1::ConfigUnmapped, NetClosePhaseV1::Complete)?;
        closing.complete()?;
        self.device_lease = None;
        Ok(())
    }

    fn rollback_once(&mut self) -> Result<()> {
        if self.committed || self.rollback_done {
            return Ok(());
        }
        self.rollback_done = true;
        match self.rollback_resources() {
            Ok(()) => Ok(()),
            Err(failure) => {
                self.quarantine_current(failure);
                Err(Error::IOError)
            }
        }
    }

    fn fail<T>(&mut self, init_error: Error) -> Result<T> {
        match self.rollback_once() {
            Ok(()) => Err(init_error),
            Err(rollback_error) => Err(rollback_error),
        }
    }

    fn fail_with_queue_custody<T>(&mut self, init_error: Error, net: &mut VirtioNet) -> Result<T> {
        if let Err(failure) = self.capture_queue_custody(net) {
            self.fail_stop_queue_pair_preflight(net, failure);
        }
        self.fail(init_error)
    }

    fn commit(mut self, net: &mut VirtioNet) -> Result<()> {
        if let Err(failure) =
            validate_net_init_commit_preconditions_v1(NetInitCommitPreconditionsV1 {
                dma_manager: self.dma_manager.is_some(),
                dma_mapping: self.dma_mapped_bytes != 0,
                device_lease: self.device_lease.is_some(),
                close_receipt: self.close_receipt.is_some(),
                interrupt_custody: self.interrupt_configuration.is_some(),
                config_custody: self.endpoint_dma.is_some() || !self.mapped.is_empty(),
                queue_custody_unclaimed: self.queue_custody.is_none(),
            })
        {
            self.quarantine_with_queue_custody(net, failure);
            return Err(Error::IOError);
        }
        let Some(mut lease) = self.device_lease.take() else {
            unreachable!();
        };
        if let Err(failure) = lease.commit_live() {
            self.device_lease = Some(lease);
            self.quarantine_with_queue_custody(net, failure);
            return Err(Error::IOError);
        }
        let Some(manager) = self.dma_manager.take() else {
            unreachable!();
        };
        net.dma_manager = Some(manager);
        net.endpoint_dma = self.endpoint_dma.take();
        net.dma_mapped_bytes = self.dma_mapped_bytes;
        self.dma_mapped_bytes = 0;
        net.caps = core::mem::take(&mut self.mapped);
        net.interrupt_configuration = self.interrupt_configuration.take();
        net.close_receipt = self.close_receipt.take();
        net.device_lease = Some(lease);
        self.committed = true;
        Ok(())
    }
}

impl Drop for NetInitAttemptV1 {
    fn drop(&mut self) {
        if !self.committed && self.rollback_once().is_err() {
            serial_println!("[NET] init rollback quarantined; device lease remains closed");
        }
    }
}

#[derive(Default)]
struct QueueHealthState {
    init: bool,
    rx_avail_last: u16,
    rx_used_last: u16,
    tx_avail_last: u16,
    tx_used_last: u16,
    contaminated: bool,
    log_count: u32,
}

#[derive(Clone, Copy, Debug)]
struct DnsPendingV1 {
    slot_pos: usize,
    req_id: u64,
    qtype: u16,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum V1ResponseSendState {
    Idle,
    Sent,
    DeferredWouldBlock,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct V1ResponseReceiptBinding {
    pub payload_len: u32,
    pub payload_digest: Digest256,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct V1PendingResponse {
    pub msg: NetSockRpcMsg,
    pub receipt_binding: Option<V1ResponseReceiptBinding>,
    pub expected_owner: Option<(u32, u32)>,
}

impl V1PendingResponse {
    pub(crate) const fn new(msg: NetSockRpcMsg) -> Self {
        Self {
            msg,
            receipt_binding: None,
            expected_owner: None,
        }
    }

    pub(crate) const fn with_receipt_binding(
        msg: NetSockRpcMsg,
        receipt_binding: V1ResponseReceiptBinding,
    ) -> Self {
        Self {
            msg,
            receipt_binding: Some(receipt_binding),
            expected_owner: None,
        }
    }

    pub(crate) const fn with_expected_owner(mut self, expected_owner: Option<(u32, u32)>) -> Self {
        self.expected_owner = expected_owner;
        self
    }
}

pub(crate) fn retry_pending_v1_response<F>(
    pending_slot: &mut Option<V1PendingResponse>,
    mut send: F,
) -> Result<V1ResponseSendState>
where
    F: FnMut(&V1PendingResponse) -> Result<()>,
{
    let Some(resp) = pending_slot.take() else {
        return Ok(V1ResponseSendState::Idle);
    };
    match send(&resp) {
        Ok(()) => Ok(V1ResponseSendState::Sent),
        Err(Error::WouldBlock) => {
            *pending_slot = Some(resp);
            Ok(V1ResponseSendState::DeferredWouldBlock)
        }
        Err(Error::NotFound) => {
            *pending_slot = Some(resp);
            Err(Error::NotFound)
        }
        Err(err) => Err(err),
    }
}

pub(crate) fn send_or_defer_v1_response<F>(
    pending_slot: &mut Option<V1PendingResponse>,
    pending: V1PendingResponse,
    mut send: F,
) -> Result<V1ResponseSendState>
where
    F: FnMut(&V1PendingResponse) -> Result<()>,
{
    if pending_slot.is_some() {
        return Err(Error::IOError);
    }
    match send(&pending) {
        Ok(()) => Ok(V1ResponseSendState::Sent),
        Err(Error::WouldBlock) => {
            *pending_slot = Some(pending);
            Ok(V1ResponseSendState::DeferredWouldBlock)
        }
        Err(Error::NotFound) => {
            *pending_slot = Some(pending);
            Err(Error::NotFound)
        }
        Err(err) => Err(err),
    }
}

fn has_pending_v1_responses(pending: &[Option<V1PendingResponse>]) -> bool {
    pending.iter().any(Option::is_some)
}

fn has_scheduler_visible_v1_responses(
    dns_pending: &Option<DnsPendingV1>,
    pending: &[Option<V1PendingResponse>],
) -> bool {
    dns_pending.is_some() || has_pending_v1_responses(pending)
}

fn v1_request_snapshot_has_ready_request(snapshot: &NetSockRingSnapshotV1) -> bool {
    snapshot.head != snapshot.tail && snapshot.head_status == abi::net::NET_SOCK_STATUS_READY
}

fn has_scheduler_visible_v1_requests(slots: &[NetSockServerIpcV1Slot]) -> bool {
    slots.iter().any(|slot| {
        slot.debug_req_snapshot_v1()
            .map(|snapshot| v1_request_snapshot_has_ready_request(&snapshot))
            .unwrap_or(false)
    })
}

fn net_socket_ipc_wait_hint(v0_socket_ipc_present: bool, v1_socket_slot_count: usize) -> WaitSet {
    if v0_socket_ipc_present || v1_socket_slot_count > 0 {
        WaitSet::IPC_STOR
    } else {
        WaitSet::NONE
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum TcpOwner {
    #[cfg(feature = "codex-host-callback")]
    Callback,
    V0,
    V1(usize),
    /// A network connection of the Kernel (stage B4-2c), with its peer's
    /// net namespace as the Kernel stamped it.
    Connection {
        id: u64,
        namespace: u32,
    },
}

#[derive(Clone, Copy, Debug)]
struct ReleasedTcp {
    abortive: bool,
    max_age: u64,
    since: u64,
    last_fin_attempt: u64,
}

#[derive(Debug)]
pub(super) struct TcpSlot {
    receive_window: tcp::ReceiveWindow,
    receive_order: receive_order::ReceiveOrder,
    last_info: Option<tcp_info::TcpInfo>,
    send_window: Option<send_window::SendWindow>,
    pending_syn_ack: Option<tcp::SynAck>,
    initial_syn_deferred_since: Option<u64>,
    read_shutdown: bool,
    write_shutdown: bool,
    receive_stream: Option<stream_rx::ReceiveStream<'static>>,
    recv_buf: alloc::vec::Vec<u8>,
    recv_head: usize,
    recv_growth_failed: bool,
    /// Payload bytes this connection has delivered in order since it opened.
    received_in_order: usize,
    pub(super) in_use: bool,
    pub(super) owner: TcpOwner,
    published_writable: Option<bool>,
    release: Option<ReleasedTcp>,
    pub(super) sock_id: u32,
    pub(super) open_req_id: Option<u64>,
    pub(super) open_trace_id: u64,
    completed_open: Option<(u64, u64)>,
    pub(super) recv_wait_req_id: Option<u64>,
    pub(super) recv_wait_trace_id: u64,
    pub(super) recv_wait_capacity: u16,
    pub(super) recv_wait_peek: bool,
    pub(super) open_dst_ip: Ipv4Addr,
    pub(super) open_dst_port: u16,
    pub(super) is_v6: bool,
    pub(super) remote_ip6: Ipv6Addr,
    pub(super) conn: TcpConn,
}

impl TcpSlot {
    fn new() -> Self {
        Self {
            receive_window: tcp::ReceiveWindow::default(),
            receive_order: receive_order::ReceiveOrder::default(),
            last_info: None,
            send_window: None,
            pending_syn_ack: None,
            initial_syn_deferred_since: None,
            read_shutdown: false,
            write_shutdown: false,
            receive_stream: None,
            recv_buf: alloc::vec::Vec::new(),
            recv_head: 0,
            recv_growth_failed: false,
            received_in_order: 0,
            in_use: false,
            owner: TcpOwner::V0,
            published_writable: None,
            release: None,
            sock_id: 0,
            open_req_id: None,
            open_trace_id: 0,
            completed_open: None,
            recv_wait_req_id: None,
            recv_wait_trace_id: 0,
            recv_wait_capacity: 0,
            recv_wait_peek: false,
            open_dst_ip: Ipv4Addr([0; 4]),
            open_dst_port: 0,
            is_v6: false,
            remote_ip6: Ipv6Addr::UNSPECIFIED,
            conn: TcpConn::new(),
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct NeighborV6 {
    ip: Ipv6Addr,
    mac: MacAddr,
    last_seen: u64,
    valid: bool,
}

impl NeighborV6 {
    const fn empty() -> Self {
        Self {
            ip: Ipv6Addr::UNSPECIFIED,
            mac: MacAddr([0; 6]),
            last_seen: 0,
            valid: false,
        }
    }
}

impl QueueHealthState {
    fn observe(
        &mut self,
        rx_avail: u16,
        rx_used: u16,
        tx_avail: u16,
        tx_used: u16,
        rx_size: u16,
        tx_size: u16,
    ) {
        if !self.init {
            self.init = true;
            self.rx_avail_last = rx_avail;
            self.rx_used_last = rx_used;
            self.tx_avail_last = tx_avail;
            self.tx_used_last = tx_used;
            return;
        }
        let rx_avail_last = self.rx_avail_last;
        let rx_used_last = self.rx_used_last;
        let tx_avail_last = self.tx_avail_last;
        let tx_used_last = self.tx_used_last;

        if rx_avail.wrapping_sub(rx_avail_last) > rx_size {
            self.latch("rx_avail", rx_avail_last, rx_avail, rx_size);
        } else {
            self.rx_avail_last = rx_avail;
        }
        if rx_used.wrapping_sub(rx_used_last) > rx_size {
            self.latch("rx_used", rx_used_last, rx_used, rx_size);
        } else {
            self.rx_used_last = rx_used;
        }
        if tx_avail.wrapping_sub(tx_avail_last) > tx_size {
            self.latch("tx_avail", tx_avail_last, tx_avail, tx_size);
        } else {
            self.tx_avail_last = tx_avail;
        }
        if tx_used.wrapping_sub(tx_used_last) > tx_size {
            self.latch("tx_used", tx_used_last, tx_used, tx_size);
        } else {
            self.tx_used_last = tx_used;
        }
    }

    fn latch(&mut self, label: &'static str, last: u16, cur: u16, size: u16) {
        if !self.contaminated {
            self.contaminated = true;
            diag_ring::diag_flags_mark(diag_ring::DIAG_FLAG_VIRTIO_QUEUE);
        }
        let ticket = self.log_count;
        self.log_count = self.log_count.saturating_add(1);
        if ticket < 8 || ticket.is_power_of_two() {
            serial_println!(
                "[NET][poll][WARN] virtio queue idx regression label={} last={} cur={} size={}",
                label,
                last,
                cur,
                size
            );
        }
    }
}

const _: [(); TX_HDR_LEN] = [(); mem::size_of::<VirtioNetHdrMrgRxbuf>()];
const _: [(); RX_HDR_LEN_MRG] = [(); mem::size_of::<VirtioNetHdrMrgRxbuf>()];

fn bootchk_queue_state(device: &'static str, qidx: u16, queue: &Queue) {
    let avail = unsafe { ptr::read_volatile(queue.avail_idx_ptr()) };
    let used = unsafe { ptr::read_volatile(queue.used_idx_ptr()) };
    if avail.wrapping_sub(used) > queue.size {
        diag_ring::diag_flags_mark(diag_ring::DIAG_FLAG_VIRTIO_QUEUE);
        let err = BootchkQueueError {
            id: "virtio_queue",
            reason: "idx_overflow",
            device,
            qidx,
            size: queue.size,
            avail,
            used,
            last_avail: queue.driver_avail_idx,
            last_used: queue.device_used_idx,
            ring_pfn: queue.desc_phys >> 12,
        };
        serial_println!("{err}");
        let _ = lc::exo_abort();
        loop {
            core::hint::spin_loop();
        }
    }
}

pub struct VirtioNet {
    boot_info: *const BootInfo,
    common: *mut VirtioPciCommonCfg,
    notify_base: *mut u8,
    notify_mult: u32,
    notify_length: u32,
    device_cfg: *mut VirtioNetConfig,
    #[allow(dead_code)]
    caps: Vec<MappedCap>,
    #[allow(
        dead_code,
        reason = "live runtime retains exact interrupt before-state for its future close transaction"
    )]
    interrupt_configuration: Option<NetInterruptConfigurationReceiptV1>,
    close_receipt: Option<NetDeviceCloseReceiptV1>,
    device_lease: Option<NetDeviceLeaseV1>,
    endpoint_dma: Option<NetworkEndpointDma>,
    irq_control_busy: bool,
    dma_manager: Option<DmaManager>,
    dma_mapped_bytes: usize,
    pub(super) rx: Queue,
    pub(super) tx: Queue,
    can_reset_queue: bool,
    pub(super) rx_hdr_len: usize,
    pub mac: MacAddr,
    pub ip: Ipv4Addr,
    pub ip6: Ipv6Addr,
    pub ip6_ll: Ipv6Addr,
    net_cfg: abi::net::NetCfgV1,
    gateway_ip: Ipv4Addr,
    gateway_mac: Option<MacAddr>,
    gateway_ip6: Ipv6Addr,
    gateway_mac6: Option<MacAddr>,
    dns_server_mac: Option<MacAddr>,
    dns_override: DnsOverride,
    dns6: [Ipv6Addr; abi::net::NET_CFG_DNS_MAX],
    dns6_count: u8,
    ipv6_prefix: Ipv6Addr,
    ipv6_prefix_len: u8,
    nd_last_probe: u64,
    nd_cache: [NeighborV6; ND_CACHE_SIZE],
    dhcp: DhcpClient,
    dns: DnsClient,
    local_tcp: LocalTcp,
    local_streams: Vec<socket::LocalStream>,
    linger_waiters: Vec<socket::LingerWait>,
    #[cfg(feature = "codex-host-callback")]
    callback: callback::Session,
    local_waiters: Vec<socket::LocalWait>,
    tcp_slots: [TcpSlot; TCP_MAX_SOCKETS],
    next_tcp_source_port: Option<u16>,
    last_sched_ticks: u64,
    // Cooperative scheduling hint: when a bound endpoint receives a datagram, request the main
    // loop to yield to its owner after the current poll finishes so ring bookkeeping stays intact.
    wake_pid: u32,
    selftest_last_arp: u64,
    dns_last_arp: u64,
    selftest_ping_id: u16,
    selftest_ping_seq: u16,
    selftest_ping_last_seq: u16,
    selftest_ping_sent_at: u64,
    selftest_ping_attempts: u8,
    selftest_ping_ok: bool,
    selftest_udp_echo_ok: bool,
    telemetry: TelemetryStream,
    pub(crate) net_stats: NetStats,
    status_cache: StatusCache,
    status_rate: StatusRateLimiter,
    queue_health: QueueHealthState,
    dbg_poll_counter: u64,
    sock_ipc: Option<NetSockServerIpc>,
    sock_state: NetSockState,
    sock_ipc_v1: Vec<NetSockServerIpcV1Slot>,
    // NetSockState is large; boxing avoids Vec growth reallocations that require huge contiguous
    // heap blocks (and can OOM during bringup).
    sock_state_v1: Vec<Box<NetSockState>>,
    dns_pending_v1: Option<DnsPendingV1>,
    resp_pending_v1: Vec<Option<V1PendingResponse>>,
    v0_resp_doorbell_ready: bool,
}

impl VirtioNet {
    pub(super) fn has_device_lease(&self) -> bool {
        self.device_lease
            .as_ref()
            .is_some_and(|lease| lease.phase == NetDeviceLeasePhaseV1::Live)
    }

    pub(super) fn validate_dataplane_generation(
        &self,
    ) -> core::result::Result<(), QueueContractFailureV1> {
        let lease = self
            .device_lease
            .as_ref()
            .ok_or(QueueContractFailureV1::WrongGeneration)?;
        validate_dataplane_generations_v1(
            lease.identity,
            lease.phase,
            self.rx.device_generation,
            self.tx.device_generation,
        )
    }

    pub(crate) fn take_wake_pid(&mut self) -> Option<u32> {
        let pid = self.wake_pid;
        self.wake_pid = 0;
        if pid != 0 { Some(pid) } else { None }
    }

    fn ensure_gateway_mac(&mut self, now_ticks: u64) -> bool {
        if self.gateway_mac.is_some() {
            return true;
        }
        if self.selftest_last_arp == 0
            || now_ticks.wrapping_sub(self.selftest_last_arp) >= ARP_INTERVAL_TICKS
        {
            serial_println!("[NET][selftest] arp probe -> 10.0.2.2 (iter={})", now_ticks);
            match self.send_arp_probe(self.gateway_ip) {
                Ok(_receipt) => self.selftest_last_arp = now_ticks,
                Err(error) => {
                    serial_println!("[NET][selftest] arp probe tx err={:?}", error);
                }
            }
        }
        false
    }
    fn dns_server_ip(&self) -> Option<Ipv4Addr> {
        if self.dns.server_is_v6 {
            return None;
        }
        if self.dns.server_count > 0 && self.dns.server_ip.0 != [0; 4] {
            return Some(self.dns.server_ip);
        }
        if self.dns_override.active && self.dns_override.ip.0 != [0; 4] {
            return Some(self.dns_override.ip);
        }
        if self.net_cfg.dns_count > 0 {
            return Some(Ipv4Addr(self.net_cfg.dns[0]));
        }
        None
    }
    fn is_same_subnet(&self, ip: Ipv4Addr) -> bool {
        let mask = u32::from_be_bytes(self.net_cfg.mask);
        let self_ip = u32::from_be_bytes(self.ip.0);
        let other = u32::from_be_bytes(ip.0);
        (self_ip & mask) == (other & mask)
    }
    fn resolve_dns_mac(&mut self, now_ticks: u64) -> Option<MacAddr> {
        if self.dns.server_is_v6 {
            if self.dns.server_ip6.is_unspecified() {
                return None;
            }
            return self.ipv6_resolve_mac(self.dns.server_ip6, now_ticks);
        }
        let dns_ip = self.dns_server_ip()?;
        if dns_ip == self.gateway_ip || !self.is_same_subnet(dns_ip) {
            if self.ensure_gateway_mac(now_ticks) {
                return self.gateway_mac;
            }
            return None;
        }
        if let Some(mac) = self.dns_server_mac {
            return Some(mac);
        }
        if self.dns_last_arp == 0 || now_ticks.wrapping_sub(self.dns_last_arp) >= ARP_INTERVAL_TICKS
        {
            serial_println!(
                "[NET][dns] arp probe -> {}.{}.{}.{} (iter={})",
                dns_ip.0[0],
                dns_ip.0[1],
                dns_ip.0[2],
                dns_ip.0[3],
                now_ticks
            );
            match self.send_arp_probe(dns_ip) {
                Ok(_receipt) => self.dns_last_arp = now_ticks,
                Err(error) => serial_println!("[NET][dns] arp probe tx err={:?}", error),
            }
        }
        None
    }

    fn net_cfg_v2(&self) -> abi::net::NetCfgV2 {
        abi::net::NetCfgV2 {
            version: abi::net::NET_CFG_VERSION_V2,
            ip4: self.net_cfg.ip,
            mask4: self.net_cfg.mask,
            gw4: self.net_cfg.gw,
            dns4: self.net_cfg.dns,
            dns4_count: self.net_cfg.dns_count,
            ip6: self.ip6.0,
            gw6: self.gateway_ip6.0,
            dns6: [
                self.dns6
                    .first()
                    .copied()
                    .unwrap_or(Ipv6Addr::UNSPECIFIED)
                    .0,
                self.dns6.get(1).copied().unwrap_or(Ipv6Addr::UNSPECIFIED).0,
            ],
            dns6_count: self.dns6_count,
            lease_seconds: self.net_cfg.lease_seconds,
            lease_start_ticks: self.net_cfg.lease_start_ticks,
            lease_expiry_ticks: self.net_cfg.lease_expiry_ticks,
            ..abi::net::NetCfgV2::default()
        }
    }

    fn ipv6_multicast_mac(addr: Ipv6Addr) -> MacAddr {
        MacAddr([0x33, 0x33, addr.0[12], addr.0[13], addr.0[14], addr.0[15]])
    }

    fn ipv6_all_routers() -> Ipv6Addr {
        let mut addr = [0u8; 16];
        addr[0] = 0xff;
        addr[1] = 0x02;
        addr[15] = 0x02;
        Ipv6Addr(addr)
    }

    fn ipv6_solicited_node(target: Ipv6Addr) -> Ipv6Addr {
        let mut addr = [0u8; 16];
        addr[0] = 0xff;
        addr[1] = 0x02;
        addr[11] = 0x01;
        addr[12] = 0xff;
        addr[13] = target.0[13];
        addr[14] = target.0[14];
        addr[15] = target.0[15];
        Ipv6Addr(addr)
    }

    fn ipv6_on_link(&self, ip: Ipv6Addr) -> bool {
        if self.ipv6_prefix_len == 0 {
            return false;
        }
        if self.ipv6_prefix_len == 64 {
            return self.ipv6_prefix.0[..8] == ip.0[..8];
        }
        let prefix_len = self.ipv6_prefix_len.min(128) as usize;
        let full_bytes = prefix_len / 8;
        let rem_bits = prefix_len % 8;
        if full_bytes > 0 && self.ipv6_prefix.0[..full_bytes] != ip.0[..full_bytes] {
            return false;
        }
        if rem_bits == 0 {
            return true;
        }
        let mask = 0xffu8 << (8 - rem_bits);
        (self.ipv6_prefix.0[full_bytes] & mask) == (ip.0[full_bytes] & mask)
    }

    fn ipv6_resolve_mac(&mut self, dst_ip: Ipv6Addr, now_ticks: u64) -> Option<MacAddr> {
        if dst_ip.is_multicast() {
            return Some(Self::ipv6_multicast_mac(dst_ip));
        }
        if dst_ip.is_link_local() || self.ipv6_on_link(dst_ip) {
            if let Some(mac) = self.nd_cache_lookup(dst_ip) {
                return Some(mac);
            }
            if self.nd_last_probe == 0
                || now_ticks.wrapping_sub(self.nd_last_probe) >= ND_INTERVAL_TICKS
            {
                let dst_ip_mcast = Self::ipv6_solicited_node(dst_ip);
                let dst_mac = Self::ipv6_multicast_mac(dst_ip_mcast);
                let mut frame = [0u8; TX_HDR_LEN + 200];
                let payload = &mut frame[TX_HDR_LEN..];
                if let Some(wlen) = crate::proto::ipv6::build_icmpv6_ns(
                    payload,
                    self.mac,
                    dst_mac,
                    self.ip6_ll,
                    dst_ip_mcast,
                    dst_ip,
                ) {
                    match self.send_frame(&payload[..wlen], dst_mac) {
                        Ok(_receipt) => self.nd_last_probe = now_ticks,
                        Err(error) => {
                            serial_println!("[NET][nd] neighbor solicitation tx err={:?}", error);
                        }
                    }
                }
            }
            return None;
        }
        if self.ensure_gateway_mac6(now_ticks) {
            return self.gateway_mac6;
        }
        None
    }

    fn nd_cache_lookup(&self, ip: Ipv6Addr) -> Option<MacAddr> {
        for entry in self.nd_cache.iter() {
            if entry.valid && entry.ip == ip {
                return Some(entry.mac);
            }
        }
        None
    }

    fn nd_cache_update(&mut self, ip: Ipv6Addr, mac: MacAddr, now_ticks: u64) {
        for entry in self.nd_cache.iter_mut() {
            if entry.valid && entry.ip == ip {
                entry.mac = mac;
                entry.last_seen = now_ticks;
                return;
            }
        }
        let mut slot = None;
        for (idx, entry) in self.nd_cache.iter().enumerate() {
            if !entry.valid {
                slot = Some(idx);
                break;
            }
        }
        let idx = slot.unwrap_or(0);
        self.nd_cache[idx] = NeighborV6 {
            ip,
            mac,
            last_seen: now_ticks,
            valid: true,
        };
    }

    fn ensure_gateway_mac6(&mut self, now_ticks: u64) -> bool {
        if let Some(mac) = self.gateway_mac6 {
            let _ = mac;
            return true;
        }
        if self.gateway_ip6.is_unspecified() {
            return false;
        }
        if let Some(mac) = self.nd_cache_lookup(self.gateway_ip6) {
            self.gateway_mac6 = Some(mac);
            return true;
        }
        if self.nd_last_probe == 0
            || now_ticks.wrapping_sub(self.nd_last_probe) >= ND_INTERVAL_TICKS
        {
            let dst_ip = Self::ipv6_solicited_node(self.gateway_ip6);
            let dst_mac = Self::ipv6_multicast_mac(dst_ip);
            let mut frame = [0u8; TX_HDR_LEN + 200];
            let payload = &mut frame[TX_HDR_LEN..];
            if let Some(wlen) = crate::proto::ipv6::build_icmpv6_ns(
                payload,
                self.mac,
                dst_mac,
                self.ip6_ll,
                dst_ip,
                self.gateway_ip6,
            ) {
                match self.send_frame(&payload[..wlen], dst_mac) {
                    Ok(_receipt) => self.nd_last_probe = now_ticks,
                    Err(error) => {
                        serial_println!("[NET][nd] gateway solicitation tx err={:?}", error);
                    }
                }
            }
        }
        false
    }

    fn ipv6_tick(&mut self, now_ticks: u64) {
        if self.ip6.is_unspecified()
            && (self.nd_last_probe == 0
                || now_ticks.wrapping_sub(self.nd_last_probe) >= ND_INTERVAL_TICKS)
        {
            let dst_ip = Self::ipv6_all_routers();
            let dst_mac = Self::ipv6_multicast_mac(dst_ip);
            let mut frame = [0u8; TX_HDR_LEN + 200];
            let payload = &mut frame[TX_HDR_LEN..];
            if let Some(wlen) =
                crate::proto::ipv6::build_icmpv6_rs(payload, self.mac, dst_mac, self.ip6_ll, dst_ip)
            {
                match self.send_frame(&payload[..wlen], dst_mac) {
                    Ok(_receipt) => self.nd_last_probe = now_ticks,
                    Err(error) => {
                        serial_println!("[NET][nd] router solicitation tx err={:?}", error);
                    }
                }
            }
        }
        let _ = self.ensure_gateway_mac6(now_ticks);
    }
    /// The bound PCI owner can sleep on the NIC and IPC. Only actual protocol
    /// work supplies a deadline. An established socket with no pending bytes
    /// adds no timer. Diagnostics have their own sampling cadence.
    pub(crate) fn interrupt_wait_ms(&mut self) -> Option<u64> {
        if self.endpoint_dma.is_none() || !self.has_device_lease() {
            return None;
        }
        let now = self.now_ticks();
        let mut next = self.telemetry.next_sample();
        for waiter in &self.linger_waiters {
            next = next.min(waiter.deadline());
        }
        if self.irq_control_busy
            || has_scheduler_visible_v1_requests(&self.sock_ipc_v1)
            || has_scheduler_visible_v1_responses(&self.dns_pending_v1, &self.resp_pending_v1)
        {
            next = now;
        }
        match self.dhcp.phase {
            DhcpPhase::Bound if self.dhcp.t1_ticks != 0 => next = next.min(self.dhcp.t1_ticks),
            DhcpPhase::Discovering
            | DhcpPhase::Requesting
            | DhcpPhase::Renewing
            | DhcpPhase::Rebinding => {
                next = next.min(self.dhcp.next_retry_ticks);
            }
            _ => {}
        }
        if matches!(self.dns.phase, DnsPhase::Querying) {
            next = next.min(self.dns.next_retry_ticks);
        }
        for slot in &self.tcp_slots {
            if let Some(deadline) = slot.next_protocol_deadline(now) {
                next = next.min(deadline);
            }
        }
        Some(
            next.saturating_sub(now)
                .saturating_mul(1000)
                .div_ceil(SCHED_HZ.max(1))
                .max(1),
        )
    }

    pub(crate) fn net_pending(&self) -> bool {
        !matches!(self.dhcp.phase, DhcpPhase::Idle)
            || !self.linger_waiters.is_empty()
            || matches!(self.dns.phase, DnsPhase::Querying)
            || has_scheduler_visible_v1_requests(&self.sock_ipc_v1)
            || has_scheduler_visible_v1_responses(&self.dns_pending_v1, &self.resp_pending_v1)
            || self.tcp_slots.iter().any(|slot| {
                slot.in_use
                    && (slot.receive_window.ack_pending
                        || !matches!(slot.conn.phase, TcpPhase::Closed))
            })
    }
    pub(crate) fn wait_hint(&mut self) -> WaitSet {
        let mut wait = WaitSet::NONE;
        wait |= net_socket_ipc_wait_hint(self.sock_ipc.is_some(), self.sock_ipc_v1.len());
        let now_ticks = self.now_ticks();
        let selftest_pending =
            !self.selftest_udp_echo_ok || !self.selftest_ping_ok || self.gateway_mac.is_none();
        let net_pending = self.net_pending();
        let telemetry_due = self.telemetry.should_poll(now_ticks);
        if selftest_pending || telemetry_due || net_pending {
            wait |= WaitSet::TIMER0;
        }
        if wait == WaitSet::NONE {
            WaitSet::TIMER0
        } else {
            wait
        }
    }
    fn write_device_status(&self, status: u8) {
        unsafe {
            ptr::write_volatile(&mut (*self.common).device_status, status);
        }
    }
    fn read_device_status(&self) -> u8 {
        unsafe { ptr::read_volatile(&(*self.common).device_status) }
    }
    pub fn selftest_tick(&mut self, sample: u64) {
        // bringup の自己検証（最小）:
        // 1) gateway(10.0.2.2) の ARP 解決
        // 2) ICMP echo（guest→gateway）
        //
        // UDP echo はホスト側からの hostfwd パケット受信で自動成立するため、
        // ここでは送信しない（受信ハンドラで 1 回目を "ok" として記録する）。
        const PING_INTERVAL: u64 = 256;
        const PING_MAX_ATTEMPTS: u8 = 4;

        if !self.ensure_gateway_mac(sample) {
            return;
        }

        if self.selftest_ping_ok {
            return;
        }

        if self.selftest_ping_attempts >= PING_MAX_ATTEMPTS {
            // Diagnostic selftest only: ping text and verify-serial cannot
            // establish NetworkOS lifecycle acceptance or release proof.
            if sample & 0x3ff == 0 {
                serial_println!(
                    "[NET][selftest] ping pending (no reply yet) attempts={} last_seq={}",
                    self.selftest_ping_attempts,
                    self.selftest_ping_last_seq
                );
            }
            return;
        }

        let should_send = self.selftest_ping_sent_at == 0
            || sample.wrapping_sub(self.selftest_ping_sent_at) >= PING_INTERVAL;
        if !should_send {
            return;
        }

        let Some(dst_mac) = self.gateway_mac else {
            return;
        };
        let seq = self.selftest_ping_seq;
        match self.send_icmp_echo_request(dst_mac, self.gateway_ip, self.selftest_ping_id, seq) {
            Ok(_receipt) => {
                self.selftest_ping_seq = self.selftest_ping_seq.wrapping_add(1);
                self.selftest_ping_last_seq = seq;
                self.selftest_ping_sent_at = sample;
                self.selftest_ping_attempts = self.selftest_ping_attempts.saturating_add(1);
                serial_println!(
                    "[NET][selftest] ping send -> 10.0.2.2 id={} seq={} attempt={}",
                    self.selftest_ping_id,
                    seq,
                    self.selftest_ping_attempts
                );
            }
            Err(err) => {
                serial_println!(
                    "[NET][selftest] ping send failed id={} seq={} err={:?}",
                    self.selftest_ping_id,
                    seq,
                    err
                );
            }
        }
    }
    pub fn telemetry_tick(&mut self, sample: u64) {
        if cfg!(feature = "disable-telemetry") {
            return;
        }
        if !self.telemetry.should_poll(sample) {
            return;
        }
        self.telemetry.arm_next(sample);
        if self.telemetry.in_backoff(sample) {
            return;
        }

        let Some(dst_mac) = self.gateway_mac else {
            if self.telemetry.log_err() {
                serial_println!("[NET][diag] telemetry waiting for gateway mac");
            }
            return;
        };

        let snapshot = match diagnostics::collect_telemetry_summary(TELEMETRY_STREAM_PROC_ENTRIES) {
            Ok(snapshot) => snapshot,
            Err(err) => {
                if self.telemetry.log_err() {
                    serial_println!("[NET][diag] telemetry snapshot err={:?}", err);
                }
                self.telemetry.backoff(sample);
                return;
            }
        };

        let ticks = snapshot.telemetry.scheduler_ticks;
        if !self.telemetry.should_emit(ticks) {
            return;
        }

        let json = diagnostics::telemetry_summary_to_json(&snapshot);
        if json.len() > TELEMETRY_STREAM_MAX_PAYLOAD {
            if self.telemetry.log_err() {
                serial_println!("[NET][diag] telemetry payload too large len={}", json.len());
            }
            self.telemetry.backoff(sample);
            return;
        }

        let mut buf = [0u8; TX_HDR_LEN + 1500];
        let payload_buf = &mut buf[TX_HDR_LEN..];
        if let Some(wlen) = build_udp_datagram(UdpDatagramInput {
            out: payload_buf,
            src_mac: self.mac,
            dst_mac,
            src_ip: self.ip,
            dst_ip: self.gateway_ip,
            src_port: TELEMETRY_STREAM_SRC_PORT,
            dst_port: TELEMETRY_STREAM_PORT,
            payload: json.as_bytes(),
            ttl: 64,
        }) {
            match self.send_frame(&payload_buf[..wlen], dst_mac) {
                Ok(_receipt) => {
                    self.telemetry.record_emit(ticks);
                    if self.telemetry.log_ok() {
                        let doorbell_total =
                            snapshot.doorbell.map(|d| d.signals_total).unwrap_or(0);
                        serial_println!(
                            "[NET][diag] telemetry tx len={} ticks={} active={} doorbell_total={}",
                            json.len(),
                            ticks,
                            snapshot.proc_header.active_count,
                            doorbell_total
                        );
                    }
                }
                Err(error) => {
                    if self.telemetry.log_err() {
                        serial_println!("[NET][diag] telemetry tx err={:?}", error);
                    }
                    self.telemetry.backoff(sample);
                }
            }
        } else {
            if self.telemetry.log_err() {
                serial_println!("[NET][diag] telemetry build failed");
            }
            self.telemetry.backoff(sample);
        }
    }
    fn queue_health_snapshot(&self) -> NetQueueHealthV1 {
        let rx_avail = unsafe { ptr::read_volatile(self.rx.avail_idx_ptr()) };
        let rx_used = unsafe { ptr::read_volatile(self.rx.used_idx_ptr()) };
        let tx_avail = unsafe { ptr::read_volatile(self.tx.avail_idx_ptr()) };
        let tx_used = unsafe { ptr::read_volatile(self.tx.used_idx_ptr()) };

        let mut out = NetQueueHealthV1 {
            version: NET_QUEUE_HEALTH_VERSION_V1,
            ..NetQueueHealthV1::default()
        };
        if self.queue_health.contaminated {
            out.flags |= NET_QUEUE_HEALTH_FLAG_CONTAMINATED;
        }
        out.rx_avail = rx_avail;
        out.rx_used = rx_used;
        out.tx_avail = tx_avail;
        out.tx_used = tx_used;
        out.rx_size = self.rx.size;
        out.tx_size = self.tx.size;
        out
    }

    fn take_cleanup_pair(
        &mut self,
    ) -> core::result::Result<QueuePairCleanupCustodyV1, QueueContractFailureV1> {
        QueuePairCleanupCustodyV1::take_cleanup_pair(&mut self.rx, &mut self.tx)
    }

    fn fail_stop_runtime_queue_pair_preflight(&mut self, failure: QueueContractFailureV1) -> ! {
        let _ = lc::exo_abort();
        loop {
            let _ = core::hint::black_box(&failure);
            let _ = core::hint::black_box(&self.device_lease);
            let _ = core::hint::black_box(&self.rx);
            let _ = core::hint::black_box(&self.tx);
            core::hint::spin_loop();
        }
    }

    fn quarantine_runtime_authority(&mut self, failure: NetDeviceStopFailureV1) {
        // Pair preflight is the first mutation boundary. A one-sided stale
        // queue must retain the entire runtime authority in place; it cannot
        // be converted into a partial quarantine token.
        let queue_custody = match self.take_cleanup_pair() {
            Ok(custody) => custody,
            Err(queue_failure) => self.fail_stop_runtime_queue_pair_preflight(queue_failure),
        };
        let identity = self
            .device_lease
            .as_ref()
            .map(NetDeviceLeaseV1::identity)
            .or_else(|| self.close_receipt.as_ref().map(|receipt| receipt.identity))
            .unwrap_or(NetDeviceIdentityV1 {
                owner_pid: 0,
                generation: 0,
            });
        let mut close_receipt = self
            .close_receipt
            .take()
            .unwrap_or_else(|| NetDeviceCloseReceiptV1::new(identity));
        close_receipt.incomplete = Some(failure);
        let authority = NetCleanupAuthorityV1 {
            endpoint_dma: self.endpoint_dma.take(),
            dma_manager: self.dma_manager.take(),
            dma_mapping_bytes: self.dma_mapped_bytes,
            cfg_mappings: core::mem::take(&mut self.caps),
            interrupt_configuration: self.interrupt_configuration.take(),
            queue_custody: NetQueueCleanupCustodyV1::Pair(queue_custody),
            close_receipt,
            failure,
        };
        self.dma_mapped_bytes = 0;
        let Some(lease) = self.device_lease.take() else {
            let _authority = authority;
            let _ = lc::exo_abort();
            loop {
                core::hint::spin_loop();
            }
        };
        if let Err(retained) = lease.quarantine(authority) {
            fail_stop_retaining_authority(retained);
        }
    }

    pub(super) fn quarantine_queue_contract(&mut self, failure: QueueContractFailureV1) -> Error {
        self.quarantine_runtime_authority(queue_contract_quarantine_reason_v1(failure));
        Error::IOError
    }

    pub(super) fn quarantine_indeterminate_tx(
        &mut self,
        publication: QueuePublicationIdentityV1,
        notify_error: Error,
    ) -> TxPublicationErrorV1 {
        let failure = match self.close_receipt.as_mut() {
            Some(receipt) => receipt
                .record_indeterminate_tx(publication)
                .err()
                .unwrap_or(NetDeviceStopFailureV1::TxPublicationIndeterminate),
            None => NetDeviceStopFailureV1::CleanupIdentityMismatch,
        };
        self.quarantine_runtime_authority(failure);
        TxPublicationErrorV1::Indeterminate {
            publication,
            notify_error,
        }
    }

    fn close_runtime_transaction(&mut self) -> core::result::Result<(), NetDeviceStopFailureV1> {
        let Some(lease) = self.device_lease.as_mut() else {
            return Ok(());
        };
        let closing = lease.begin_close(
            self.close_receipt
                .as_ref()
                .ok_or(NetDeviceStopFailureV1::StaleDeviceLease)?,
        )?;

        let interrupt_configuration = self
            .interrupt_configuration
            .as_ref()
            .ok_or(NetDeviceStopFailureV1::MissingInterruptCustody)?;
        stop_device_exact_v1(
            interrupt_configuration,
            self.close_receipt
                .as_mut()
                .ok_or(NetDeviceStopFailureV1::StaleDeviceLease)?,
        )?;

        if let Some(endpoint) = self.endpoint_dma.as_mut() {
            endpoint
                .retire_after_reset()
                .map_err(|_| NetDeviceStopFailureV1::MissingInterruptCustody)?;
        }
        let manager = self
            .dma_manager
            .as_mut()
            .ok_or(NetDeviceStopFailureV1::DmaUnregisterFailed)?;
        let region_id = manager
            .regions()
            .first()
            .map(|region| region.id())
            .ok_or(NetDeviceStopFailureV1::DmaUnregisterFailed)?;
        self.close_receipt.as_mut().unwrap().dma_region_id = Some(region_id);
        manager
            .unregister_region(region_id)
            .map_err(|_| NetDeviceStopFailureV1::DmaUnregisterFailed)?;
        self.close_receipt.as_mut().unwrap().dma_region_retired = true;
        self.close_receipt
            .as_mut()
            .ok_or(NetDeviceStopFailureV1::StaleDeviceLease)?
            .advance(NetClosePhaseV1::QueuesObserved, NetClosePhaseV1::DmaRetired)?;

        if self.dma_mapped_bytes != 0 {
            if lc::sys_munmap(DMA_UVA_BASE, self.dma_mapped_bytes).is_err() {
                return Err(NetDeviceStopFailureV1::DmaUnmapFailed);
            }
            self.dma_mapped_bytes = 0;
            self.close_receipt.as_mut().unwrap().dma_mapping_closed = true;
        }
        self.close_receipt
            .as_mut()
            .ok_or(NetDeviceStopFailureV1::StaleDeviceLease)?
            .advance(NetClosePhaseV1::DmaRetired, NetClosePhaseV1::DmaUnmapped)?;

        self.close_receipt.as_mut().unwrap().cfg_mapping_expected =
            u8::try_from(self.caps.len()).unwrap_or(u8::MAX);
        while let Some(mapping) = self.caps.pop() {
            if usize::from(self.close_receipt.as_ref().unwrap().cfg_mapping_closed)
                >= MAX_MAPPED_CAPS
            {
                self.caps.push(mapping);
                return Err(NetDeviceStopFailureV1::ConfigUnmapFailed);
            }
            if lc::sys_munmap(mapping.base_uva, 4096).is_err() {
                self.caps.push(mapping);
                return Err(NetDeviceStopFailureV1::ConfigUnmapFailed);
            }
            self.close_receipt
                .as_mut()
                .unwrap()
                .record_cfg_close_infallible(&mapping);
        }
        self.close_receipt
            .as_mut()
            .ok_or(NetDeviceStopFailureV1::StaleDeviceLease)?
            .advance(
                NetClosePhaseV1::DmaUnmapped,
                NetClosePhaseV1::ConfigUnmapped,
            )?;

        self.dma_manager = None;
        self.interrupt_configuration = None;
        self.close_receipt
            .as_mut()
            .ok_or(NetDeviceStopFailureV1::StaleDeviceLease)?
            .advance(NetClosePhaseV1::ConfigUnmapped, NetClosePhaseV1::Complete)?;
        closing.complete()?;
        self.device_lease = None;
        Ok(())
    }

    #[allow(
        dead_code,
        reason = "explicit owned shutdown remains available to future lifecycle callers; Drop consumes the same FSM"
    )]
    pub(crate) fn shutdown_exact(mut self) -> Result<()> {
        match self.close_runtime_transaction() {
            Ok(()) => Ok(()),
            Err(failure) => {
                self.quarantine_runtime_authority(failure);
                Err(Error::IOError)
            }
        }
    }

    pub fn new(boot_info: &BootInfo) -> Result<Self> {
        let caps = unsafe { boot_info.cap_array() };
        let virtio_devices = unsafe { boot_info.virtio_devices() };
        let virtio_configs = unsafe { boot_info.virtio_pci_configs() };

        if !diag_ring::is_mapped() {
            if let Ok(ring_caps) =
                unsafe { diag_ring::select_ring_caps_from_bootinfo(boot_info as *const _) }
            {
                // One batched mapping transaction prevents a partial telemetry
                // projection from escaping when any page authority is stale.
                if map_caps_slice(
                    &ring_caps,
                    diag_ring::TELEMETRY_RING_BASE_UVA,
                    Perm::R | Perm::W,
                )
                .is_ok()
                {
                    diag_ring::mark_mapped();
                    let _ = diag_ring::diag_flags_sync(diag_ring::TELEMETRY_RING_BASE_UVA);
                    serial_println!("[NET][diag] diag ring mapped");
                } else {
                    serial_println!("[NET][diag] diag ring map failed");
                }
            }
        }

        let pid = kagiroi_rt::process::getpid().map_err(|_| Error::PermissionDenied)?;
        let namespace = kagiroi_compat_rt::exo_namespace_query(0)
            .map_err(|_| Error::PermissionDenied)?
            .pid
            .raw();
        let bound = libos_common::dma::BoundPciEndpoint::network(boot_info, pid, namespace)?;
        let mut attempt = NetInitAttemptV1::new()?;

        let mut common_ptr: *mut VirtioPciCommonCfg = ptr::null_mut();
        let mut notify_base: *mut u8 = ptr::null_mut();
        let mut notify_mult = 0u32;
        let mut notify_length = 0u32;
        let mut device_cfg_ptr: *mut VirtioNetConfig = ptr::null_mut();
        let mut msix_table_ptr: *mut u8 = ptr::null_mut();

        if let Some(target) = bound {
            let entry = target.entry();
            let addr = |offset: u32| -> Result<usize> {
                usize::try_from(
                    entry
                        .virtual_start
                        .checked_add(u64::from(offset))
                        .ok_or(Error::InvalidArgument)?,
                )
                .map_err(|_| Error::InvalidArgument)
            };
            common_ptr = addr(entry.common_offset)? as *mut VirtioPciCommonCfg;
            device_cfg_ptr = addr(entry.device_offset)? as *mut VirtioNetConfig;
            notify_base = addr(entry.notify_offset)? as *mut u8;
            notify_length = entry.notify_len;
            notify_mult = entry.notify_multiplier;
            attempt.endpoint_dma = Some(NetworkEndpointDma::new(target));
        } else if let Some((dev_idx, device)) = virtio_devices.iter().enumerate().find(|(_, d)| {
            d.vendor_id == VIRTIO_PCI_VENDOR_ID && d.device_id == VIRTIO_PCI_NET_MODERN_DEVICE_ID
        }) {
            if (device.capability_flags & abi::virtio::VIRTIO_DEVICE_FLAG_HAS_MODERN) == 0 {
                serial_println!("[NET] modern PCI device lacks authoritative modern flag");
                return attempt.fail(Error::InvalidArgument);
            }
            serial_println!(
                "[NET] device idx={} id=0x{:04x} caps=0x{:08x} cfg_base={} cfg_count={}",
                dev_idx,
                device.device_id,
                device.capability_flags,
                device.config_index_base,
                device.config_count
            );

            let cfg_base = device.config_index_base as usize;
            let cfg_count = device.config_count as usize;
            if cfg_base + cfg_count > virtio_configs.len() {
                serial_println!(
                    "[NET] invalid cfg range base={} count={} len={}",
                    cfg_base,
                    cfg_count,
                    virtio_configs.len()
                );
                return attempt.fail(Error::InvalidArgument);
            }
            let cfgs = &virtio_configs[cfg_base..cfg_base + cfg_count];
            for (i, cfg) in cfgs.iter().enumerate() {
                serial_println!(
                    "[NET] cfg[{}] type={} bar={} off=0x{:x} len=0x{:x} cap_idx={} notify_mult={}",
                    i + cfg_base,
                    cfg.cfg_type,
                    cfg.bar,
                    cfg.offset,
                    cfg.length,
                    cfg.cap_index,
                    cfg.notify_off_multiplier
                );
            }

            let mut seen_supported_cfg = [false; 12];
            for cfg in cfgs {
                if cfg.cap_index as usize >= caps.len() && cfg.cap_index != u16::MAX {
                    serial_println!(
                        "[NET] cfg cap_index out of range idx={} caps={} type={}",
                        cfg.cap_index,
                        caps.len(),
                        cfg.cfg_type
                    );
                    return attempt.fail(Error::InvalidArgument);
                }
                let required_len = match cfg.cfg_type {
                    abi::virtio::VIRTIO_PCI_CAP_COMMON_CFG => {
                        core::mem::size_of::<VirtioPciCommonCfg>()
                    }
                    abi::virtio::VIRTIO_PCI_CAP_NOTIFY_CFG => core::mem::size_of::<u16>(),
                    abi::virtio::VIRTIO_PCI_CAP_ISR_CFG => core::mem::size_of::<u8>(),
                    abi::virtio::VIRTIO_PCI_CAP_DEVICE_CFG => {
                        core::mem::size_of::<VirtioNetConfig>()
                    }
                    abi::virtio::VIRTIO_PCI_CAP_MSIX_CFG => 16,
                    _ => 0,
                };
                if required_len == 0 {
                    continue;
                }
                let cfg_type_index = cfg.cfg_type as usize;
                if seen_supported_cfg[cfg_type_index] {
                    serial_println!("[NET] duplicate modern cfg type={}", cfg.cfg_type);
                    return attempt.fail(Error::InvalidArgument);
                }
                seen_supported_cfg[cfg_type_index] = true;
                let offset_in_page = (cfg.offset as usize) & 0xFFF;
                if cfg.cap_index == u16::MAX
                    || (cfg.length as usize) < required_len
                    || offset_in_page
                        .checked_add(cfg.length as usize)
                        .is_none_or(|end| end > 4096)
                {
                    serial_println!(
                        "[NET] invalid modern cfg receipt type={} cap_idx={} off=0x{:x} len=0x{:x}",
                        cfg.cfg_type,
                        cfg.cap_index,
                        cfg.offset,
                        cfg.length
                    );
                    return attempt.fail(Error::InvalidArgument);
                }
                let cap_idx = cfg.cap_index;

                match cfg.cfg_type {
                    1 => {
                        let base = match map_region(&mut attempt.mapped, caps, cap_idx, cfg.offset)
                        {
                            Ok(base) => base,
                            Err(error) => return attempt.fail(error),
                        };
                        common_ptr = base as *mut VirtioPciCommonCfg;
                    }
                    2 => {
                        let base = match map_region(&mut attempt.mapped, caps, cap_idx, cfg.offset)
                        {
                            Ok(base) => base,
                            Err(error) => return attempt.fail(error),
                        };
                        notify_base = base as *mut u8;
                        notify_mult = cfg.notify_off_multiplier;
                        notify_length = cfg.length;
                    }
                    // Polling mode neither owns nor observes the ISR status
                    // capability. Inventory recognition is sufficient.
                    3 => {}
                    4 => {
                        let base = match map_region(&mut attempt.mapped, caps, cap_idx, cfg.offset)
                        {
                            Ok(base) => base,
                            Err(error) => return attempt.fail(error),
                        };
                        device_cfg_ptr = base as *mut VirtioNetConfig;
                    }
                    11 => {
                        // MSI-X table (16B * entries). Kernel enables MSI-X, driver must program entries.
                        let base = match map_region(&mut attempt.mapped, caps, cap_idx, cfg.offset)
                        {
                            Ok(base) => base,
                            Err(error) => return attempt.fail(error),
                        };
                        msix_table_ptr = base as *mut u8;
                    }
                    _ => {}
                }
            }
        } else {
            serial_println!("[NET] authoritative modern PCI network receipt missing");
            return attempt.fail(Error::NotFound);
        }

        if common_ptr.is_null()
            || notify_base.is_null()
            || device_cfg_ptr.is_null()
            || (bound.is_none() && msix_table_ptr.is_null())
        {
            return attempt.fail(Error::NotFound);
        }
        if calculate_notify_address_v1(notify_base as usize, notify_length, 0, notify_mult).is_err()
        {
            return attempt.fail(Error::InvalidArgument);
        }

        // Establish kernel-enforced DMA authority before the first device
        // register mutation. With the disabled IOMMU adapter this returns
        // fail-closed while device status, queues, and MSI-X remain untouched.
        let dma_lease =
            match unsafe { lease_boot_dma_role(boot_info, DmaCapabilityRoleV1::NetworkVring) } {
                Ok(lease) => lease,
                Err(_) => return attempt.fail(Error::PermissionDenied),
            };
        let dma_lease = match bound {
            Some(target) => dma_lease.with_iommu_binding(target.entry().binding)?,
            None => dma_lease,
        };
        let dma_caps_slice = match dma_lease.page_caps() {
            Ok(caps) => caps,
            Err(_) => return attempt.fail(Error::PermissionDenied),
        };
        let dma_pages = dma_caps_slice.len();
        if !matches!(
            dma_pages,
            abi::net::NETWORK_DMA_LEGACY_PAGES | abi::net::NETWORK_DMA_BURST_PAGES
        ) {
            return attempt.fail(Error::InvalidArgument);
        }
        let dma_base_pfn = ResId(dma_caps_slice[0].res_id).payload();
        let mut dma_manager = DmaManager::new();
        let dma_registration_id = match dma_manager.register_region(dma_lease) {
            Ok(region) => region.id(),
            Err(error) => {
                serial_println!(
                    "[NET] register_dma_cap failed base_pfn=0x{:x} pages={} err={:?}",
                    dma_base_pfn,
                    dma_pages,
                    error
                );
                return attempt.fail(error);
            }
        };
        attempt.dma_manager = Some(dma_manager);
        let map_perm = Perm::R | Perm::W | Perm::UC;
        serial_println!(
            "[NET] dma map perm=0x{:x} pages={} dest=0x{:x} (uc_default={})",
            map_perm.bits(),
            dma_pages,
            DMA_UVA_BASE,
            DMA_MAP_UC_DEFAULT as u8
        );
        let dma_map_result = match attempt
            .dma_manager
            .as_ref()
            .and_then(|manager| manager.registration_page_caps(dma_registration_id))
        {
            Some(page_caps) => map_caps_slice(page_caps, DMA_UVA_BASE, map_perm),
            None => Err(Error::PermissionDenied),
        };
        if let Err(err) = dma_map_result {
            serial_println!("[NET] dma map failed err={:?}", err);
            return attempt.fail(err);
        }
        attempt.dma_mapped_bytes = dma_pages * 4096;
        serial_println!(
            "[NET] dma block source={} base_pfn=0x{:x} pages={} virt=0x{:x}",
            "network_vring_grant",
            dma_base_pfn,
            dma_pages,
            DMA_UVA_BASE
        );

        if let Err(error) = attempt.capture_interrupt_custody(
            common_ptr,
            msix_table_ptr,
            NET_REQUIRED_QUEUE_COUNT_V1,
        ) {
            return Err(error);
        }
        if let Err(error) = attempt.reset_for_initialization(common_ptr) {
            return attempt.fail(error);
        }
        unsafe {
            ptr::write_volatile(&mut (*common_ptr).device_status, VIRTIO_STATUS_ACKNOWLEDGE);
            ptr::write_volatile(
                &mut (*common_ptr).device_status,
                VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER,
            );
        }

        let host_features = read_device_features(common_ptr);
        let required_features = VIRTIO_F_VERSION_1 | VIRTIO_F_ACCESS_PLATFORM | VIRTIO_NET_F_MAC;
        if (host_features & required_features) != required_features {
            serial_println!(
                "[NET] host omitted required VERSION_1/ACCESS_PLATFORM/MAC features=0x{:016x}",
                host_features
            );
            return attempt.fail(Error::InvalidArgument);
        }
        let supported_features = VIRTIO_F_VERSION_1
            | VIRTIO_F_ACCESS_PLATFORM
            | VIRTIO_NET_F_MAC
            | VIRTIO_NET_F_MRG_RXBUF
            | VIRTIO_NET_F_STATUS;
        let reset_feature =
            if bound.is_some_and(|ep| ep.entry().common_len >= queue_reset::COMMON_BYTES) {
                queue_reset::FEATURE
            } else {
                0
            };
        let guest_features = host_features & (supported_features | reset_feature);
        serial_println!(
            "[NET] host_features=0x{:016x} guest_features=0x{:016x}",
            host_features,
            guest_features
        );
        let rx_hdr_len = if (guest_features & VIRTIO_NET_F_MRG_RXBUF) != 0 {
            RX_HDR_LEN_MRG
        } else {
            TX_HDR_LEN
        };
        unsafe {
            write_driver_features(common_ptr, guest_features);
            ptr::write_volatile(
                &mut (*common_ptr).device_status,
                VIRTIO_STATUS_ACKNOWLEDGE | VIRTIO_STATUS_DRIVER | VIRTIO_STATUS_FEATURES_OK,
            );
            let status = ptr::read_volatile(&(*common_ptr).device_status);
            if (status & VIRTIO_STATUS_FEATURES_OK) == 0 {
                return attempt.fail(Error::IOError);
            }
        }

        let rx_maximum = unsafe {
            ptr::write_volatile(&mut (*common_ptr).queue_select, 0);
            if ptr::read_volatile(&(*common_ptr).queue_select) != 0 {
                return attempt.fail(Error::IOError);
            }
            ptr::read_volatile(&(*common_ptr).queue_size)
        };
        let Some(rx_size) = rx_queue_depth(rx_maximum, dma_pages) else {
            return attempt.fail(Error::IOError);
        };
        if let Err(error) = attempt
            .close_receipt
            .as_mut()
            .expect("live init receipt")
            .prepare_rx(rx_size)
        {
            return attempt.fail(error);
        }
        let mut arena = DmaArena::new(
            DMA_UVA_BASE,
            (dma_base_pfn as u64) << 12,
            attempt.dma_mapped_bytes,
        );
        let device_generation = attempt.identity().generation;
        let rx_queue = match Queue::new(
            &mut arena,
            0,
            device_generation,
            rx_size,
            NET_BUF_STRIDE,
            rx_size as usize,
        ) {
            Some(queue) => queue,
            None => return attempt.fail(Error::IOError),
        };
        let tx_queue = match Queue::new(
            &mut arena,
            1,
            device_generation,
            TX_QUEUE_SIZE,
            NET_BUF_STRIDE,
            TX_QUEUE_SIZE as usize,
        ) {
            Some(queue) => queue,
            None => return attempt.fail(Error::IOError),
        };
        let mut net = Self {
            boot_info: boot_info as *const BootInfo,
            common: common_ptr,
            notify_base,
            notify_mult,
            notify_length,
            device_cfg: device_cfg_ptr,
            caps: Vec::new(),
            interrupt_configuration: None,
            close_receipt: None,
            device_lease: None,
            endpoint_dma: None,
            irq_control_busy: false,
            dma_manager: None,
            dma_mapped_bytes: 0,
            rx: rx_queue,
            tx: tx_queue,
            can_reset_queue: guest_features & queue_reset::FEATURE != 0,
            rx_hdr_len,
            mac: MacAddr([0; 6]),
            ip: DEFAULT_IP,
            ip6: Ipv6Addr::UNSPECIFIED,
            ip6_ll: Ipv6Addr::UNSPECIFIED,
            net_cfg: abi::net::NetCfgV1 {
                ip: DEFAULT_IP.0,
                mask: DEFAULT_NETMASK.0,
                gw: DEFAULT_GATEWAY_IP.0,
                dns: [DEFAULT_DNS_IP.0, [0; 4]],
                dns_count: 1,
                reserved0: [0; 3],
                lease_seconds: 0,
                lease_start_ticks: 0,
                lease_expiry_ticks: 0,
            },
            gateway_ip: DEFAULT_GATEWAY_IP,
            gateway_mac: None,
            gateway_ip6: Ipv6Addr::UNSPECIFIED,
            gateway_mac6: None,
            dns_server_mac: None,
            dns_override: DnsOverride::new(),
            dns6: [Ipv6Addr::UNSPECIFIED; abi::net::NET_CFG_DNS_MAX],
            dns6_count: 0,
            ipv6_prefix: Ipv6Addr::UNSPECIFIED,
            ipv6_prefix_len: 0,
            nd_last_probe: 0,
            nd_cache: [NeighborV6::empty(); ND_CACHE_SIZE],
            dhcp: DhcpClient::new(),
            dns: DnsClient::new(),
            local_tcp: LocalTcp::new(),
            local_streams: Vec::new(),
            linger_waiters: Vec::new(),
            #[cfg(feature = "codex-host-callback")]
            callback: callback::Session::default(),
            local_waiters: Vec::new(),
            tcp_slots: core::array::from_fn(|_| TcpSlot::new()),
            next_tcp_source_port: None,
            last_sched_ticks: 0,
            wake_pid: 0,
            selftest_last_arp: 0,
            dns_last_arp: 0,
            selftest_ping_id: 0x4B47,
            selftest_ping_seq: 1,
            selftest_ping_last_seq: 0,
            selftest_ping_sent_at: 0,
            selftest_ping_attempts: 0,
            selftest_ping_ok: false,
            selftest_udp_echo_ok: false,
            telemetry: TelemetryStream::new(),
            net_stats: NetStats::default(),
            status_cache: StatusCache::new(),
            status_rate: StatusRateLimiter::new(),
            queue_health: QueueHealthState::default(),
            dbg_poll_counter: 0,
            sock_ipc: None,
            sock_state: NetSockState::new(),
            sock_ipc_v1: Vec::new(),
            sock_state_v1: Vec::new(),
            dns_pending_v1: None,
            resp_pending_v1: Vec::new(),
            v0_resp_doorbell_ready: false,
        };

        let rx_meta = (
            net.rx.desc_phys,
            net.rx.avail_phys,
            net.rx.used_phys,
            net.rx.size,
        );
        let tx_meta = (
            net.tx.desc_phys,
            net.tx.avail_phys,
            net.tx.used_phys,
            net.tx.size,
        );

        let queue_init_result = (|| -> Result<Vec<QueuePublicationIdentityV1>> {
            // まずは queue_enable=0 のまま各キューを構成し、後でバッファ投入後に enable する
            net.configure_queue(0, rx_meta.0, rx_meta.1, rx_meta.2, rx_meta.3)?;
            net.configure_queue(1, tx_meta.0, tx_meta.1, tx_meta.2, tx_meta.3)?;
            // Interrupt configuration is owned by the same init transaction.
            // Its exact before-state receipt remains available to rollback if
            // any following queue or device transition fails.
            attempt.configure_polling_only_exact()?;
            let rx_publications = net.fill_rx_buffers()?;
            // DMA arena is mapped UC once; queue initialization uses only that
            // canonical mapping and does not create observation aliases.
            net.rx.flush_cache();
            net.tx.flush_cache();
            // バッファ準備が完了した後に queue_enable を 1 にする
            net.enable_queue(0)?;
            net.enable_queue(1)?;
            Ok(rx_publications)
        })();
        let initial_rx_publications = match queue_init_result {
            Ok(publications) => publications,
            Err(init_error) => return attempt.fail_with_queue_custody(init_error, &mut net),
        };
        bootchk_queue_state("virtio-net", 0, &net.rx);
        bootchk_queue_state("virtio-net", 1, &net.tx);
        serial_println!(
            "[NET][rx_init] avail_idx={} used_idx={} buf_phys_base=0x{:x} buf_stride=0x{:x}",
            net.rx.driver_avail_idx,
            net.rx.device_used_idx,
            net.rx.buf_phys_base,
            net.rx.buf_stride
        );
        serial_println!(
            "[NET] vring phys rx_desc=0x{:x} rx_avail=0x{:x} rx_used=0x{:x} tx_desc=0x{:x} tx_avail=0x{:x} tx_used=0x{:x}",
            rx_meta.0,
            rx_meta.1,
            rx_meta.2,
            tx_meta.0,
            tx_meta.1,
            tx_meta.2
        );
        serial_println!(
            "[NET] queue_notify_off readback q0={} q1={} notify_mult={}",
            unsafe { ptr::read_volatile(&(*net.common).queue_notify_off) },
            {
                unsafe { ptr::write_volatile(&mut (*net.common).queue_select, 1) };
                let off = unsafe { ptr::read_volatile(&(*net.common).queue_notify_off) };
                unsafe { ptr::write_volatile(&mut (*net.common).queue_select, 0) };
                off
            },
            net.notify_mult
        );

        let ready_status = VIRTIO_STATUS_ACKNOWLEDGE
            | VIRTIO_STATUS_DRIVER
            | VIRTIO_STATUS_FEATURES_OK
            | VIRTIO_STATUS_DRIVER_OK;
        net.write_device_status(ready_status);
        mfence_lfence();
        if net.read_device_status() != ready_status {
            return attempt.fail_with_queue_custody(Error::IOError, &mut net);
        }
        // The kernel grants bus mastering only after VERSION_1 and
        // ACCESS_PLATFORM are negotiated and DRIVER_OK is read back.
        if attempt.endpoint_dma.is_some() {
            let Some(cap) = attempt
                .dma_manager
                .as_ref()
                .and_then(|manager| manager.regions().first())
                .map(|region| *region.capability())
            else {
                return attempt.fail_with_queue_custody(Error::PermissionDenied, &mut net);
            };
            if let Some(Err(error)) = attempt.endpoint_dma.as_mut().map(|gate| gate.activate(cap)) {
                attempt.quarantine_with_queue_custody(
                    &mut net,
                    NetDeviceStopFailureV1::MissingInterruptCustody,
                );
                return Err(error);
            }
        }
        // queue_notify_off が後段で更新されるケースに備え、DriverOK 後に改めてキックしておく
        if let Err(error) = net.notify_queue(0) {
            for publication in initial_rx_publications.iter().copied() {
                if let Err(failure) = net.rx.record_notify_indeterminate(publication) {
                    attempt.quarantine_with_queue_custody(
                        &mut net,
                        NetDeviceStopFailureV1::QueueContractViolation(failure),
                    );
                    return Err(Error::IOError);
                }
                if let Some(receipt) = attempt.close_receipt.as_mut() {
                    if let Err(failure) = receipt.record_indeterminate_rx(publication) {
                        attempt.quarantine_with_queue_custody(&mut net, failure);
                        return Err(Error::IOError);
                    }
                }
            }
            return attempt.fail_with_queue_custody(error, &mut net);
        }
        for publication in initial_rx_publications.iter().copied() {
            if let Err(failure) = net.rx.record_notify_submitted(publication) {
                attempt.quarantine_with_queue_custody(
                    &mut net,
                    NetDeviceStopFailureV1::QueueContractViolation(failure),
                );
                return Err(Error::IOError);
            }
        }

        net.mac = MacAddr(match read_stable_mac_v1(net.common, net.device_cfg) {
            Ok(mac) => mac,
            Err(error) => return attempt.fail_with_queue_custody(error, &mut net),
        });
        net.ip6_ll = Ipv6Addr::from_eui64(net.mac);

        // From this point every dataplane effect is owned by the committed,
        // generation-bound runtime lease rather than the init wrapper.
        attempt.commit(&mut net)?;

        serial_println!(
            "[NET] cfg queue_notify_off={} notify_mult={} queue0_size={} queue1_size={} desc_lo=0x{:x} avail_lo=0x{:x} used_lo=0x{:x}",
            unsafe { ptr::read_volatile(&(*net.common).queue_notify_off) },
            net.notify_mult,
            net.rx.size,
            net.tx.size,
            rx_meta.0,
            rx_meta.1,
            rx_meta.2
        );
        serial_println!(
            "[NET][cfg] dma_uc={} alias_maps=0",
            DMA_MAP_UC_DEFAULT as u8
        );
        // 立ち上がり直後に ARP を数回ブロードキャストして hostfwd の経路生存を確認
        for i in 0..3 {
            if let Err(e) = net.send_arp_broadcast() {
                serial_println!("[NET][boot] arp_broadcast[{}] err={:?}", i, e);
                if boot_probe_requires_constructor_abort_v1(&e, net.has_device_lease()) {
                    return Err(Error::IOError);
                }
            } else {
                serial_println!("[NET][boot] arp_broadcast[{}] ok", i);
            }
        }
        // slirp の hostfwd を開くため、ゲートウェイ宛に UDP を複数回送る
        for i in 0..3 {
            if let Err(e) = net.send_udp_probe() {
                serial_println!("[NET][boot] udp_probe[{}] err={:?}", i, e);
                if boot_probe_requires_constructor_abort_v1(&e, net.has_device_lease()) {
                    return Err(Error::IOError);
                }
            } else {
                serial_println!("[NET][boot] udp_probe[{}] ok", i);
            }
        }

        match NetSockServerIpc::new(boot_info as *const BootInfo) {
            Ok(ipc) => {
                serial_println!("[NET][sock] ipc init ok");
                net.sock_ipc = Some(ipc);
            }
            Err(err) => {
                serial_println!("[NET][sock] ipc init skipped err={:?}", err);
            }
        }

        // net-socket v1 (ring-per-client): initialise all available slots (best-effort).
        let mut v1_slots: Vec<NetSockServerIpcV1Slot> = Vec::new();
        let mut v1_states: Vec<Box<NetSockState>> = Vec::new();
        for slot_index in 0..abi::net::NET_XCHAN_V1_SLOT_COUNT {
            match NetSockServerIpcV1Slot::new(boot_info as *const BootInfo, slot_index) {
                Ok(ipc) => {
                    serial_println!("[NET][sock] ipc(v1) init ok slot={}", slot_index);
                    v1_slots.push(ipc);
                    v1_states.push(Box::new(NetSockState::new()));
                }
                Err(Error::NotFound) => continue,
                Err(err) => {
                    serial_println!(
                        "[NET][sock] ipc(v1) init skipped slot={} err={:?}",
                        slot_index,
                        err
                    );
                    break;
                }
            }
        }
        net.sock_ipc_v1 = v1_slots;
        net.sock_state_v1 = v1_states;
        net.resp_pending_v1 = vec![None; net.sock_ipc_v1.len()];

        Ok(net)
    }
    fn configure_queue(
        &mut self,
        index: u16,
        desc_phys: u64,
        avail_phys: u64,
        used_phys: u64,
        size: u16,
    ) -> Result<()> {
        unsafe {
            let queue_count = ptr::read_volatile(&(*self.common).num_queues);
            ptr::write_volatile(&mut (*self.common).queue_select, index);
            let selected = ptr::read_volatile(&(*self.common).queue_select);
            let max = ptr::read_volatile(&(*self.common).queue_size);
            let initial_enable = ptr::read_volatile(&(*self.common).queue_enable);
            validate_queue_preflight_v1(queue_count, selected, max, initial_enable, index, size)
                .map_err(|_| Error::InvalidArgument)?;
            ptr::write_volatile(&mut (*self.common).queue_size, size);
            ptr::write_volatile(
                &mut (*self.common).queue_msix_vector,
                VIRTIO_MSIX_NO_VECTOR_V1,
            );
            ptr::write_volatile(&mut (*self.common).queue_desc_lo, desc_phys as u32);
            ptr::write_volatile(&mut (*self.common).queue_desc_hi, (desc_phys >> 32) as u32);
            ptr::write_volatile(&mut (*self.common).queue_avail_lo, avail_phys as u32);
            ptr::write_volatile(
                &mut (*self.common).queue_avail_hi,
                (avail_phys >> 32) as u32,
            );
            ptr::write_volatile(&mut (*self.common).queue_used_lo, used_phys as u32);
            ptr::write_volatile(&mut (*self.common).queue_used_hi, (used_phys >> 32) as u32);
            let observed = NetQueueConfigurationReadbackV1 {
                size: ptr::read_volatile(&(*self.common).queue_size),
                enable: ptr::read_volatile(&(*self.common).queue_enable),
                vector: ptr::read_volatile(&(*self.common).queue_msix_vector),
                desc: u64::from(ptr::read_volatile(&(*self.common).queue_desc_lo))
                    | (u64::from(ptr::read_volatile(&(*self.common).queue_desc_hi)) << 32),
                avail: u64::from(ptr::read_volatile(&(*self.common).queue_avail_lo))
                    | (u64::from(ptr::read_volatile(&(*self.common).queue_avail_hi)) << 32),
                used: u64::from(ptr::read_volatile(&(*self.common).queue_used_lo))
                    | (u64::from(ptr::read_volatile(&(*self.common).queue_used_hi)) << 32),
            };
            validate_queue_configuration_readback_v1(
                observed, size, desc_phys, avail_phys, used_phys,
            )
            .map_err(|_| Error::IOError)?;
        }
        Ok(())
    }
    fn enable_queue(&self, index: u16) -> Result<()> {
        let expected_size = match index {
            0 => self.rx.size,
            1 => self.tx.size,
            _ => return Err(Error::InvalidArgument),
        };
        unsafe {
            ptr::write_volatile(&mut (*self.common).queue_select, index);
            let selected = ptr::read_volatile(&(*self.common).queue_select);
            let size = ptr::read_volatile(&(*self.common).queue_size);
            let enable_before = ptr::read_volatile(&(*self.common).queue_enable);
            validate_queue_enable_preflight_v1(selected, size, enable_before, index, expected_size)
                .map_err(|_| Error::IOError)?;
            ptr::write_volatile(&mut (*self.common).queue_enable, 1u16);
            let enable_after = ptr::read_volatile(&(*self.common).queue_enable);
            validate_queue_enable_readback_v1(
                selected,
                size,
                enable_before,
                enable_after,
                index,
                expected_size,
            )
            .map_err(|_| Error::IOError)?;
        }
        Ok(())
    }
    pub(super) fn notify_queue(&self, index: u16) -> Result<()> {
        if self.notify_base.is_null() {
            return Err(Error::InvalidArgument);
        }
        // avail 更新の後に MMIO notify を行う（virtio wmb）。
        mfence();
        unsafe {
            ptr::write_volatile(&mut (*self.common).queue_select, index);
            if ptr::read_volatile(&(*self.common).queue_select) != index {
                return Err(Error::IOError);
            }
        }
        let off = unsafe { ptr::read_volatile(&(*self.common).queue_notify_off) };
        let address = calculate_notify_address_v1(
            self.notify_base as usize,
            self.notify_length,
            off,
            self.notify_mult,
        )?;
        let addr = address.address as *mut u16;
        unsafe {
            ptr::write_volatile(addr, index);
        }
        Ok(())
    }
    pub fn poll(&mut self) -> bool {
        let work = self.poll_queues();
        if !self.has_device_lease() {
            return false;
        }
        let Some(endpoint) = self.endpoint_dma.as_mut() else {
            return work;
        };
        match endpoint.acknowledge_network_irq() {
            Ok(delivered) => {
                self.irq_control_busy = false;
                // A completion can race the last used-ring read and ISR clear.
                // After every acknowledged delivery, inspect both rings again.
                work || delivered
            }
            Err(Error::WouldBlock) => {
                self.irq_control_busy = true;
                work
            }
            Err(_) => {
                self.quarantine_runtime_authority(NetDeviceStopFailureV1::MissingInterruptCustody);
                false
            }
        }
    }

    fn poll_queues(&mut self) -> bool {
        if self.device_lease.is_none() {
            return false;
        }
        if let Err(failure) = self.validate_dataplane_generation() {
            self.quarantine_queue_contract(failure);
            return false;
        }
        self.dbg_poll_counter = self.dbg_poll_counter.wrapping_add(1);
        if (self.dbg_poll_counter & 0x3f) == 0 {
            let _ = diag_ring::diag_flags_sync(diag_ring::TELEMETRY_RING_BASE_UVA);
        }
        pager::drive_reclaim();
        let pre_rx_used = self.rx.device_used_idx;
        let pre_tx_used = self.tx.device_used_idx;
        let mut did_work = false;
        mfence_lfence();
        // net-socket IPC は待ち時間がユーザ空間全体の進行を止めやすいので、poll 先頭で優先処理する。
        let ipc_work = self.poll_net_socket_ipc();
        did_work |= self.poll_local_streams();
        if ipc_work {
            did_work = true;
        }
        let now_ticks = self.now_ticks();
        let now_ms = Self::ticks_to_ms(now_ticks);
        let selftest_pending =
            !self.selftest_udp_echo_ok || !self.selftest_ping_ok || self.gateway_mac.is_none();
        let net_pending = self.net_pending();
        let telemetry_due = self.telemetry.should_poll(now_ticks);
        // Both IRQ and IPC wakeups check the authoritative used indices.
        let queue_progress_pending = unsafe {
            ptr::read_volatile(self.rx.used_idx_ptr()) != self.rx.device_used_idx
                || ptr::read_volatile(self.tx.used_idx_ptr()) != self.tx.device_used_idx
        };
        if !queue_progress_pending
            && !ipc_work
            && !selftest_pending
            && !telemetry_due
            && !net_pending
        {
            return did_work;
        }
        self.status_cache.record_now_ms(now_ms);
        self.status_cache.maybe_refresh(now_ms, &self.net_stats);
        self.selftest_tick(now_ticks);
        self.telemetry_tick(now_ticks);
        if self.device_lease.is_none() {
            return false;
        }
        let rx_hw_used = unsafe { ptr::read_volatile(self.rx.used_idx_ptr()) };
        let rx_hw_avail = unsafe { ptr::read_volatile(self.rx.avail_idx_ptr()) };
        let tx_hw_used = unsafe { ptr::read_volatile(self.tx.used_idx_ptr()) };
        let tx_hw_avail = unsafe { ptr::read_volatile(self.tx.avail_idx_ptr()) };
        self.queue_health.observe(
            rx_hw_avail,
            rx_hw_used,
            tx_hw_avail,
            tx_hw_used,
            self.rx.size,
            self.tx.size,
        );
        let mut rx_budget = if cfg!(target_arch = "aarch64") {
            32usize
        } else {
            usize::MAX
        };
        loop {
            if rx_budget == 0 {
                break;
            }
            let receipt = match self.rx.observe_next_used() {
                Ok(Some(receipt)) => receipt,
                Ok(None) => break,
                Err(failure) => {
                    self.quarantine_queue_contract(failure);
                    return false;
                }
            };
            rx_budget = rx_budget.saturating_sub(1);
            if let Err(failure) = self.rx.validate_used_receipt_binding(receipt) {
                self.quarantine_queue_contract(failure);
                return false;
            }
            let descriptor_id = receipt.descriptor_id;
            let (buf_ptr, buf_phys) = self.rx.buf_ptr(descriptor_id);
            let frame_len = receipt.len as usize - self.rx_hdr_len;
            let frame_ptr = unsafe { buf_ptr.add(self.rx_hdr_len) };
            if let Err(failure) = unsafe {
                self.handle_frame(frame_ptr, frame_len, buf_phys + self.rx_hdr_len as u64)
            } {
                self.quarantine_queue_contract(failure);
                return false;
            }
            if self.device_lease.is_none() {
                return false;
            }
            if let Err(failure) = self.rx.retire_used(descriptor_id) {
                self.quarantine_queue_contract(failure);
                return false;
            }
            if self.rx.is_incarnation_exhausted() {
                if let Err(failure) = self.renew_exhausted_queue(0) {
                    self.quarantine_queue_contract(failure);
                    return false;
                }
                return true;
            }
        }

        let tx_budget = usize::from(self.tx.size);
        if let Err(failure) = self.tx.retire_completed_tx(tx_budget) {
            self.quarantine_queue_contract(failure);
            return false;
        }
        self.dhcp_tick(now_ticks);
        if self.device_lease.is_none() {
            return false;
        }
        self.dns_tick(now_ticks);
        if self.device_lease.is_none() {
            return false;
        }
        // RX and control handlers can publish with a fresh clock sample.
        let now_ticks = self.now_ticks();
        self.tcp_tick(now_ticks);
        #[cfg(feature = "codex-host-callback")]
        {
            did_work |= self.poll_host_callback(now_ticks);
        }
        if self.device_lease.is_none() {
            return false;
        }
        self.ipv6_tick(now_ticks);
        if self.device_lease.is_none() {
            return false;
        }
        if self.poll_net_socket_ipc() {
            did_work = true;
        }
        if self.rx.device_used_idx != pre_rx_used || self.tx.device_used_idx != pre_tx_used {
            did_work = true;
        }
        did_work
    }
    fn now_ticks(&mut self) -> u64 {
        let observed =
            protocol_clock().or_else(|| query_telemetry().ok().map(|t| t.scheduler_ticks));
        self.last_sched_ticks = observed
            .unwrap_or(self.last_sched_ticks)
            .max(self.last_sched_ticks);
        self.last_sched_ticks
    }
    fn ticks_to_ms(ticks: u64) -> u64 {
        ticks.saturating_mul(1000).saturating_div(SCHED_HZ.max(1))
    }
}

/// Guest CLOCK_MONOTONIC is the virtual counter. Other targets retain their
/// scheduler clock. A second read in the same tick must not advance TCP time.
fn protocol_clock() -> Option<u64> {
    #[cfg(all(target_arch = "aarch64", target_os = "none"))]
    {
        let counter: u64;
        let frequency: u64;
        unsafe {
            core::arch::asm!("isb","mrs {ticks}, cntvct_el0","mrs {hz}, cntfrq_el0",
              ticks=out(reg) counter,hz=out(reg) frequency,options(nostack,preserves_flags));
        }
        if frequency == 0 {
            return None;
        }
        return u64::try_from(u128::from(counter) * u128::from(SCHED_HZ) / u128::from(frequency))
            .ok();
    }
    #[cfg(not(all(target_arch = "aarch64", target_os = "none")))]
    None
}

/// The poll can publish or receive a segment after its first clock sample.
/// A slightly newer event is due on a later tick. Keep natural wrap valid.
fn tcp_elapsed(now: u64, since: u64) -> u64 {
    (now.wrapping_sub(since) as i64).max(0) as u64
}

impl Drop for VirtioNet {
    fn drop(&mut self) {
        if self.device_lease.is_none() {
            return;
        }
        if let Err(failure) = self.close_runtime_transaction() {
            self.quarantine_runtime_authority(failure);
        }
    }
}

#[cfg(test)]
mod v1_response_retry_tests {
    use super::*;

    #[test]
    fn device_lease_registry_rejects_stale_owner_and_generation() {
        let mut registry = NetDeviceLeaseRegistryV1::new();
        let identity = registry.reserve(7).expect("initial reservation");
        registry
            .transition(
                identity,
                NetDeviceLeasePhaseV1::Initializing,
                NetDeviceLeasePhaseV1::Live,
            )
            .expect("initializing to live");

        let stale = NetDeviceIdentityV1 {
            owner_pid: identity.owner_pid,
            generation: identity.generation + 1,
        };
        assert_eq!(
            registry.transition(
                stale,
                NetDeviceLeasePhaseV1::Live,
                NetDeviceLeasePhaseV1::Closing,
            ),
            Err(NetDeviceStopFailureV1::StaleDeviceLease)
        );
        assert!(matches!(
            &registry.slot,
            NetDeviceSlotV1::Live(current) if *current == identity
        ));

        registry
            .transition(
                identity,
                NetDeviceLeasePhaseV1::Live,
                NetDeviceLeasePhaseV1::Closing,
            )
            .expect("live to closing");
        registry
            .transition(
                identity,
                NetDeviceLeasePhaseV1::Closing,
                NetDeviceLeasePhaseV1::Retired,
            )
            .expect("closing to retired");
        let next = registry.reserve(8).expect("next generation");
        assert!(next.generation > identity.generation);
    }

    #[test]
    fn device_lease_fsm_rejects_skipped_reverse_and_duplicate_edges() {
        let mut registry = NetDeviceLeaseRegistryV1::new();
        let identity = registry.reserve(17).expect("reservation");
        assert_eq!(
            registry.transition(
                identity,
                NetDeviceLeasePhaseV1::Initializing,
                NetDeviceLeasePhaseV1::Retired,
            ),
            Err(NetDeviceStopFailureV1::IllegalDeviceTransition)
        );
        registry
            .transition(
                identity,
                NetDeviceLeasePhaseV1::Initializing,
                NetDeviceLeasePhaseV1::Live,
            )
            .expect("initializing to live");
        assert_eq!(
            registry.transition(
                identity,
                NetDeviceLeasePhaseV1::Live,
                NetDeviceLeasePhaseV1::Initializing,
            ),
            Err(NetDeviceStopFailureV1::IllegalDeviceTransition)
        );
        assert_eq!(
            registry.transition(
                identity,
                NetDeviceLeasePhaseV1::Live,
                NetDeviceLeasePhaseV1::Live,
            ),
            Err(NetDeviceStopFailureV1::IllegalDeviceTransition)
        );
    }

    #[test]
    fn commit_live_fault_keeps_lease_initializing_for_custody_quarantine() {
        let identity = NetDeviceIdentityV1 {
            owner_pid: 17,
            generation: 91,
        };
        let mut lease = NetDeviceLeaseV1 {
            identity,
            phase: NetDeviceLeasePhaseV1::Initializing,
        };

        assert_eq!(
            lease.commit_live_with(|observed| {
                assert_eq!(observed, identity);
                Err(NetDeviceStopFailureV1::StaleDeviceLease)
            }),
            Err(NetDeviceStopFailureV1::StaleDeviceLease)
        );
        assert_eq!(lease.phase, NetDeviceLeasePhaseV1::Initializing);
    }

    #[test]
    fn init_commit_preconditions_fail_closed_before_authority_transfer() {
        let valid = NetInitCommitPreconditionsV1 {
            dma_manager: true,
            dma_mapping: true,
            device_lease: true,
            close_receipt: true,
            interrupt_custody: true,
            config_custody: true,
            queue_custody_unclaimed: true,
        };
        assert_eq!(validate_net_init_commit_preconditions_v1(valid), Ok(()));
        assert_eq!(
            validate_net_init_commit_preconditions_v1(NetInitCommitPreconditionsV1 {
                dma_manager: false,
                ..valid
            }),
            Err(NetDeviceStopFailureV1::CommitMissingDmaManager)
        );
        assert_eq!(
            validate_net_init_commit_preconditions_v1(NetInitCommitPreconditionsV1 {
                dma_mapping: false,
                ..valid
            }),
            Err(NetDeviceStopFailureV1::CommitMissingDmaMapping)
        );
        assert_eq!(
            validate_net_init_commit_preconditions_v1(NetInitCommitPreconditionsV1 {
                device_lease: false,
                ..valid
            }),
            Err(NetDeviceStopFailureV1::CommitMissingDeviceLease)
        );
        assert_eq!(
            validate_net_init_commit_preconditions_v1(NetInitCommitPreconditionsV1 {
                close_receipt: false,
                ..valid
            }),
            Err(NetDeviceStopFailureV1::CommitMissingCloseReceipt)
        );
        assert_eq!(
            validate_net_init_commit_preconditions_v1(NetInitCommitPreconditionsV1 {
                interrupt_custody: false,
                ..valid
            }),
            Err(NetDeviceStopFailureV1::CommitMissingInterruptCustody)
        );
        assert_eq!(
            validate_net_init_commit_preconditions_v1(NetInitCommitPreconditionsV1 {
                config_custody: false,
                ..valid
            }),
            Err(NetDeviceStopFailureV1::CommitMissingConfigCustody)
        );
        assert_eq!(
            validate_net_init_commit_preconditions_v1(NetInitCommitPreconditionsV1 {
                queue_custody_unclaimed: false,
                ..valid
            }),
            Err(NetDeviceStopFailureV1::CommitQueueCustodyAlreadyExtracted)
        );
    }

    #[test]
    fn quarantined_device_authority_blocks_reacquisition() {
        let mut registry = NetDeviceLeaseRegistryV1::new();
        let identity = registry.reserve(11).expect("reservation");
        let authority = NetCleanupAuthorityV1 {
            endpoint_dma: None,
            dma_manager: None,
            dma_mapping_bytes: 0,
            cfg_mappings: Vec::new(),
            interrupt_configuration: None,
            queue_custody: NetQueueCleanupCustodyV1::PreQueueInit,
            close_receipt: NetDeviceCloseReceiptV1::new(identity),
            failure: NetDeviceStopFailureV1::DeviceResetMismatch,
        };
        assert!(
            registry
                .quarantine(identity, NetDeviceLeasePhaseV1::Initializing, authority,)
                .is_ok()
        );
        assert_eq!(
            registry.reserve(12),
            Err(NetDeviceStopFailureV1::DeviceLeaseUnavailable)
        );
    }

    #[test]
    fn exhausted_generation_fails_without_occupying_slot() {
        let mut registry = NetDeviceLeaseRegistryV1::new();
        registry.next_generation = u64::MAX;
        assert_eq!(
            registry.reserve(5),
            Err(NetDeviceStopFailureV1::DeviceLeaseGenerationExhausted)
        );
        assert!(matches!(&registry.slot, NetDeviceSlotV1::Vacant));
    }

    #[test]
    fn progressive_close_phase_rejects_gap_and_retains_prefix() {
        let identity = NetDeviceIdentityV1 {
            owner_pid: 3,
            generation: 19,
        };
        let mut receipt = NetDeviceCloseReceiptV1::new(identity);
        assert_eq!(
            receipt.advance(NetClosePhaseV1::Open, NetClosePhaseV1::DeviceReset),
            Err(NetDeviceStopFailureV1::IllegalCloseTransition)
        );
        receipt
            .advance(NetClosePhaseV1::Open, NetClosePhaseV1::InterruptMasked)
            .expect("interrupt close");
        assert_eq!(
            receipt.advance(NetClosePhaseV1::Open, NetClosePhaseV1::DeviceReset),
            Err(NetDeviceStopFailureV1::StaleDeviceLease)
        );
        assert_eq!(receipt.phase, NetClosePhaseV1::InterruptMasked);
        assert_eq!(
            receipt.advance(
                NetClosePhaseV1::InterruptMasked,
                NetClosePhaseV1::InterruptMasked,
            ),
            Err(NetDeviceStopFailureV1::IllegalCloseTransition)
        );
        receipt
            .advance(
                NetClosePhaseV1::InterruptMasked,
                NetClosePhaseV1::DeviceReset,
            )
            .expect("device reset");
        receipt
            .advance(
                NetClosePhaseV1::DeviceReset,
                NetClosePhaseV1::QueuesObserved,
            )
            .expect("queue observation");
        receipt.record_cfg_close_infallible(&MappedCap::default());
        assert_eq!(receipt.cfg_mapping_closed, 1);
        assert!(receipt.cfg_receipts[0].is_some());
    }

    #[test]
    fn rx_burst_and_tx_rings_fit_the_existing_dma_lease() {
        assert_eq!(rx_queue_depth(7, abi::net::NETWORK_DMA_BURST_PAGES), None);
        assert_eq!(
            rx_queue_depth(8, abi::net::NETWORK_DMA_BURST_PAGES),
            Some(8)
        );
        assert_eq!(
            rx_queue_depth(15, abi::net::NETWORK_DMA_BURST_PAGES),
            Some(8)
        );
        assert_eq!(
            rx_queue_depth(256, abi::net::NETWORK_DMA_BURST_PAGES),
            Some(MAX_RX_QUEUE_SIZE)
        );
        assert_eq!(
            rx_queue_depth(256, abi::net::NETWORK_DMA_LEGACY_PAGES),
            Some(16)
        );
        assert_eq!(rx_queue_depth(256, 107), None);
        let arena_bytes = abi::net::NETWORK_DMA_BURST_PAGES * 4096;
        let mut backing = alloc::vec![0u64; arena_bytes / 8];
        let mut arena = DmaArena::new(backing.as_mut_ptr() as usize, 0x300000, arena_bytes);
        for (index, size) in [(0, MAX_RX_QUEUE_SIZE), (1, TX_QUEUE_SIZE)] {
            let q = Queue::new(
                &mut arena,
                index,
                1,
                size,
                NET_BUF_STRIDE,
                usize::from(size),
            )
            .unwrap();
            assert_eq!(q.size, size);
        }
        assert!(validate_queue_enable_readback_v1(0, 8, 0, 1, 0, 16).is_err());
    }

    #[test]
    fn reset_and_interrupt_readback_failures_are_fail_closed() {
        assert_eq!(
            validate_queue_preflight_v1(1, 0, TX_QUEUE_SIZE, 0, 0, TX_QUEUE_SIZE),
            Err(NetDeviceStopFailureV1::QueueConfigurationMismatch)
        );
        assert_eq!(
            validate_queue_preflight_v1(2, 1, TX_QUEUE_SIZE, 0, 0, TX_QUEUE_SIZE),
            Err(NetDeviceStopFailureV1::QueueSelectMismatch)
        );
        let exact_queue = NetQueueConfigurationReadbackV1 {
            size: TX_QUEUE_SIZE,
            enable: 0,
            vector: VIRTIO_MSIX_NO_VECTOR_V1,
            desc: 0x1000,
            avail: 0x2000,
            used: 0x3000,
        };
        assert_eq!(
            validate_queue_configuration_readback_v1(
                exact_queue,
                TX_QUEUE_SIZE,
                0x1000,
                0x2000,
                0x3000,
            ),
            Ok(())
        );
        assert_eq!(
            validate_queue_configuration_readback_v1(
                NetQueueConfigurationReadbackV1 {
                    used: 0x4000,
                    ..exact_queue
                },
                TX_QUEUE_SIZE,
                0x1000,
                0x2000,
                0x3000,
            ),
            Err(NetDeviceStopFailureV1::QueueConfigurationMismatch)
        );
        assert_eq!(
            validate_queue_enable_readback_v1(0, TX_QUEUE_SIZE, 0, 0, 0, TX_QUEUE_SIZE),
            Err(NetDeviceStopFailureV1::QueueConfigurationMismatch)
        );
        assert_eq!(
            validate_queue_enable_readback_v1(0, TX_QUEUE_SIZE, 0, 1, 0, TX_QUEUE_SIZE),
            Ok(())
        );
        assert_eq!(
            validate_queue_reset_readback_v1(&[0; NET_INIT_QUEUE_CAPACITY_V1], 0,),
            Err(NetDeviceStopFailureV1::QueueResetMismatch)
        );
        assert_eq!(
            validate_queue_reset_readback_v1(&[0, 1], 2),
            Err(NetDeviceStopFailureV1::QueueResetMismatch)
        );
        assert_eq!(
            validate_interrupt_mask_readback_v1(
                Some(0),
                VIRTIO_MSIX_NO_VECTOR_V1,
                &[VIRTIO_MSIX_NO_VECTOR_V1; NET_INIT_QUEUE_CAPACITY_V1],
                2,
            ),
            Err(NetDeviceStopFailureV1::InterruptMaskMismatch)
        );
        assert_eq!(
            validate_interrupt_mask_readback_v1(
                Some(1),
                0,
                &[VIRTIO_MSIX_NO_VECTOR_V1; NET_INIT_QUEUE_CAPACITY_V1],
                2,
            ),
            Err(NetDeviceStopFailureV1::InterruptMaskMismatch)
        );
        assert_eq!(
            validate_interrupt_mask_readback_v1(
                Some(1),
                VIRTIO_MSIX_NO_VECTOR_V1,
                &[VIRTIO_MSIX_NO_VECTOR_V1, 0],
                2,
            ),
            Err(NetDeviceStopFailureV1::InterruptMaskMismatch)
        );
    }

    #[test]
    fn reset_observation_retains_progressive_prefix_and_exhausts_boundedly() {
        let mut progressive = NetDeviceResetReceiptV1::empty();
        progressive.reset_write_submitted = true;
        let mut statuses = [VIRTIO_STATUS_DRIVER_OK, VIRTIO_STATUS_DRIVER, 0].into_iter();
        assert_eq!(
            observe_device_reset_to_zero_v1(&mut progressive, || { statuses.next().unwrap_or(0) }),
            Ok(())
        );
        assert_eq!(progressive.observations, 3);
        assert_eq!(
            &progressive.status_observations[..3],
            &[VIRTIO_STATUS_DRIVER_OK, VIRTIO_STATUS_DRIVER, 0]
        );

        let mut exhausted = NetDeviceResetReceiptV1::empty();
        exhausted.reset_write_submitted = true;
        assert_eq!(
            observe_device_reset_to_zero_v1(&mut exhausted, || VIRTIO_STATUS_DRIVER_OK),
            Err(NetDeviceStopFailureV1::DeviceResetMismatch)
        );
        assert_eq!(
            exhausted.observations as usize,
            NET_DEVICE_RESET_OBSERVATION_LIMIT_V1
        );
        assert!(
            exhausted
                .status_observations
                .iter()
                .all(|status| *status == VIRTIO_STATUS_DRIVER_OK)
        );
    }

    #[test]
    fn notify_address_contract_rejects_odd_overflow_and_out_of_range() {
        assert!(valid_notify_multiplier_v1(0));
        assert!(valid_notify_multiplier_v1(2));
        assert!(valid_notify_multiplier_v1(8));
        assert!(!valid_notify_multiplier_v1(1));
        assert!(!valid_notify_multiplier_v1(3));
        assert_eq!(
            calculate_notify_address_v1(0x1000, 4, 1, 2),
            Ok(NetNotifyAddressV1 {
                byte_offset: 2,
                address: 0x1002,
                end: 0x1004,
            })
        );
        assert_eq!(
            calculate_notify_address_v1(0x1000, 2, u16::MAX, 0),
            Ok(NetNotifyAddressV1 {
                byte_offset: 0,
                address: 0x1000,
                end: 0x1002,
            })
        );
        assert_eq!(
            calculate_notify_address_v1(0x1000, 4, 2, 2),
            Err(Error::InvalidArgument)
        );
        assert_eq!(
            calculate_notify_address_v1(0x1001, 4, 0, 0),
            Err(Error::InvalidArgument)
        );
        assert_eq!(
            calculate_notify_address_v1(usize::MAX - 1, 4, 0, 0),
            Err(Error::InvalidArgument)
        );
        assert_eq!(
            calculate_notify_address_v1(0x1000, 4, 0, 1),
            Err(Error::InvalidArgument)
        );
    }

    #[test]
    fn dataplane_generation_must_match_the_live_device_lease() {
        let identity = NetDeviceIdentityV1 {
            owner_pid: 9,
            generation: 71,
        };
        assert_eq!(
            validate_dataplane_generations_v1(identity, NetDeviceLeasePhaseV1::Live, 71, 71,),
            Ok(())
        );
        assert_eq!(
            validate_dataplane_generations_v1(identity, NetDeviceLeasePhaseV1::Live, 70, 71,),
            Err(QueueContractFailureV1::WrongGeneration)
        );
        assert_eq!(
            validate_dataplane_generations_v1(identity, NetDeviceLeasePhaseV1::Closing, 71, 71,),
            Err(QueueContractFailureV1::WrongGeneration)
        );
    }

    #[test]
    fn cleanup_entry_requires_exact_closing_identity_and_generation() {
        let identity = NetDeviceIdentityV1 {
            owner_pid: 9,
            generation: 72,
        };
        assert_eq!(
            validate_cleanup_identity_v1(identity, NetDeviceLeasePhaseV1::Closing, identity),
            Ok(())
        );
        assert_eq!(
            validate_cleanup_identity_v1(identity, NetDeviceLeasePhaseV1::Live, identity),
            Err(NetDeviceStopFailureV1::CleanupIdentityMismatch)
        );
        assert_eq!(
            validate_cleanup_identity_v1(
                identity,
                NetDeviceLeasePhaseV1::Closing,
                NetDeviceIdentityV1 {
                    generation: 73,
                    ..identity
                },
            ),
            Err(NetDeviceStopFailureV1::CleanupIdentityMismatch)
        );
    }

    #[test]
    fn indeterminate_tx_custody_is_generation_bound_and_idempotent() {
        let identity = NetDeviceIdentityV1 {
            owner_pid: 4,
            generation: 81,
        };
        let mut close = NetDeviceCloseReceiptV1::new(identity);
        let publication = QueuePublicationIdentityV1 {
            queue_index: 1,
            descriptor_id: 3,
            device_generation: 81,
            queue_epoch: 0,
            avail_sequence: 9,
        };
        assert_eq!(close.record_indeterminate_tx(publication), Ok(()));
        assert_eq!(close.record_indeterminate_tx(publication), Ok(()));
        assert_eq!(close.indeterminate_tx[3], Some(publication));
        assert_eq!(
            close.record_indeterminate_tx(QueuePublicationIdentityV1 {
                device_generation: 82,
                ..publication
            }),
            Err(NetDeviceStopFailureV1::CleanupIdentityMismatch)
        );
    }

    #[test]
    fn indeterminate_rx_custody_is_generation_and_queue_bound() {
        let identity = NetDeviceIdentityV1 {
            owner_pid: 4,
            generation: 82,
        };
        let mut close = NetDeviceCloseReceiptV1::new(identity);
        close.prepare_rx(8).unwrap();
        let publication = QueuePublicationIdentityV1 {
            queue_index: 0,
            descriptor_id: 5,
            device_generation: 82,
            queue_epoch: 0,
            avail_sequence: 5,
        };
        assert_eq!(close.record_indeterminate_rx(publication), Ok(()));
        assert_eq!(close.record_indeterminate_rx(publication), Ok(()));
        assert_eq!(close.indeterminate_rx[5], Some(publication));
        assert_eq!(
            close.record_indeterminate_rx(QueuePublicationIdentityV1 {
                queue_index: 1,
                ..publication
            }),
            Err(NetDeviceStopFailureV1::CleanupIdentityMismatch)
        );
    }

    #[test]
    fn boot_probe_cannot_return_a_runtime_after_indeterminate_or_lease_loss() {
        let publication = QueuePublicationIdentityV1 {
            queue_index: 1,
            descriptor_id: 2,
            device_generation: 7,
            queue_epoch: 0,
            avail_sequence: 3,
        };
        assert!(boot_probe_requires_constructor_abort_v1(
            &TxPublicationErrorV1::Indeterminate {
                publication,
                notify_error: Error::IOError,
            },
            true,
        ));
        assert!(boot_probe_requires_constructor_abort_v1(
            &TxPublicationErrorV1::QueueContract(QueueContractFailureV1::AvailIndexMismatch,),
            true,
        ));
        assert!(boot_probe_requires_constructor_abort_v1(
            &TxPublicationErrorV1::Rejected(Error::PermissionDenied),
            true,
        ));
        assert!(boot_probe_requires_constructor_abort_v1(
            &TxPublicationErrorV1::Rejected(Error::IOError),
            false,
        ));
        assert!(!boot_probe_requires_constructor_abort_v1(
            &TxPublicationErrorV1::Rejected(Error::WouldBlock),
            true,
        ));
    }

    #[test]
    fn unstable_mac_generation_exhausts_without_returning_a_torn_value() {
        let mut generation = (0u8..16).into_iter();
        assert_eq!(
            read_stable_mac_samples_v1(
                || generation.next().unwrap_or(u8::MAX),
                || [1, 2, 3, 4, 5, 6],
            ),
            Err(Error::IOError)
        );
        let mut stable_generation = [7u8, 7u8].into_iter();
        assert_eq!(
            read_stable_mac_samples_v1(
                || stable_generation.next().unwrap_or(7),
                || [6, 5, 4, 3, 2, 1],
            ),
            Ok([6, 5, 4, 3, 2, 1])
        );
    }

    #[test]
    fn net_socket_ipc_wait_hint_includes_ipc_stor_for_v1_slots() {
        assert_eq!(net_socket_ipc_wait_hint(false, 0), WaitSet::NONE);
        assert_eq!(net_socket_ipc_wait_hint(true, 0), WaitSet::IPC_STOR);
        assert_eq!(net_socket_ipc_wait_hint(false, 1), WaitSet::IPC_STOR);
        assert_eq!(net_socket_ipc_wait_hint(true, 1), WaitSet::IPC_STOR);
    }

    #[test]
    fn send_or_defer_v1_response_retries_same_message_after_wouldblock() {
        let mut pending = None;
        let msg = NetSockRpcMsg::new(abi::net::NetSockOpcode::Send);
        let binding = V1ResponseReceiptBinding {
            payload_len: 3,
            payload_digest: Digest256::from_bytes([0x42; 32]),
        };
        let first = send_or_defer_v1_response(
            &mut pending,
            V1PendingResponse::with_receipt_binding(msg, binding),
            |_resp| Err(Error::WouldBlock),
        )
        .expect("wouldblock should defer");
        assert_eq!(first, V1ResponseSendState::DeferredWouldBlock);
        let retained = pending.as_ref().expect("pending retained");
        assert_eq!(retained.msg.req_id, msg.req_id);
        assert_eq!(retained.receipt_binding, Some(binding));

        let mut retried_req_id = 0;
        let retry = retry_pending_v1_response(&mut pending, |resp| {
            retried_req_id = resp.msg.req_id;
            Ok(())
        })
        .expect("retry send succeeds");
        assert_eq!(retry, V1ResponseSendState::Sent);
        assert_eq!(retried_req_id, msg.req_id);
        assert!(pending.is_none());
    }

    #[test]
    fn send_or_defer_v1_response_retains_same_message_after_notfound() {
        let mut pending = None;
        let msg = NetSockRpcMsg::new(abi::net::NetSockOpcode::TcpRecv);
        let first = send_or_defer_v1_response(
            &mut pending,
            V1PendingResponse::new(msg).with_expected_owner(Some((4103, 0))),
            |_resp| Err(Error::NotFound),
        );
        assert_eq!(first, Err(Error::NotFound));
        let retained = pending.as_ref().expect("pending retained");
        assert_eq!(retained.msg.req_id, msg.req_id);
        assert_eq!(retained.expected_owner, Some((4103, 0)));
    }

    #[test]
    fn pending_v1_response_marks_net_pending() {
        let pending = [
            Some(V1PendingResponse::new(NetSockRpcMsg::new(
                abi::net::NetSockOpcode::Send,
            ))),
            None,
        ];
        assert!(has_scheduler_visible_v1_responses(&None, &pending));
        let cleared = [None, None];
        assert!(!has_scheduler_visible_v1_responses(&None, &cleared));
    }

    #[test]
    fn pending_v1_request_snapshot_marks_net_pending() {
        let snapshot = NetSockRingSnapshotV1 {
            slot: 1,
            client_pid: 4105,
            head: 2,
            tail: 3,
            capacity: 8,
            next_tail_eq_head: false,
            head_status: abi::net::NET_SOCK_STATUS_READY,
            head_opcode: abi::net::NetSockOpcode::TcpOpen6 as u32,
            head_req_id: 19,
            head_trace_id: 19,
            tail_status: abi::net::NET_SOCK_STATUS_EMPTY,
            pending_kind: 0,
            pending_req_id: 0,
        };
        assert!(v1_request_snapshot_has_ready_request(&snapshot));
    }

    #[test]
    fn dns_pending_v1_marks_net_pending_even_without_resp_queue_entry() {
        let dns_pending = Some(DnsPendingV1 {
            slot_pos: 0,
            req_id: 7,
            qtype: 1,
        });
        let pending = [None, None];
        assert!(has_scheduler_visible_v1_responses(&dns_pending, &pending));
    }
}
