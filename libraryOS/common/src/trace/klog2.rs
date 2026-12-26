//! no_std KLog2 single-producer binary ring writer.
//!
//! The writer performs fixed binary appends only. It does not format text,
//! allocate, serialize JSON, compress, checksum, or perform IO.

use abi::klog2::{
    ActorId, ArtifactAckV1, ArtifactChunkFrameV1, ArtifactStreamDescriptorV1, EventClass,
    InitialImageAdmissionInvalidatedV1, InitialImageAdmissionReadyV1,
    KLOG2_CHUNK_FLAG_EVENT_HEADER_V2, KLOG2_MAGIC, KLOG2_VERSION, KlogAppEffectEdge,
    KlogChunkHeader, KlogChunkKind, KlogDisplayFrameDigestV1, KlogEventHeader, KlogEventHeaderV2,
    KlogGateVerdict, KlogGuestCodexAuthProjectionLifecycleV1, KlogGuestCodexTaskLifecycleV1,
    KlogGuestCommandAgentWorkspaceProvenanceV1, KlogGuestCommandCompletedV1,
    KlogGuestCommandInvalidatedV1, KlogGuestCommandLinuxCompatProvenanceV1,
    KlogGuestCommandOutputChunkV1, KlogGuestCommandPlannedV1, KlogGuestCommandSpawnedV1,
    KlogHelloWorldProcessObservedV1, KlogNetworkSocketLossV1, KlogNetworkTransportAuthority,
    KlogPresentableSurfaceProcessEdge, KlogPresentableSurfaceSchedulerDecision, KlogProducerKind,
    KlogRingSnapshotBoundary, KlogShellCommandEdge, KlogTraceLoss, KlogWaylandEdge,
    KlogWaylandWindowReady, ReasonCode, event_class_of, overflow_policy_of, schema_event,
};
use abi::mapping_lease::{MappingLeaseBoundV1, MappingLeaseInvalidatedV1};
use abi::net::{
    NetworkBackpressureReportV1, NetworkReplayCursorV1, NetworkSocketReceiptV1,
    NetworkSocketRequestConsumedV1, NetworkWaitsetReadinessV1,
};
use abi::proof::{Correlation128, Digest256, TraceId128};
use core::mem;
use core::slice;
use core::sync::atomic::{Ordering, fence};
use sha2::{Digest, Sha256};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KlogEmitError {
    BufferTooSmall,
    PayloadTooLarge,
    RingFull,
}

pub const KLOG2_MAX_FROZEN_CHUNK_SLOTS: usize = 8;

#[repr(align(64))]
pub struct KlogAlignedBuffer<const N: usize> {
    bytes: [u8; N],
}

impl<const N: usize> KlogAlignedBuffer<N> {
    pub const fn zeroed() -> Self {
        Self { bytes: [0; N] }
    }

    #[inline(always)]
    pub fn as_mut_slice(&mut self) -> &mut [u8] {
        &mut self.bytes
    }

    #[inline(always)]
    pub fn as_slice(&self) -> &[u8] {
        &self.bytes
    }
}

mod sealed {
    pub trait Sealed {}
}

pub trait KlogPod: sealed::Sealed {
    const BYTE_LEN: usize;
    const PAYLOAD_VERSION: u8 = 1;

    fn encode_le(&self, out: &mut [u8]);
}

pub trait KlogClock: Sync {
    fn counter(&self) -> u64;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KlogEventHeaderFormat {
    V1,
    V2,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KlogConsumerAck {
    pub chunk_seq: u64,
    pub committed_offset: u32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KlogArtifactAckError {
    StreamInvalidated,
    StreamIdMismatch,
    ProducerIdMismatch,
    ChunkNotFound,
    CommittedOffsetMismatch,
    DigestMismatch,
    CursorRejected,
    HostCommitSeqReplay,
}

impl KlogArtifactAckError {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::StreamInvalidated => "stream_invalidated",
            Self::StreamIdMismatch => "stream_id_mismatch",
            Self::ProducerIdMismatch => "producer_id_mismatch",
            Self::ChunkNotFound => "chunk_not_found",
            Self::CommittedOffsetMismatch => "committed_offset_mismatch",
            Self::DigestMismatch => "digest_mismatch",
            Self::CursorRejected => "ack_cursor_rejected",
            Self::HostCommitSeqReplay => "host_commit_seq_replay",
        }
    }
}

#[repr(u16)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum KlogArtifactStreamInvalidationReason {
    #[default]
    None = 0,
    HostCommitSeqReplay = 1,
    FrozenSlotBackpressure = 2,
    GuestCommandInvalidated = 3,
    MappingLeaseProjectionLost = 4,
    ProofDataLoss = 5,
}

impl KlogArtifactStreamInvalidationReason {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::HostCommitSeqReplay => "host_commit_seq_replay",
            Self::FrozenSlotBackpressure => "frozen_slot_backpressure",
            Self::GuestCommandInvalidated => "guest_command_invalidated",
            Self::MappingLeaseProjectionLost => "mapping_lease_projection_lost",
            Self::ProofDataLoss => "proof_data_loss",
        }
    }

    pub const fn is_invalidated(self) -> bool {
        !matches!(self, Self::None)
    }
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KlogFrozenChunkSnapshot {
    pub chunk_seq: u64,
    pub committed_offset: u32,
    pub observed_drain_offset: u32,
    pub event_count: u32,
    pub dropped_count: u32,
    pub slot_index: u8,
    pub reserved: [u8; 7],
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct KlogArtifactStreamStatus {
    pub producer_id: u32,
    pub producer_kind: u16,
    pub active_chunk_seq: u64,
    pub active_committed_offset: u32,
    pub active_event_count: u32,
    pub frozen_chunk_count: u32,
    pub dropped_proof: u64,
    pub dropped_diag: u64,
    pub dropped_perf: u64,
    pub complete: bool,
    pub invalidated: bool,
    pub invalidation_reason: KlogArtifactStreamInvalidationReason,
    pub last_host_commit_seq: u64,
}

impl KlogEventHeaderFormat {
    const fn chunk_flags(self) -> u16 {
        match self {
            Self::V1 => 0,
            Self::V2 => KLOG2_CHUNK_FLAG_EVENT_HEADER_V2,
        }
    }

    const fn header_len(self) -> usize {
        match self {
            Self::V1 => mem::size_of::<KlogEventHeader>(),
            Self::V2 => mem::size_of::<KlogEventHeaderV2>(),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct FrozenChunkSlotState {
    occupied: bool,
    chunk_seq: u64,
    committed_offset: usize,
    observed_drain_offset: usize,
    event_count: u32,
    dropped_count: u32,
}

impl FrozenChunkSlotState {
    const EMPTY: Self = Self {
        occupied: false,
        chunk_seq: 0,
        committed_offset: 0,
        observed_drain_offset: 0,
        event_count: 0,
        dropped_count: 0,
    };
}

struct KlogInitConfig<'a> {
    producer_id: u32,
    producer_kind: KlogProducerKind,
    base_counter: u64,
    event_header_format: KlogEventHeaderFormat,
    counter_provider: Option<&'a dyn KlogClock>,
}

struct KlogFrozenStorage<'a> {
    slab: Option<&'a mut [u8]>,
    slot_len: usize,
}

impl<'a> KlogFrozenStorage<'a> {
    const fn none() -> Self {
        Self {
            slab: None,
            slot_len: 0,
        }
    }

    fn new(slab: &'a mut [u8], slot_len: usize) -> Self {
        Self {
            slab: Some(slab),
            slot_len,
        }
    }
}

#[derive(Clone, Copy)]
struct KlogEmitMetadata {
    event_id: u32,
    meta: u32,
    actor_id: u32,
    entity_id: u32,
    correlation_id: Correlation128,
    aux: u64,
}

pub struct KlogRawEventInput {
    pub event_id: u32,
    pub meta: u32,
    pub actor_id: u32,
    pub entity_id: u32,
    pub correlation_id: u64,
    pub aux: u64,
    pub payload_ptr: *const u8,
    pub payload_len: u16,
}

#[repr(C, align(64))]
pub struct KlogRing<'a> {
    producer_id: u32,
    producer_kind: KlogProducerKind,
    base_counter: u64,
    chunk_seq: u64,
    sequence_counter: u64,
    write_offset: usize,
    committed_offset: usize,
    event_count: u32,
    dropped_count: u32,
    dropped_proof: u64,
    dropped_diag: u64,
    dropped_perf: u64,
    consumer_chunk_seq: u64,
    consumer_offset: usize,
    event_header_format: KlogEventHeaderFormat,
    counter_provider: Option<&'a dyn KlogClock>,
    frozen_slab: Option<&'a mut [u8]>,
    frozen_slot_len: usize,
    frozen_slot_count: usize,
    frozen_slots: [FrozenChunkSlotState; KLOG2_MAX_FROZEN_CHUNK_SLOTS],
    artifact_last_host_commit_seq: Option<u64>,
    artifact_last_ack_chunk_seq: Option<u64>,
    artifact_last_ack_committed_offset: u32,
    artifact_invalidation_reason: KlogArtifactStreamInvalidationReason,
    buffer: &'a mut [u8],
}

impl<'a> KlogRing<'a> {
    pub fn init(
        buffer: &'a mut [u8],
        producer_id: u32,
        producer_kind: KlogProducerKind,
        base_counter: u64,
    ) -> Result<Self, KlogEmitError> {
        Self::init_with_header_format(
            buffer,
            producer_id,
            producer_kind,
            base_counter,
            KlogEventHeaderFormat::V1,
            None,
        )
    }

    pub fn init_v2(
        buffer: &'a mut [u8],
        producer_id: u32,
        producer_kind: KlogProducerKind,
        base_counter: u64,
    ) -> Result<Self, KlogEmitError> {
        Self::init_with_header_format(
            buffer,
            producer_id,
            producer_kind,
            base_counter,
            KlogEventHeaderFormat::V2,
            None,
        )
    }

    pub fn init_v2_with_clock(
        buffer: &'a mut [u8],
        producer_id: u32,
        producer_kind: KlogProducerKind,
        counter_provider: &'a dyn KlogClock,
    ) -> Result<Self, KlogEmitError> {
        Self::init_with_header_format(
            buffer,
            producer_id,
            producer_kind,
            counter_provider.counter(),
            KlogEventHeaderFormat::V2,
            Some(counter_provider),
        )
    }

    pub fn init_v2_with_frozen_chunks(
        buffer: &'a mut [u8],
        frozen_slab: &'a mut [u8],
        frozen_slot_len: usize,
        producer_id: u32,
        producer_kind: KlogProducerKind,
        base_counter: u64,
    ) -> Result<Self, KlogEmitError> {
        Self::init_with_header_format_and_frozen(
            buffer,
            KlogInitConfig {
                producer_id,
                producer_kind,
                base_counter,
                event_header_format: KlogEventHeaderFormat::V2,
                counter_provider: None,
            },
            KlogFrozenStorage::new(frozen_slab, frozen_slot_len),
        )
    }

    pub fn init_v2_with_frozen_chunks_and_clock(
        buffer: &'a mut [u8],
        frozen_slab: &'a mut [u8],
        frozen_slot_len: usize,
        producer_id: u32,
        producer_kind: KlogProducerKind,
        counter_provider: &'a dyn KlogClock,
    ) -> Result<Self, KlogEmitError> {
        Self::init_with_header_format_and_frozen(
            buffer,
            KlogInitConfig {
                producer_id,
                producer_kind,
                base_counter: counter_provider.counter(),
                event_header_format: KlogEventHeaderFormat::V2,
                counter_provider: Some(counter_provider),
            },
            KlogFrozenStorage::new(frozen_slab, frozen_slot_len),
        )
    }

    fn init_with_header_format(
        buffer: &'a mut [u8],
        producer_id: u32,
        producer_kind: KlogProducerKind,
        base_counter: u64,
        event_header_format: KlogEventHeaderFormat,
        counter_provider: Option<&'a dyn KlogClock>,
    ) -> Result<Self, KlogEmitError> {
        Self::init_with_header_format_and_frozen(
            buffer,
            KlogInitConfig {
                producer_id,
                producer_kind,
                base_counter,
                event_header_format,
                counter_provider,
            },
            KlogFrozenStorage::none(),
        )
    }

    fn init_with_header_format_and_frozen(
        buffer: &'a mut [u8],
        config: KlogInitConfig<'a>,
        frozen: KlogFrozenStorage<'a>,
    ) -> Result<Self, KlogEmitError> {
        if buffer.len() < mem::size_of::<KlogChunkHeader>() {
            return Err(KlogEmitError::BufferTooSmall);
        }
        let frozen_slot_count =
            frozen_slot_count(frozen.slab.as_ref().map(|slab| slab.len()), frozen.slot_len)?;

        let mut ring = Self {
            producer_id: config.producer_id,
            producer_kind: config.producer_kind,
            base_counter: config.base_counter,
            chunk_seq: 0,
            sequence_counter: 0,
            write_offset: mem::size_of::<KlogChunkHeader>(),
            committed_offset: mem::size_of::<KlogChunkHeader>(),
            event_count: 0,
            dropped_count: 0,
            dropped_proof: 0,
            dropped_diag: 0,
            dropped_perf: 0,
            consumer_chunk_seq: 0,
            consumer_offset: mem::size_of::<KlogChunkHeader>(),
            event_header_format: config.event_header_format,
            counter_provider: config.counter_provider,
            frozen_slab: frozen.slab,
            frozen_slot_len: frozen.slot_len,
            frozen_slot_count,
            frozen_slots: [FrozenChunkSlotState::EMPTY; KLOG2_MAX_FROZEN_CHUNK_SLOTS],
            artifact_last_host_commit_seq: None,
            artifact_last_ack_chunk_seq: None,
            artifact_last_ack_committed_offset: 0,
            artifact_invalidation_reason: KlogArtifactStreamInvalidationReason::None,
            buffer,
        };
        ring.write_chunk_header();
        Ok(ring)
    }

    #[inline(always)]
    pub fn emit_pod<T: KlogPod>(
        &mut self,
        event_id: u32,
        actor_id: u32,
        entity_id: u32,
        correlation_id: u64,
        aux: u64,
        payload: &T,
    ) -> Result<(), KlogEmitError> {
        let payload_len = T::BYTE_LEN;
        if payload_len > u16::MAX as usize {
            self.record_drop(event_id);
            return Err(KlogEmitError::PayloadTooLarge);
        }
        self.emit_encoded_pod(
            KlogEmitMetadata {
                event_id,
                meta: 0,
                actor_id,
                entity_id,
                correlation_id: Correlation128::from_u128(correlation_id as u128),
                aux,
            },
            payload,
        )
    }

    #[inline(always)]
    pub fn emit_pod_v2<T: KlogPod>(
        &mut self,
        event_id: u32,
        actor_id: u32,
        entity_id: u32,
        correlation_id: Correlation128,
        aux: u64,
        payload: &T,
    ) -> Result<(), KlogEmitError> {
        let payload_len = T::BYTE_LEN;
        if payload_len > u16::MAX as usize {
            self.record_drop(event_id);
            return Err(KlogEmitError::PayloadTooLarge);
        }
        self.emit_encoded_pod(
            KlogEmitMetadata {
                event_id,
                meta: 0,
                actor_id,
                entity_id,
                correlation_id,
                aux,
            },
            payload,
        )
    }

    /// # Safety
    ///
    /// `payload_ptr` must be valid for `payload_len` bytes when `payload_len`
    /// is non-zero, and the pointed-to bytes must remain stable for the
    /// duration of this call.
    #[inline(always)]
    pub unsafe fn emit_raw(&mut self, input: KlogRawEventInput) -> Result<(), KlogEmitError> {
        unsafe {
            let KlogRawEventInput {
                event_id,
                meta,
                actor_id,
                entity_id,
                correlation_id,
                aux,
                payload_ptr,
                payload_len,
            } = input;
            let payload = if payload_len == 0 {
                &[]
            } else {
                slice::from_raw_parts(payload_ptr, payload_len as usize)
            };
            self.emit_raw_bytes(
                KlogEmitMetadata {
                    event_id,
                    meta,
                    actor_id,
                    entity_id,
                    correlation_id: Correlation128::from_u128(correlation_id as u128),
                    aux,
                },
                payload,
                true,
            )
        }
    }

    #[inline(always)]
    pub fn committed_bytes(&self) -> &[u8] {
        &self.buffer[..self.committed_offset]
    }

    #[inline(always)]
    pub fn chunk_seq(&self) -> u64 {
        self.chunk_seq
    }

    #[inline(always)]
    pub fn event_header_format(&self) -> KlogEventHeaderFormat {
        self.event_header_format
    }

    pub fn ack_consumer_cursor(&mut self, ack: KlogConsumerAck) -> bool {
        let ack_offset = ack.committed_offset as usize;
        if ack.chunk_seq == self.chunk_seq {
            self.consumer_chunk_seq = ack.chunk_seq;
            self.consumer_offset = ack_offset.min(self.committed_offset);
            return true;
        }

        for slot in self.frozen_slots[..self.frozen_slot_count].iter_mut() {
            if !slot.occupied || slot.chunk_seq != ack.chunk_seq {
                continue;
            }
            let observed = ack_offset.min(slot.committed_offset);
            if observed > slot.observed_drain_offset {
                slot.observed_drain_offset = observed;
            }
            if slot.observed_drain_offset >= slot.committed_offset {
                *slot = FrozenChunkSlotState::EMPTY;
            }
            return true;
        }
        false
    }

    pub fn freeze_current_chunk_for_artifact_snapshot(
        &mut self,
    ) -> Option<KlogFrozenChunkSnapshot> {
        let old_chunk_seq = self.chunk_seq;
        let old_committed_offset = self.committed_offset;
        let header_len = mem::size_of::<KlogChunkHeader>();
        if old_committed_offset <= header_len {
            return None;
        }
        let observed_drain_offset = if self.consumer_chunk_seq == old_chunk_seq {
            self.consumer_offset.min(old_committed_offset)
        } else {
            header_len
        };
        if old_committed_offset.saturating_sub(observed_drain_offset) == 0 {
            return None;
        }
        if self.frozen_slab.is_none()
            || old_committed_offset > self.frozen_slot_len
            || self.first_free_frozen_slot().is_none()
        {
            return None;
        }
        self.rotate_chunk();
        for slot_index in 0..self.frozen_slot_count {
            let snapshot = self.frozen_chunk_snapshot(slot_index)?;
            if snapshot.chunk_seq == old_chunk_seq {
                return Some(snapshot);
            }
        }
        None
    }

    pub fn artifact_snapshot_freeze_blocked_by_backpressure(&self) -> bool {
        let header_len = mem::size_of::<KlogChunkHeader>();
        if self.committed_offset <= header_len
            || self.frozen_slab.is_none()
            || self.committed_offset > self.frozen_slot_len
        {
            return false;
        }
        let observed_drain_offset = if self.consumer_chunk_seq == self.chunk_seq {
            self.consumer_offset.min(self.committed_offset)
        } else {
            header_len
        };
        self.committed_offset.saturating_sub(observed_drain_offset) != 0
            && self.first_free_frozen_slot().is_none()
    }

    /// Whether a snapshot of the active chunk can be frozen and published
    /// now. Bytes an artifact replay emits while this is false cannot be
    /// published: repeating the replay only fills the active chunk, and once
    /// it fills with every frozen slot still held for the host, rotation
    /// overwrites proof the host never received (`ProofDataLoss`).
    pub fn artifact_snapshot_ready(&self, stream_completed: bool) -> bool {
        !stream_completed
            && !self.artifact_stream_status().invalidated
            && !self.artifact_snapshot_freeze_blocked_by_backpressure()
            && self.frozen_chunk_count() < KLOG2_MAX_FROZEN_CHUNK_SLOTS
    }

    pub fn invalidate_artifact_stream(&mut self, reason: KlogArtifactStreamInvalidationReason) {
        if reason.is_invalidated() && !self.artifact_invalidation_reason.is_invalidated() {
            self.artifact_invalidation_reason = reason;
        }
    }

    pub fn invalidate_artifact_stream_with_event_if_space(
        &mut self,
        stream_id: TraceId128,
        actor_id: u32,
        producer_id: u32,
        reason: KlogArtifactStreamInvalidationReason,
    ) -> bool {
        self.invalidate_artifact_stream(reason);
        let header_len = self.event_header_len();
        let payload_len = <ArtifactAckV1 as KlogPod>::BYTE_LEN;
        let total = align_up(header_len.saturating_add(payload_len), 8);
        let Some(next_offset) = self.write_offset.checked_add(total) else {
            return false;
        };
        if next_offset > self.buffer.len() {
            return false;
        }
        let ack = ArtifactAckV1 {
            stream_id,
            producer_id,
            chunk_seq: self.chunk_seq,
            committed_offset: self.committed_offset.min(u32::MAX as usize) as u32,
            payload_digest: Digest256::zero(),
            host_commit_seq: 0,
        };
        self.emit_pod(
            abi::klog2::KlogEventId::ArtifactStreamInvalidated as u32,
            actor_id,
            producer_id,
            self.chunk_seq,
            ReasonCode::TraceLossProofCritical as u64,
            &ack,
        )
        .is_ok()
    }

    pub fn artifact_chunk_digest_for_seq(&self, chunk_seq: u64) -> Option<([u8; 32], u32)> {
        if chunk_seq == self.chunk_seq {
            let bytes = self.committed_bytes();
            return Some((
                artifact_chunk_payload_digest(bytes),
                bytes.len().min(u32::MAX as usize) as u32,
            ));
        }

        for slot_index in 0..self.frozen_slot_count {
            let Some(snapshot) = self.frozen_chunk_snapshot(slot_index) else {
                continue;
            };
            if snapshot.chunk_seq != chunk_seq {
                continue;
            }
            return self.frozen_chunk_bytes(slot_index).map(|bytes| {
                (
                    artifact_chunk_payload_digest(bytes),
                    snapshot.committed_offset,
                )
            });
        }
        None
    }

    pub fn artifact_stream_status(&self) -> KlogArtifactStreamStatus {
        let frozen_chunk_count = self.frozen_chunk_count().min(u32::MAX as usize) as u32;
        let invalidated = self.artifact_invalidation_reason.is_invalidated();
        let host_ack_accepted = self.artifact_last_host_commit_seq.is_some();
        let active_committed_data_acknowledged = self.active_committed_data_acknowledged();
        KlogArtifactStreamStatus {
            producer_id: self.producer_id,
            producer_kind: self.producer_kind as u16,
            active_chunk_seq: self.chunk_seq,
            active_committed_offset: self.committed_offset.min(u32::MAX as usize) as u32,
            active_event_count: self.event_count,
            frozen_chunk_count,
            dropped_proof: self.dropped_proof,
            dropped_diag: self.dropped_diag,
            dropped_perf: self.dropped_perf,
            complete: host_ack_accepted
                && frozen_chunk_count == 0
                && active_committed_data_acknowledged
                && !invalidated,
            invalidated,
            invalidation_reason: self.artifact_invalidation_reason,
            last_host_commit_seq: self.artifact_last_host_commit_seq.unwrap_or(0),
        }
    }

    fn active_committed_data_acknowledged(&self) -> bool {
        if self.committed_offset <= mem::size_of::<KlogChunkHeader>() {
            return true;
        }
        let active_committed_offset = self.committed_offset.min(u32::MAX as usize) as u32;
        self.artifact_last_ack_chunk_seq == Some(self.chunk_seq)
            && self.artifact_last_ack_committed_offset >= active_committed_offset
    }

    pub fn artifact_publish_frame(
        &self,
        stream_id: TraceId128,
        producer_id: u32,
        chunk_seq: u64,
    ) -> Option<ArtifactChunkFrameV1> {
        if chunk_seq == self.chunk_seq {
            let bytes = self.committed_bytes();
            let digest = artifact_chunk_payload_digest(bytes);
            return Some(ArtifactChunkFrameV1 {
                stream_id,
                producer_id,
                chunk_seq,
                offset: 0,
                len: self.committed_offset.min(u32::MAX as usize) as u32,
                total_len: self.committed_offset.min(u32::MAX as usize) as u32,
                flags: 0,
                event_seq_first: 0,
                event_seq_last: self.event_count as u64,
                payload_digest: Digest256::from_bytes(digest),
            });
        }

        for slot_index in 0..self.frozen_slot_count {
            let Some(snapshot) = self.frozen_chunk_snapshot(slot_index) else {
                continue;
            };
            if snapshot.chunk_seq != chunk_seq {
                continue;
            }
            let Some(bytes) = self.frozen_chunk_bytes(slot_index) else {
                continue;
            };
            let digest = artifact_chunk_payload_digest(bytes);
            return Some(ArtifactChunkFrameV1 {
                stream_id,
                producer_id,
                chunk_seq,
                offset: 0,
                len: snapshot.committed_offset,
                total_len: snapshot.committed_offset,
                flags: 0,
                event_seq_first: 0,
                event_seq_last: snapshot.event_count as u64,
                payload_digest: Digest256::from_bytes(digest),
            });
        }
        None
    }

    /// Validate against the retained frozen chunk without releasing it or
    /// advancing status/cursors. A peer handoff may finish before acceptance.
    pub fn artifact_validate_host_ack(
        &self,
        ack: ArtifactAckV1,
        expected_stream_id: TraceId128,
        expected_producer_id: u32,
    ) -> Result<(), KlogArtifactAckError> {
        if self.artifact_invalidation_reason.is_invalidated() {
            return Err(KlogArtifactAckError::StreamInvalidated);
        }
        if ack.stream_id != expected_stream_id {
            return Err(KlogArtifactAckError::StreamIdMismatch);
        }
        if ack.producer_id != expected_producer_id {
            return Err(KlogArtifactAckError::ProducerIdMismatch);
        }
        if self
            .artifact_last_host_commit_seq
            .is_some_and(|last| ack.host_commit_seq <= last)
        {
            return Err(KlogArtifactAckError::HostCommitSeqReplay);
        }
        let Some((payload_digest, committed_offset)) =
            self.artifact_chunk_digest_for_seq(ack.chunk_seq)
        else {
            return Err(KlogArtifactAckError::ChunkNotFound);
        };
        if ack.committed_offset != committed_offset {
            return Err(KlogArtifactAckError::CommittedOffsetMismatch);
        }
        if ack.payload_digest.0 != payload_digest {
            return Err(KlogArtifactAckError::DigestMismatch);
        }
        Ok(())
    }

    pub fn artifact_accept_host_ack(
        &mut self,
        ack: ArtifactAckV1,
        expected_stream_id: TraceId128,
        expected_producer_id: u32,
    ) -> Result<(), KlogArtifactAckError> {
        if let Err(error) =
            self.artifact_validate_host_ack(ack, expected_stream_id, expected_producer_id)
        {
            if matches!(error, KlogArtifactAckError::HostCommitSeqReplay) {
                self.artifact_invalidation_reason =
                    KlogArtifactStreamInvalidationReason::HostCommitSeqReplay;
            }
            return Err(error);
        }
        self.ack_consumer_cursor(KlogConsumerAck {
            chunk_seq: ack.chunk_seq,
            committed_offset: ack.committed_offset,
        })
        .then_some(())
        .ok_or(KlogArtifactAckError::CursorRejected)?;
        self.artifact_last_host_commit_seq = Some(ack.host_commit_seq);
        self.artifact_last_ack_chunk_seq = Some(ack.chunk_seq);
        self.artifact_last_ack_committed_offset = ack.committed_offset;
        Ok(())
    }

    pub fn frozen_chunk_count(&self) -> usize {
        self.frozen_slots[..self.frozen_slot_count]
            .iter()
            .filter(|slot| slot.occupied)
            .count()
    }

    /// Returns whether one encoded POD event fits in the current chunk without
    /// rotating it into frozen storage. Callers that reserve frozen slots for
    /// a later proof transition can defer retained non-critical evidence while
    /// still allowing that transition to consume its reserved slot.
    pub fn can_emit_pod_without_chunk_rotation<T: KlogPod>(&self) -> bool {
        let total = align_up(self.event_header_len().saturating_add(T::BYTE_LEN), 8);
        self.write_offset
            .checked_add(total)
            .is_some_and(|next| next <= self.buffer.len())
    }

    pub fn frozen_chunk_snapshot(&self, slot_index: usize) -> Option<KlogFrozenChunkSnapshot> {
        let slot = self.frozen_slots.get(slot_index)?;
        if slot_index >= self.frozen_slot_count || !slot.occupied {
            return None;
        }
        Some(KlogFrozenChunkSnapshot {
            chunk_seq: slot.chunk_seq,
            committed_offset: slot.committed_offset.min(u32::MAX as usize) as u32,
            observed_drain_offset: slot.observed_drain_offset.min(u32::MAX as usize) as u32,
            event_count: slot.event_count,
            dropped_count: slot.dropped_count,
            slot_index: slot_index.min(u8::MAX as usize) as u8,
            reserved: [0; 7],
        })
    }

    pub fn frozen_chunk_bytes(&self, slot_index: usize) -> Option<&[u8]> {
        if slot_index >= self.frozen_slot_count {
            return None;
        }
        let slot = self.frozen_slots.get(slot_index)?;
        if !slot.occupied {
            return None;
        }
        let slab = self.frozen_slab.as_deref()?;
        let start = slot_index.checked_mul(self.frozen_slot_len)?;
        let end = start.checked_add(slot.committed_offset)?;
        if end > slab.len() {
            return None;
        }
        Some(&slab[start..end])
    }

    #[inline(always)]
    pub fn dropped_proof(&self) -> u64 {
        self.dropped_proof
    }

    #[inline(always)]
    pub fn dropped_diag(&self) -> u64 {
        self.dropped_diag
    }

    #[inline(always)]
    pub fn dropped_perf(&self) -> u64 {
        self.dropped_perf
    }

    fn emit_encoded_pod<T: KlogPod>(
        &mut self,
        meta: KlogEmitMetadata,
        payload: &T,
    ) -> Result<(), KlogEmitError> {
        let header_len = self.event_header_len();
        let payload_len = T::BYTE_LEN;
        let total = align_up(header_len.saturating_add(payload_len), 8);
        let offset = match self.reserve(total) {
            Some(offset) => offset,
            None => {
                self.record_drop(meta.event_id);
                return Err(KlogEmitError::RingFull);
            }
        };

        let event_seq = self.next_counter_delta();
        let monotonic_counter_delta = self.monotonic_counter_delta();
        write_event_header(
            &mut self.buffer[offset..offset + header_len],
            EventHeaderFields {
                event_id: meta.event_id,
                meta: meta.meta,
                event_seq,
                monotonic_counter_delta,
                actor_id: meta.actor_id,
                entity_id: meta.entity_id,
                correlation_id: meta.correlation_id,
                payload_len: payload_len as u16,
                payload_version: T::PAYLOAD_VERSION,
                event_class: event_class_of(meta.event_id) as u8,
                aux: meta.aux,
            },
            self.event_header_format,
        );
        payload.encode_le(&mut self.buffer[offset + header_len..offset + header_len + payload_len]);
        zero_padding(&mut self.buffer[offset + header_len + payload_len..offset + total]);
        self.commit(offset + total);
        Ok(())
    }

    fn emit_raw_bytes(
        &mut self,
        meta: KlogEmitMetadata,
        payload: &[u8],
        record_on_full: bool,
    ) -> Result<(), KlogEmitError> {
        if payload.len() > u16::MAX as usize {
            if record_on_full {
                self.record_drop(meta.event_id);
            }
            return Err(KlogEmitError::PayloadTooLarge);
        }
        let header_len = self.event_header_len();
        let total = align_up(header_len.saturating_add(payload.len()), 8);
        let offset = match self.reserve(total) {
            Some(offset) => offset,
            None => {
                if record_on_full {
                    self.record_drop(meta.event_id);
                }
                return Err(KlogEmitError::RingFull);
            }
        };

        let event_seq = self.next_counter_delta();
        let monotonic_counter_delta = self.monotonic_counter_delta();
        write_event_header(
            &mut self.buffer[offset..offset + header_len],
            EventHeaderFields {
                event_id: meta.event_id,
                meta: meta.meta,
                event_seq,
                monotonic_counter_delta,
                actor_id: meta.actor_id,
                entity_id: meta.entity_id,
                correlation_id: meta.correlation_id,
                payload_len: payload.len() as u16,
                payload_version: 1,
                event_class: event_class_of(meta.event_id) as u8,
                aux: meta.aux,
            },
            self.event_header_format,
        );
        if !payload.is_empty() {
            self.buffer[offset + header_len..offset + header_len + payload.len()]
                .copy_from_slice(payload);
        }
        zero_padding(&mut self.buffer[offset + header_len + payload.len()..offset + total]);
        self.commit(offset + total);
        Ok(())
    }

    #[inline(always)]
    fn next_counter_delta(&mut self) -> u64 {
        self.sequence_counter = self.sequence_counter.saturating_add(1);
        self.sequence_counter
    }

    #[inline(always)]
    fn monotonic_counter_delta(&self) -> u64 {
        self.counter_provider
            .map(|clock| clock.counter().saturating_sub(self.base_counter))
            .unwrap_or(0)
    }

    #[inline(always)]
    fn reserve(&mut self, len: usize) -> Option<usize> {
        if len
            > self
                .buffer
                .len()
                .saturating_sub(mem::size_of::<KlogChunkHeader>())
        {
            return None;
        }
        let mut next = self.write_offset.checked_add(len)?;
        if next > self.buffer.len() {
            self.rotate_chunk();
            next = self.write_offset.checked_add(len)?;
        }
        if next > self.buffer.len() {
            return None;
        }
        let offset = self.write_offset;
        self.write_offset = next;
        Some(offset)
    }

    #[inline(always)]
    fn event_header_len(&self) -> usize {
        self.event_header_format.header_len()
    }

    #[inline(always)]
    fn rotate_chunk(&mut self) {
        let old_chunk_seq = self.chunk_seq;
        let old_committed_offset = self.committed_offset;
        let observed_drain_offset = if self.consumer_chunk_seq == old_chunk_seq {
            self.consumer_offset.min(old_committed_offset)
        } else {
            mem::size_of::<KlogChunkHeader>()
        };
        let undrained_bytes = old_committed_offset.saturating_sub(observed_drain_offset);
        let frozen = undrained_bytes > 0
            && self.try_freeze_current_chunk(
                old_chunk_seq,
                old_committed_offset,
                observed_drain_offset,
                self.event_count,
                self.dropped_count,
            );
        let lost_bytes = if frozen { 0 } else { undrained_bytes };
        let lost_event_count_estimate = if lost_bytes == 0 { 0 } else { self.event_count };
        if lost_event_count_estimate != 0 {
            self.dropped_count = self.dropped_count.saturating_add(lost_event_count_estimate);
            self.dropped_proof = self
                .dropped_proof
                .saturating_add(lost_event_count_estimate as u64);
            // ACKs of surviving chunks cannot recover overwritten proof.
            // Persist this before attempting the bounded loss event append.
            self.invalidate_artifact_stream(KlogArtifactStreamInvalidationReason::ProofDataLoss);
        }
        self.chunk_seq = self.chunk_seq.saturating_add(1);
        self.write_offset = mem::size_of::<KlogChunkHeader>();
        self.committed_offset = mem::size_of::<KlogChunkHeader>();
        self.event_count = 0;
        self.consumer_chunk_seq = self.chunk_seq;
        self.consumer_offset = mem::size_of::<KlogChunkHeader>();
        self.write_chunk_header();
        if lost_bytes > 0 {
            self.emit_rotation_boundary(
                old_chunk_seq,
                old_committed_offset,
                observed_drain_offset,
                lost_bytes,
                lost_event_count_estimate,
            );
        }
    }

    fn try_freeze_current_chunk(
        &mut self,
        old_chunk_seq: u64,
        old_committed_offset: usize,
        observed_drain_offset: usize,
        event_count: u32,
        dropped_count: u32,
    ) -> bool {
        if old_committed_offset > self.frozen_slot_len {
            return false;
        }
        let Some(slot_index) = self.first_free_frozen_slot() else {
            return false;
        };
        let Some(slab) = self.frozen_slab.as_deref_mut() else {
            return false;
        };
        let Some(start) = slot_index.checked_mul(self.frozen_slot_len) else {
            return false;
        };
        let Some(end) = start.checked_add(old_committed_offset) else {
            return false;
        };
        let Some(slot_end) = start.checked_add(self.frozen_slot_len) else {
            return false;
        };
        if slot_end > slab.len() || end > slot_end {
            return false;
        }
        slab[start..end].copy_from_slice(&self.buffer[..old_committed_offset]);
        zero_padding(&mut slab[end..slot_end]);
        self.frozen_slots[slot_index] = FrozenChunkSlotState {
            occupied: true,
            chunk_seq: old_chunk_seq,
            committed_offset: old_committed_offset,
            observed_drain_offset,
            event_count,
            dropped_count,
        };
        true
    }

    fn first_free_frozen_slot(&self) -> Option<usize> {
        self.frozen_slots[..self.frozen_slot_count]
            .iter()
            .position(|slot| !slot.occupied)
    }

    #[inline(always)]
    fn commit(&mut self, new_offset: usize) {
        self.committed_offset = new_offset;
        self.event_count = self.event_count.saturating_add(1);
        fence(Ordering::Release);
        self.write_chunk_header();
    }

    #[inline(always)]
    fn record_drop(&mut self, event_id: u32) {
        self.dropped_count = self.dropped_count.saturating_add(1);
        match event_class_of(event_id) {
            EventClass::Proof | EventClass::Emergency => {
                self.dropped_proof = self.dropped_proof.saturating_add(1);
                self.invalidate_artifact_stream(
                    KlogArtifactStreamInvalidationReason::ProofDataLoss,
                );
                self.try_emit_trace_loss(event_id);
            }
            EventClass::Diagnostic => {
                self.dropped_diag = self.dropped_diag.saturating_add(1);
            }
            EventClass::Perf => {
                self.dropped_perf = self.dropped_perf.saturating_add(1);
            }
        }
        self.write_chunk_header();
    }

    fn try_emit_trace_loss(&mut self, dropped_event_id: u32) {
        let payload = KlogTraceLoss {
            dropped_event_id,
            dropped_class: event_class_of(dropped_event_id) as u8,
            overflow_policy: overflow_policy_of(dropped_event_id) as u8,
            reserved: 0,
            dropped_count: self.dropped_count,
            reason_code: ReasonCode::TraceLossProofCritical as u32,
        };
        let mut encoded = [0u8; <KlogTraceLoss as KlogPod>::BYTE_LEN];
        payload.encode_le(&mut encoded);
        let _ = self.emit_raw_bytes(
            KlogEmitMetadata {
                event_id: abi::klog2::KlogEventId::TraceLoss as u32,
                meta: 0,
                actor_id: ActorId::TraceOS as u32,
                entity_id: 0,
                correlation_id: Correlation128::zero(),
                aux: ReasonCode::TraceLossProofCritical as u64,
            },
            &encoded,
            false,
        );
    }

    fn emit_rotation_boundary(
        &mut self,
        old_chunk_seq: u64,
        old_committed_offset: usize,
        observed_drain_offset: usize,
        lost_bytes: usize,
        lost_event_count_estimate: u32,
    ) {
        let header_len = self.event_header_len();
        let payload_len = <KlogRingSnapshotBoundary as KlogPod>::BYTE_LEN;
        let total = align_up(header_len.saturating_add(payload_len), 8);
        let Some(next_offset) = self.write_offset.checked_add(total) else {
            self.write_chunk_header();
            return;
        };
        if next_offset > self.buffer.len() {
            self.write_chunk_header();
            return;
        }

        let payload = KlogRingSnapshotBoundary {
            old_chunk_seq,
            new_chunk_seq: self.chunk_seq,
            old_committed_offset: old_committed_offset.min(u32::MAX as usize) as u32,
            observed_drain_offset: observed_drain_offset.min(u32::MAX as usize) as u32,
            lost_bytes: lost_bytes.min(u32::MAX as usize) as u32,
            lost_event_count_estimate,
            reason_code: ReasonCode::ChunkRotationLoss as u32,
            reserved: 0,
        };
        let offset = self.write_offset;
        let event_seq = self.next_counter_delta();
        let monotonic_counter_delta = self.monotonic_counter_delta();
        write_event_header(
            &mut self.buffer[offset..offset + header_len],
            EventHeaderFields {
                event_id: abi::klog2::KlogEventId::RingSnapshotBoundary as u32,
                meta: 0,
                event_seq,
                monotonic_counter_delta,
                actor_id: ActorId::TraceOS as u32,
                entity_id: 0,
                correlation_id: Correlation128::from_u128(self.chunk_seq as u128),
                payload_len: payload_len as u16,
                payload_version: 1,
                event_class: EventClass::Proof as u8,
                aux: ReasonCode::ChunkRotationLoss as u64,
            },
            self.event_header_format,
        );
        payload.encode_le(&mut self.buffer[offset + header_len..offset + header_len + payload_len]);
        zero_padding(&mut self.buffer[offset + header_len + payload_len..offset + total]);
        self.write_offset = next_offset;
        self.commit(next_offset);
    }

    fn write_chunk_header(&mut self) {
        write_chunk_header(
            &mut self.buffer[..mem::size_of::<KlogChunkHeader>()],
            ChunkHeaderFields {
                chunk_seq: self.chunk_seq,
                producer_id: self.producer_id,
                producer_kind: self.producer_kind as u16,
                flags: self.event_header_format.chunk_flags(),
                base_counter: self.base_counter,
                write_offset: self.write_offset as u32,
                committed_offset: self.committed_offset as u32,
                event_count: self.event_count,
                dropped_count: self.dropped_count,
            },
        );
    }
}

#[inline(always)]
const fn align_up(value: usize, align: usize) -> usize {
    (value + (align - 1)) & !(align - 1)
}

#[inline(always)]
fn zero_padding(dst: &mut [u8]) {
    for byte in dst {
        *byte = 0;
    }
}

fn frozen_slot_count(
    frozen_slab_len: Option<usize>,
    frozen_slot_len: usize,
) -> Result<usize, KlogEmitError> {
    let Some(frozen_slab_len) = frozen_slab_len else {
        return Ok(0);
    };
    if frozen_slot_len < mem::size_of::<KlogChunkHeader>() {
        return Err(KlogEmitError::BufferTooSmall);
    }
    let slot_count = frozen_slab_len / frozen_slot_len;
    if slot_count == 0 {
        return Err(KlogEmitError::BufferTooSmall);
    }
    Ok(slot_count.min(KLOG2_MAX_FROZEN_CHUNK_SLOTS))
}

pub fn artifact_chunk_payload_digest(bytes: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.artifact_stream.chunk.v1\0");
    hasher.update(bytes);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest[..]);
    out
}

struct ChunkHeaderFields {
    chunk_seq: u64,
    producer_id: u32,
    producer_kind: u16,
    flags: u16,
    base_counter: u64,
    write_offset: u32,
    committed_offset: u32,
    event_count: u32,
    dropped_count: u32,
}

struct EventHeaderFields {
    event_id: u32,
    meta: u32,
    event_seq: u64,
    monotonic_counter_delta: u64,
    actor_id: u32,
    entity_id: u32,
    correlation_id: Correlation128,
    payload_len: u16,
    payload_version: u8,
    event_class: u8,
    aux: u64,
}

fn write_chunk_header(out: &mut [u8], fields: ChunkHeaderFields) {
    zero_padding(out);
    out[0..4].copy_from_slice(&KLOG2_MAGIC);
    write_u16_le(out, 4, KLOG2_VERSION);
    write_u16_le(out, 6, KlogChunkKind::Event as u16);
    write_u64_le(out, 8, fields.chunk_seq);
    write_u32_le(out, 16, fields.producer_id);
    write_u16_le(out, 20, fields.producer_kind);
    write_u16_le(out, 22, fields.flags);
    write_u64_le(out, 24, fields.base_counter);
    write_u32_le(out, 32, fields.write_offset);
    write_u32_le(out, 36, fields.committed_offset);
    write_u32_le(out, 40, fields.event_count);
    write_u32_le(out, 44, fields.dropped_count);
}

fn write_event_header(out: &mut [u8], fields: EventHeaderFields, format: KlogEventHeaderFormat) {
    match format {
        KlogEventHeaderFormat::V1 => write_event_header_v1(out, fields),
        KlogEventHeaderFormat::V2 => write_event_header_v2(out, fields),
    }
}

fn write_event_header_v1(out: &mut [u8], fields: EventHeaderFields) {
    zero_padding(out);
    write_u32_le(out, 0, schema_event(fields.event_id));
    write_u32_le(out, 4, fields.meta);
    write_u64_le(out, 8, fields.event_seq);
    write_u32_le(out, 16, fields.actor_id);
    write_u32_le(out, 20, fields.entity_id);
    write_u64_le(out, 24, fields.correlation_id.as_u128() as u64);
    write_u16_le(out, 32, fields.payload_len);
    out[34] = fields.payload_version;
    out[35] = fields.event_class;
    write_u64_le(out, 40, fields.aux);
}

fn write_event_header_v2(out: &mut [u8], fields: EventHeaderFields) {
    zero_padding(out);
    write_u32_le(out, 0, schema_event(fields.event_id));
    write_u32_le(out, 4, fields.meta);
    write_u64_le(out, 8, fields.event_seq);
    write_u64_le(out, 16, fields.monotonic_counter_delta);
    write_u32_le(out, 24, fields.actor_id);
    write_u32_le(out, 28, fields.entity_id);
    out[32..48].copy_from_slice(&fields.correlation_id.0);
    write_u16_le(out, 48, fields.payload_len);
    out[50] = fields.payload_version;
    out[51] = fields.event_class;
    write_u64_le(out, 56, fields.aux);
}

#[inline(always)]
fn write_u16_le(out: &mut [u8], offset: usize, value: u16) {
    out[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

#[inline(always)]
fn write_u32_le(out: &mut [u8], offset: usize, value: u32) {
    out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

#[inline(always)]
fn write_u64_le(out: &mut [u8], offset: usize, value: u64) {
    out[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
}

#[inline(always)]
fn write_bytes(out: &mut [u8], offset: usize, bytes: &[u8]) {
    out[offset..offset + bytes.len()].copy_from_slice(bytes);
}

impl sealed::Sealed for KlogGateVerdict {}

impl KlogPod for KlogGateVerdict {
    const BYTE_LEN: usize = mem::size_of::<KlogGateVerdict>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u32_le(out, 0, self.gate_id);
        write_u16_le(out, 4, self.verdict);
        write_u32_le(out, 8, self.blocker_code);
        write_u16_le(out, 12, self.missing_edge_count);
        write_u16_le(out, 14, self.trace_loss_count);
    }
}

impl sealed::Sealed for KlogTraceLoss {}

impl KlogPod for KlogTraceLoss {
    const BYTE_LEN: usize = mem::size_of::<KlogTraceLoss>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u32_le(out, 0, self.dropped_event_id);
        out[4] = self.dropped_class;
        out[5] = self.overflow_policy;
        write_u16_le(out, 6, self.reserved);
        write_u32_le(out, 8, self.dropped_count);
        write_u32_le(out, 12, self.reason_code);
    }
}

impl sealed::Sealed for KlogRingSnapshotBoundary {}

impl KlogPod for KlogRingSnapshotBoundary {
    const BYTE_LEN: usize = mem::size_of::<KlogRingSnapshotBoundary>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u64_le(out, 0, self.old_chunk_seq);
        write_u64_le(out, 8, self.new_chunk_seq);
        write_u32_le(out, 16, self.old_committed_offset);
        write_u32_le(out, 20, self.observed_drain_offset);
        write_u32_le(out, 24, self.lost_bytes);
        write_u32_le(out, 28, self.lost_event_count_estimate);
        write_u32_le(out, 32, self.reason_code);
        write_u32_le(out, 36, self.reserved);
    }
}

impl sealed::Sealed for KlogWaylandEdge {}

impl KlogPod for KlogWaylandEdge {
    const BYTE_LEN: usize = mem::size_of::<KlogWaylandEdge>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u32_le(out, 0, self.session_id);
        write_u32_le(out, 4, self.client_id);
        write_u32_le(out, 8, self.surface_id);
        write_u32_le(out, 12, self.object_id);
        write_u32_le(out, 16, self.serial);
        write_u16_le(out, 20, self.level);
        write_u16_le(out, 22, self.flags);
    }
}

impl sealed::Sealed for KlogPresentableSurfaceProcessEdge {}

impl KlogPod for KlogPresentableSurfaceProcessEdge {
    const BYTE_LEN: usize = mem::size_of::<KlogPresentableSurfaceProcessEdge>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u32_le(out, 0, self.session_id);
        write_u32_le(out, 4, self.client_id);
        write_u32_le(out, 8, self.tgid);
        write_u32_le(out, 12, self.tid);
        write_u32_le(out, 16, self.fd as u32);
        write_u32_le(out, 20, self.reserved);
        write_u64_le(out, 24, self.endpoint_hash_lo);
        write_u64_le(out, 32, self.resource_id);
        write_u64_le(out, 40, self.aux);
    }
}

impl sealed::Sealed for KlogPresentableSurfaceSchedulerDecision {}

impl KlogPod for KlogPresentableSurfaceSchedulerDecision {
    const BYTE_LEN: usize = mem::size_of::<KlogPresentableSurfaceSchedulerDecision>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u64_le(out, 0, self.session_id);
        write_u64_le(out, 8, self.wayland_endpoint_id);
        write_u32_le(out, 16, self.client_tag);
        write_u32_le(out, 20, self.target_pid);
        write_u32_le(out, 24, self.selected_tid);
        write_u32_le(out, 28, self.progress_target_pid);
        write_u16_le(out, 32, self.lane_state);
        write_u16_le(out, 34, self.reason);
        write_u32_le(out, 36, self.flags);
    }
}

impl sealed::Sealed for KlogWaylandWindowReady {}

impl KlogPod for KlogWaylandWindowReady {
    const BYTE_LEN: usize = mem::size_of::<KlogWaylandWindowReady>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u32_le(out, 0, self.session_id);
        write_u32_le(out, 4, self.client_id);
        write_u32_le(out, 8, self.surface_id);
        write_u32_le(out, 12, self.xdg_surface_id);
        write_u32_le(out, 16, self.xdg_toplevel_id);
        write_u32_le(out, 20, self.configure_serial);
        write_u16_le(out, 24, self.proof_authority);
        write_u16_le(out, 26, self.role);
        write_u16_le(out, 28, self.lifecycle_level);
        write_u16_le(out, 30, self.reserved);
    }
}

impl sealed::Sealed for abi::klog2::KlogDawnCompositeFrameV1 {}
impl KlogPod for abi::klog2::KlogDawnCompositeFrameV1 {
    const BYTE_LEN: usize = 112;
    fn encode_le(&self, out: &mut [u8]) {
        for (i, n) in [
            self.generation,
            self.ordinal,
            self.background_draw,
            self.ui_draw,
            self.readback,
            self.flush,
        ]
        .into_iter()
        .enumerate()
        {
            write_u64_le(out, i * 8, n);
        }
        write_bytes(out, 48, &self.margin_rgb_sha256);
        write_bytes(out, 80, &self.output_rgb_sha256);
    }
}

include!("klog2/dawn_animation.rs");

impl sealed::Sealed for abi::klog2::KlogDawnFrameTimingV1 {}
impl KlogPod for abi::klog2::KlogDawnFrameTimingV1 {
    const BYTE_LEN: usize = 40;
    fn encode_le(&self, out: &mut [u8]) {
        for (i, field) in [
            self.ordinal,
            self.service_entry,
            self.draw_start,
            self.present_return,
            self.counter_hz,
        ]
        .into_iter()
        .enumerate()
        {
            write_u64_le(out, i * 8, field);
        }
    }
}

impl sealed::Sealed for abi::klog2::KlogDawnBackdropDrawnV2 {}
impl KlogPod for abi::klog2::KlogDawnBackdropDrawnV2 {
    const BYTE_LEN: usize = 104;
    fn encode_le(&self, out: &mut [u8]) {
        write_u64_le(out, 0, self.generation);
        write_u64_le(out, 8, self.blit_fence);
        write_u64_le(out, 16, self.readback_fence);
        write_u32_le(out, 24, self.texture_width);
        write_u32_le(out, 28, self.texture_height);
        write_u32_le(out, 32, self.surface_width);
        write_u32_le(out, 36, self.surface_height);
        write_bytes(out, 40, &self.texture_sha256);
        write_bytes(out, 72, &self.margin_rgb_sha256);
    }
}

impl sealed::Sealed for KlogDisplayFrameDigestV1 {}

impl KlogPod for KlogDisplayFrameDigestV1 {
    const BYTE_LEN: usize = mem::size_of::<KlogDisplayFrameDigestV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u64_le(out, 0, self.run_id);
        write_u64_le(out, 8, self.frame_id);
        write_u64_le(out, 16, self.surface_id);
        write_u32_le(out, 24, self.width);
        write_u32_le(out, 28, self.height);
        write_u32_le(out, 32, self.stride_bytes);
        write_u32_le(out, 36, self.damage_rect_count);
        write_u64_le(out, 40, self.damage_bytes);
        write_u64_le(out, 48, self.present_count);
        write_u32_le(out, 56, self.source);
        write_u32_le(out, 60, self.flags);
        write_bytes(out, 64, self.frame_digest.as_bytes());
    }
}

impl sealed::Sealed for InitialImageAdmissionReadyV1 {}

impl KlogPod for InitialImageAdmissionReadyV1 {
    const BYTE_LEN: usize = mem::size_of::<InitialImageAdmissionReadyV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u16_le(out, 0, self.version);
        write_u16_le(out, 2, self.size);
        write_u16_le(out, 4, self.subject_kind);
        write_u16_le(out, 6, self.transition);
        out[8] = self.acceptance_eligible;
        out[9] = self.release_proof;
        write_bytes(out, 10, &self.reserved0);
        write_bytes(out, 16, &self.run_id.0);
        write_bytes(out, 32, self.source_generation.as_bytes());
        write_u32_le(out, 64, self.target_pid);
        write_u32_le(out, 68, self.admission_class);
        write_u64_le(out, 72, self.target_root);
        write_u64_le(out, 80, self.admission_generation);
        write_u16_le(out, 88, self.bootstrap_kind);
        write_u16_le(out, 90, self.reason);
        write_u32_le(out, 92, self.reserved1);
        write_bytes(out, 96, self.creation_registration_digest.as_bytes());
        write_bytes(out, 128, self.abort_authority_identity_digest.as_bytes());
    }
}

impl sealed::Sealed for InitialImageAdmissionInvalidatedV1 {}

impl KlogPod for InitialImageAdmissionInvalidatedV1 {
    const BYTE_LEN: usize = mem::size_of::<InitialImageAdmissionInvalidatedV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u16_le(out, 0, self.version);
        write_u16_le(out, 2, self.size);
        write_u16_le(out, 4, self.subject_kind);
        write_u16_le(out, 6, self.transition);
        out[8] = self.acceptance_eligible;
        out[9] = self.release_proof;
        write_bytes(out, 10, &self.reserved0);
        write_bytes(out, 16, &self.run_id.0);
        write_bytes(out, 32, self.source_generation.as_bytes());
        write_u32_le(out, 64, self.target_pid);
        write_u32_le(out, 68, self.admission_class);
        write_u64_le(out, 72, self.target_root);
        write_u64_le(out, 80, self.admission_generation);
        write_u16_le(out, 88, self.bootstrap_kind);
        write_u16_le(out, 90, self.reason);
        write_u32_le(out, 92, self.reserved1);
        write_bytes(out, 96, self.creation_registration_digest.as_bytes());
        write_bytes(out, 128, self.abort_authority_identity_digest.as_bytes());
    }
}

impl sealed::Sealed for KlogNetworkTransportAuthority {}

impl KlogPod for KlogNetworkTransportAuthority {
    const BYTE_LEN: usize = mem::size_of::<KlogNetworkTransportAuthority>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u32_le(out, 0, self.service_id);
        write_u32_le(out, 4, self.namespace_id);
        write_u16_le(out, 8, self.request_ring_state);
        write_u16_le(out, 10, self.response_ring_state);
        write_u16_le(out, 12, self.response_doorbell_state);
        write_u16_le(out, 14, self.lane_state);
        write_u32_le(out, 16, self.last_response_seq);
        write_u32_le(out, 20, self.last_signal_seq);
        write_u32_le(out, 24, self.failed_closed_reason);
    }
}

impl sealed::Sealed for ArtifactStreamDescriptorV1 {}

impl KlogPod for ArtifactStreamDescriptorV1 {
    const BYTE_LEN: usize = mem::size_of::<ArtifactStreamDescriptorV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u16_le(out, 0, self.schema_version);
        write_u16_le(out, 2, self.flags);
        write_bytes(out, 4, &self.stream_id.0);
        write_u32_le(out, 20, self.producer_id);
        write_u16_le(out, 24, self.producer_kind);
        write_u32_le(out, 28, self.chunk_size);
        write_u32_le(out, 32, self.ring_base_res_id);
        write_u32_le(out, 36, self.ring_len);
        write_u32_le(out, 40, self.doorbell_res_id);
        write_u32_le(out, 44, self.ack_doorbell_res_id);
        write_u64_le(out, 48, self.chunk_seq_start);
        write_u16_le(out, 56, self.max_inflight_chunks);
        write_u16_le(out, 58, self.max_fragment_bytes);
        write_u16_le(out, 60, self.xchan2_lane);
        write_u16_le(out, 62, self.xchan2_reserved);
        write_u32_le(out, 64, self.xchan2_ring_magic);
        write_u32_le(out, 68, self.xchan2_ring_version);
        write_bytes(out, 72, self.descriptor_digest.as_bytes());
    }
}

impl sealed::Sealed for ArtifactChunkFrameV1 {}

impl KlogPod for ArtifactChunkFrameV1 {
    const BYTE_LEN: usize = mem::size_of::<ArtifactChunkFrameV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_bytes(out, 0, &self.stream_id.0);
        write_u32_le(out, 16, self.producer_id);
        write_u64_le(out, 24, self.chunk_seq);
        write_u32_le(out, 32, self.offset);
        write_u32_le(out, 36, self.len);
        write_u32_le(out, 40, self.total_len);
        write_u32_le(out, 44, self.flags);
        write_u64_le(out, 48, self.event_seq_first);
        write_u64_le(out, 56, self.event_seq_last);
        write_bytes(out, 64, self.payload_digest.as_bytes());
    }
}

impl sealed::Sealed for ArtifactAckV1 {}

impl KlogPod for ArtifactAckV1 {
    const BYTE_LEN: usize = mem::size_of::<ArtifactAckV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_bytes(out, 0, &self.stream_id.0);
        write_u32_le(out, 16, self.producer_id);
        write_u64_le(out, 24, self.chunk_seq);
        write_u32_le(out, 32, self.committed_offset);
        write_bytes(out, 36, self.payload_digest.as_bytes());
        write_u64_le(out, 72, self.host_commit_seq);
    }
}

impl sealed::Sealed for KlogNetworkSocketLossV1 {}

impl KlogPod for KlogNetworkSocketLossV1 {
    const BYTE_LEN: usize = mem::size_of::<KlogNetworkSocketLossV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u32_le(out, 0, self.service_id);
        write_u32_le(out, 4, self.sock_id);
        write_u16_le(out, 8, self.local_port);
        write_u16_le(out, 10, self.queue_kind);
        write_u16_le(out, 12, self.queue_depth);
        write_u16_le(out, 14, self.queue_capacity);
        write_u32_le(out, 16, self.dropped_datagrams);
        write_u32_le(out, 20, self.dropped_bytes);
        write_u64_le(out, 24, self.first_drop_seq);
        write_u64_le(out, 32, self.last_drop_seq);
        write_u32_le(out, 40, self.reason);
    }
}

impl sealed::Sealed for NetworkSocketReceiptV1 {}

impl KlogPod for NetworkSocketReceiptV1 {
    const BYTE_LEN: usize = mem::size_of::<NetworkSocketReceiptV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u32_le(out, 0, self.version);
        write_u32_le(out, 4, self.phase);
        write_u32_le(out, 8, self.opcode);
        write_u32_le(out, 12, self.errno as u32);
        write_u32_le(out, 16, self.namespace_id);
        write_u32_le(out, 20, self.socket_id);
        write_u16_le(out, 24, self.local_port);
        write_u16_le(out, 26, self.remote_port);
        write_u64_le(out, 32, self.req_id);
        write_u64_le(out, 40, self.trace_id);
        write_u32_le(out, 48, self.payload_len);
        write_u32_le(out, 52, self.source);
        write_u64_le(out, 56, self.sequence);
        write_bytes(out, 64, self.payload_digest.as_bytes());
        write_bytes(out, 96, self.event_digest.as_bytes());
        write_bytes(out, 128, self.receipt_digest.as_bytes());
    }
}

impl sealed::Sealed for NetworkSocketRequestConsumedV1 {}

impl KlogPod for NetworkSocketRequestConsumedV1 {
    const BYTE_LEN: usize = mem::size_of::<NetworkSocketRequestConsumedV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u32_le(out, 0, self.version);
        write_u32_le(out, 4, self.slot_index);
        write_u32_le(out, 8, self.opcode);
        write_u32_le(out, 12, self.namespace_id);
        write_u32_le(out, 16, self.client_pid);
        write_u32_le(out, 20, self.socket_id);
        write_u16_le(out, 24, self.local_port);
        write_u16_le(out, 26, self.remote_port);
        write_u64_le(out, 32, self.req_id);
        write_u64_le(out, 40, self.trace_id);
        write_u32_le(out, 48, self.req_head);
        write_u32_le(out, 52, self.req_tail);
        write_u32_le(out, 56, self.payload_len);
        write_u32_le(out, 60, self.source);
        write_u64_le(out, 64, self.sequence);
        write_bytes(out, 72, self.payload_digest.as_bytes());
        write_bytes(out, 104, self.event_digest.as_bytes());
        write_bytes(out, 136, self.witness_digest.as_bytes());
    }
}

impl sealed::Sealed for NetworkBackpressureReportV1 {}

impl KlogPod for NetworkBackpressureReportV1 {
    const BYTE_LEN: usize = mem::size_of::<NetworkBackpressureReportV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u32_le(out, 0, self.version);
        write_u16_le(out, 4, self.reason_code);
        write_u16_le(out, 6, self.queue_kind);
        write_u32_le(out, 8, self.namespace_id);
        write_u32_le(out, 12, self.socket_id);
        write_u16_le(out, 16, self.local_port);
        write_u16_le(out, 18, self.remote_port);
        write_u64_le(out, 24, self.req_id);
        write_u64_le(out, 32, self.trace_id);
        write_u32_le(out, 40, self.observed_depth);
        write_u32_le(out, 44, self.capacity);
        write_u64_le(out, 48, self.waitset_bits);
        write_u32_le(out, 56, self.source);
        write_u32_le(out, 60, self.reserved0);
        write_u64_le(out, 64, self.sequence);
        write_bytes(out, 72, self.drop_range_digest.as_bytes());
        write_bytes(out, 104, self.evidence_digest.as_bytes());
        write_bytes(out, 136, self.report_digest.as_bytes());
    }
}

impl sealed::Sealed for NetworkWaitsetReadinessV1 {}

impl KlogPod for NetworkWaitsetReadinessV1 {
    const BYTE_LEN: usize = mem::size_of::<NetworkWaitsetReadinessV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u32_le(out, 0, self.version);
        write_u16_le(out, 4, self.reason_code);
        write_u16_le(out, 6, self.queue_kind);
        write_u32_le(out, 8, self.namespace_id);
        write_u32_le(out, 12, self.socket_id);
        write_u16_le(out, 16, self.local_port);
        write_u16_le(out, 18, self.remote_port);
        write_u64_le(out, 24, self.req_id);
        write_u64_le(out, 32, self.trace_id);
        write_u64_le(out, 40, self.waitset_bits);
        write_u32_le(out, 48, self.wake_reason);
        write_u32_le(out, 52, self.source);
        write_u64_le(out, 56, self.sequence);
        write_bytes(out, 64, self.evidence_digest.as_bytes());
        write_bytes(out, 96, self.readiness_digest.as_bytes());
    }
}

impl sealed::Sealed for abi::net::stream::FlowCounters {}

impl KlogPod for abi::net::stream::FlowCounters {
    const BYTE_LEN: usize = 80;
    fn encode_le(&self, out: &mut [u8]) {
        write_u32_le(out, 0, self.version);
        write_u32_le(out, 4, self.socket);
        for (i, v) in [
            self.epoch,
            self.request,
            self.direction,
            self.published_bytes,
            self.consumed_bytes,
            self.empty_waits,
            self.full_waits,
            self.rejected_receive_bytes,
            self.retransmitted_send_bytes,
        ]
        .into_iter()
        .enumerate()
        {
            write_u64_le(out, 8 + i * 8, v);
        }
    }
}

impl sealed::Sealed for abi::net::stream::ReadBatch {}
impl KlogPod for abi::net::stream::ReadBatch {
    const BYTE_LEN: usize = core::mem::size_of::<Self>();
    fn encode_le(&self, out: &mut [u8]) {
        write_u32_le(out, 0, self.version);
        write_u32_le(out, 4, self.socket);
        for (i, v) in [self.epoch, self.request, self.bytes, self.reads, self.peeks]
            .into_iter()
            .enumerate()
        {
            write_u64_le(out, 8 + i * 8, v);
        }
        write_u32_le(out, 48, self.offset);
        write_u32_le(out, 52, self.count);
        for (i, &n) in self.sizes.iter().enumerate() {
            write_u32_le(out, 56 + i * 4, n);
        }
    }
}

impl sealed::Sealed for NetworkReplayCursorV1 {}

impl KlogPod for NetworkReplayCursorV1 {
    const BYTE_LEN: usize = mem::size_of::<NetworkReplayCursorV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u32_le(out, 0, self.version);
        write_u32_le(out, 4, self.namespace_id);
        write_u32_le(out, 8, self.socket_id);
        write_u32_le(out, 12, self.source);
        write_u64_le(out, 16, self.stream_id);
        write_u64_le(out, 24, self.first_seq);
        write_u64_le(out, 32, self.next_seq);
        write_u64_le(out, 40, self.ack_frontier);
        write_u64_le(out, 48, self.last_global_seq);
        write_u64_le(out, 56, self.cursor_epoch);
        write_u32_le(out, 64, self.dropped_range_count);
        write_u32_le(out, 68, self.reserved0);
        write_bytes(out, 72, self.stream_root.as_bytes());
        write_bytes(out, 104, self.cursor_digest.as_bytes());
    }
}

impl sealed::Sealed for KlogShellCommandEdge {}

impl KlogPod for KlogShellCommandEdge {
    const BYTE_LEN: usize = mem::size_of::<KlogShellCommandEdge>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u64_le(out, 0, self.line_seq);
        write_u64_le(out, 8, self.command_hash);
        write_u32_le(out, 16, self.command_len);
        write_u16_le(out, 20, self.token_count);
        out[22] = self.source;
        out[23] = self.flags;
    }
}

impl sealed::Sealed for KlogAppEffectEdge {}

impl KlogPod for KlogAppEffectEdge {
    const BYTE_LEN: usize = mem::size_of::<KlogAppEffectEdge>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u64_le(out, 0, self.line_seq);
        write_u32_le(out, 8, self.effect_code);
        write_u32_le(out, 12, self.status_code);
        write_u32_le(out, 16, self.target_entity_id);
        write_u32_le(out, 20, self.flags);
    }
}

impl sealed::Sealed for abi::klog2::KlogShellLineEditorV1 {}

impl sealed::Sealed for abi::klog2::KlogRootGraphicsDisplayInfoV1 {}
impl KlogPod for abi::klog2::KlogRootGraphicsDisplayInfoV1 {
    const BYTE_LEN: usize = Self::WIRE_BYTES;
    fn encode_le(&self, out: &mut [u8]) {
        out.copy_from_slice(&self.encode());
    }
}

impl sealed::Sealed for abi::klog2::KlogStorageFileCompletedV1 {}

impl KlogPod for abi::klog2::KlogStorageFileCompletedV1 {
    const BYTE_LEN: usize = mem::size_of::<abi::klog2::KlogStorageFileCompletedV1>();

    fn encode_le(&self, out: &mut [u8]) {
        write_u64_le(out, 0, self.request_seq);
        write_u64_le(out, 8, self.channel_generation);
        write_u32_le(out, 16, self.opcode);
        write_u32_le(out, 20, self.byte_len);
        out[24..56].copy_from_slice(&self.attach_receipt_digest);
        out[56..88].copy_from_slice(&self.name_digest);
        out[88..120].copy_from_slice(&self.payload_digest);
        out[120..152].copy_from_slice(&self.save_receipt_digest);
    }
}

impl sealed::Sealed for abi::klog2::KlogStorageFileRejectedV1 {}

impl KlogPod for abi::klog2::KlogStorageFileRejectedV1 {
    const BYTE_LEN: usize = Self::WIRE_BYTES;

    fn encode_le(&self, out: &mut [u8]) {
        out.copy_from_slice(&self.encode());
    }
}

impl KlogPod for abi::klog2::KlogShellLineEditorV1 {
    const BYTE_LEN: usize = mem::size_of::<abi::klog2::KlogShellLineEditorV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u64_le(out, 0, self.editor_seq);
        write_u64_le(out, 8, self.submit_seq);
        write_u64_le(out, 16, self.dispatch_seq);
        write_u64_le(out, 24, self.line_hash);
        write_u64_le(out, 32, self.query_hash);
        write_u32_le(out, 40, self.line_len);
        write_u32_le(out, 44, self.cursor);
        write_u32_le(out, 48, self.query_len);
        write_u32_le(out, 52, self.history_len);
        out[56] = self.transition;
        out[57] = self.mode;
        out[58] = self.flags;
        out[59] = self.version;
        write_u32_le(out, 60, self.reserved);
    }
}

impl sealed::Sealed for abi::klog2::KlogShellPointerV1 {}

impl KlogPod for abi::klog2::KlogShellPointerV1 {
    const BYTE_LEN: usize = mem::size_of::<abi::klog2::KlogShellPointerV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u64_le(out, 0, self.pointer_seq);
        write_u64_le(out, 8, self.line_hash);
        write_u64_le(out, 16, self.selection_hash);
        write_u32_le(out, 24, self.pointer_x);
        write_u32_le(out, 28, self.pointer_y);
        write_u32_le(out, 32, self.row_x);
        write_u32_le(out, 36, self.row_y);
        write_u16_le(out, 40, self.cell_w);
        write_u16_le(out, 42, self.cell_h);
        write_u16_le(out, 44, self.line_len);
        write_u16_le(out, 46, self.cursor);
        write_u16_le(out, 48, self.selection_lo);
        write_u16_le(out, 50, self.selection_hi);
        out[52] = self.buttons;
        out[53] = self.transition;
        out[54] = self.flags;
        out[55] = self.version;
        write_u64_le(out, 56, self.reserved);
    }
}

impl sealed::Sealed for KlogGuestCommandPlannedV1 {}

impl sealed::Sealed for abi::klog2::KlogSelfHostServiceOutputV1 {}
impl KlogPod for abi::klog2::KlogSelfHostServiceOutputV1 {
    const BYTE_LEN: usize = 8 + abi::klog2::SELF_HOST_SERVICE_FRAGMENT_BYTES;
    fn encode_le(&self, out: &mut [u8]) {
        write_u32_le(out, 0, self.offset);
        write_u32_le(out, 4, self.len);
        write_bytes(out, 8, &self.data);
    }
}
impl sealed::Sealed for KlogHelloWorldProcessObservedV1 {}
impl sealed::Sealed for crate::hello_hotload::Request {}
impl KlogPod for crate::hello_hotload::Request {
    const BYTE_LEN: usize = crate::hello_hotload::REQUEST_BYTES;
    fn encode_le(&self, out: &mut [u8]) {
        write_bytes(out, 0, &self.encode());
    }
}
impl sealed::Sealed for crate::hello_hotload::MailboxReady {}
impl KlogPod for crate::hello_hotload::MailboxReady {
    const BYTE_LEN: usize = 104;
    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u32_le(out, 0, self.version);
        write_u32_le(out, 4, self.flags);
        write_bytes(out, 8, &self.request_digest);
        write_u32_le(out, 40, self.owner_pid);
        write_u32_le(out, 44, self.page_count);
        write_u64_le(out, 48, self.start_va);
        write_u64_le(out, 56, self.physical_base);
        write_u32_le(out, 64, self.first_resource);
        write_u32_le(out, 68, self.rights);
        write_bytes(out, 72, &self.claims_digest);
    }
}
impl sealed::Sealed for crate::hello_hotload::PhaseObserved {}
impl KlogPod for crate::hello_hotload::PhaseObserved {
    const BYTE_LEN: usize = 680;
    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_bytes(out, 0, &self.request_digest);
        write_u32_le(out, 32, self.phase);
        write_u32_le(out, 36, self.reserved);
        write_bytes(out, 40, &self.active_image_digest.0);
        self.execution.encode_le(&mut out[72..680]);
    }
}
impl sealed::Sealed for crate::hello_hotload::DiagnosticsReceipt {}
impl KlogPod for crate::hello_hotload::DiagnosticsReceipt {
    const BYTE_LEN: usize = 80;
    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_bytes(out, 0, &self.request_digest);
        write_bytes(out, 32, &self.phases_digest);
        write_u32_le(out, 64, self.producer_pid);
        write_u32_le(out, 68, self.status);
        write_u64_le(out, 72, self.consumed_sequence);
    }
}
impl sealed::Sealed for crate::hello_hotload::Invalidation {}
impl KlogPod for crate::hello_hotload::Invalidation {
    const BYTE_LEN: usize = 48;
    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_bytes(out, 0, &self.request_digest);
        write_u32_le(out, 32, self.reason);
        write_u32_le(out, 36, self.phase);
        write_u64_le(out, 40, self.detail as u64);
    }
}

impl KlogPod for KlogHelloWorldProcessObservedV1 {
    const BYTE_LEN: usize = 608;
    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u16_le(out, 0, self.version);
        write_u16_le(out, 2, self.flags);
        write_u32_le(out, 4, self.output_len);
        write_u64_le(out, 8, self.spawn_trace_id);
        write_u64_le(out, 16, self.spawn_req_seq);
        write_u32_le(out, 24, self.pid);
        write_u32_le(out, 28, self.exit_status as u32);
        write_bytes(out, 32, self.image_digest.as_bytes());
        write_bytes(out, 64, self.output_digest.as_bytes());
        write_bytes(out, 96, &self.output);
    }
}

impl sealed::Sealed for abi::endpoint_mmio::ProcessObservationV1 {}
impl KlogPod for abi::endpoint_mmio::ProcessObservationV1 {
    const BYTE_LEN: usize = 152;
    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u16_le(out, 0, self.version);
        write_u16_le(out, 2, self.size);
        write_bytes(
            out,
            4,
            &[
                self.diagnostic_fallback,
                self.acceptance_eligible,
                self.release_proof,
                self.direct_merge,
            ],
        );
        write_u64_le(out, 8, self.spawn_trace_id);
        write_u64_le(out, 16, self.spawn_req_seq);
        write_bytes(out, 24, self.image_digest.as_bytes());
        write_u32_le(out, 56, self.exit_status as u32);
        write_u32_le(out, 60, self.reserved);
        write_bytes(out, 64, &self.read.encode());
    }
}

impl sealed::Sealed for abi::endpoint_mmio::UnprojectProcessObservationV1 {}
impl KlogPod for abi::endpoint_mmio::UnprojectProcessObservationV1 {
    const BYTE_LEN: usize = 176;
    fn encode_le(&self, out: &mut [u8]) {
        self.process.encode_le(&mut out[..152]);
        write_u64_le(out, 152, self.control_trace_id);
        write_u64_le(out, 160, self.control_req_seq);
        write_u32_le(out, 168, self.query_status as u32);
        write_u32_le(out, 172, self.reserved);
    }
}
pub fn decode_endpoint_mmio_unproject_observation_v1(
    bytes: &[u8],
) -> Option<abi::endpoint_mmio::UnprojectProcessObservationV1> {
    if bytes.len() != 176 {
        return None;
    }
    let value = abi::endpoint_mmio::UnprojectProcessObservationV1 {
        process: decode_endpoint_mmio_process_observation_v1(&bytes[..152])?,
        control_trace_id: u64::from_le_bytes(bytes[152..160].try_into().ok()?),
        control_req_seq: u64::from_le_bytes(bytes[160..168].try_into().ok()?),
        query_status: i32::from_le_bytes(bytes[168..172].try_into().ok()?),
        reserved: u32::from_le_bytes(bytes[172..176].try_into().ok()?),
    };
    value.canonical().then_some(value)
}

pub fn decode_endpoint_mmio_process_observation_v1(
    bytes: &[u8],
) -> Option<abi::endpoint_mmio::ProcessObservationV1> {
    if bytes.len() != 152 {
        return None;
    }
    let value = abi::endpoint_mmio::ProcessObservationV1 {
        version: u16::from_le_bytes(bytes[0..2].try_into().ok()?),
        size: u16::from_le_bytes(bytes[2..4].try_into().ok()?),
        diagnostic_fallback: bytes[4],
        acceptance_eligible: bytes[5],
        release_proof: bytes[6],
        direct_merge: bytes[7],
        spawn_trace_id: u64::from_le_bytes(bytes[8..16].try_into().ok()?),
        spawn_req_seq: u64::from_le_bytes(bytes[16..24].try_into().ok()?),
        image_digest: Digest256::from_bytes(bytes[24..56].try_into().ok()?),
        exit_status: i32::from_le_bytes(bytes[56..60].try_into().ok()?),
        reserved: u32::from_le_bytes(bytes[60..64].try_into().ok()?),
        read: abi::endpoint_mmio::CpuReadObservationV1::decode(&bytes[64..])?,
    };
    value.canonical().then_some(value)
}

#[cfg(test)]
mod endpoint_mmio_observation_tests {
    use super::*;
    #[test]
    fn cpu_read_roundtrip_binds_diagnostic_posture_and_exact_length() {
        let value = abi::endpoint_mmio::ProcessObservationV1 {
            version: 1,
            size: 152,
            diagnostic_fallback: 1,
            spawn_trace_id: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 5,
            spawn_req_seq: 6,
            image_digest: Digest256::from_bytes([9; 32]),
            read: abi::endpoint_mmio::CpuReadObservationV1 {
                magic: abi::endpoint_mmio::CpuReadObservationV1::MAGIC,
                version: 1,
                size: 88,
                pid: (1 << abi::proc::PID_INDEX_BITS_V1) | 7,
                descriptor: abi::endpoint_mmio::Descriptor {
                    version: 1,
                    size: 64,
                    flags: 3,
                    generation: 2,
                    endpoint_resource: 0xf0000001,
                    endpoint: 24,
                    virtual_start: 0x0000_0003_3400_0000,
                    byte_len: 4096,
                    permissions: 1,
                    page_count: 1,
                    endpoint_incarnation: 3,
                    address_space_incarnation: 4,
                },
                value: 0xa5,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bytes = [0; 152];
        value.encode_le(&mut bytes);
        assert_eq!(
            decode_endpoint_mmio_process_observation_v1(&bytes),
            Some(value)
        );
        for i in [4, 5, 6, 7] {
            let mut bad = bytes;
            bad[i] ^= 1;
            assert_eq!(decode_endpoint_mmio_process_observation_v1(&bad), None);
        }
        assert_eq!(
            decode_endpoint_mmio_process_observation_v1(&bytes[..151]),
            None
        );
        let cycle = abi::endpoint_mmio::UnprojectProcessObservationV1 {
            process: value,
            control_trace_id: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 7,
            control_req_seq: 7,
            query_status: -abi::errno::EPERM as i32,
            reserved: 0,
        };
        let mut encoded = [0; 176];
        cycle.encode_le(&mut encoded);
        assert_eq!(
            decode_endpoint_mmio_unproject_observation_v1(&encoded),
            Some(cycle)
        );
        for offset in [4, 6, 152, 160, 168, 172] {
            let mut bad = encoded;
            bad[offset] ^= 1;
            if offset == 152 {
                bad[152..160].copy_from_slice(&value.spawn_trace_id.to_le_bytes());
            }
            if offset == 160 {
                bad[160..168].copy_from_slice(&value.spawn_req_seq.to_le_bytes());
            }
            assert!(
                decode_endpoint_mmio_unproject_observation_v1(&bad).is_none(),
                "offset {offset}"
            );
        }
        assert!(decode_endpoint_mmio_unproject_observation_v1(&encoded[..175]).is_none());
        let report = abi::endpoint_mmio::UnprojectReportV1 {
            abi_version: abi::spawn::SPAWN_CONTROL_REQUEST_ABI_V1,
            operation: abi::spawn::SPAWN_CTRL_OP_ENDPOINT_MMIO_UNPROJECT,
            spawn_trace_id: value.spawn_trace_id,
            spawn_req_seq: value.spawn_req_seq,
            image_digest: value.image_digest,
            read: value.read,
        };
        assert_eq!(
            abi::endpoint_mmio::UnprojectReportV1::decode(&report.encode()),
            Some(report)
        );
        assert!(abi::endpoint_mmio::UnprojectReportV1::decode(&report.encode()[..143]).is_none());
        assert_eq!(
            abi::klog2::event_class_of(abi::klog2::KlogEventId::EndpointMmioCpuReadObserved as u32),
            abi::klog2::EventClass::Diagnostic
        );
        assert_eq!(
            abi::klog2::overflow_policy_of(
                abi::klog2::KlogEventId::EndpointMmioCpuReadObserved as u32
            ),
            abi::klog2::OverflowPolicy::LosslessOrInvalidate
        );
    }
}

pub fn hello_world_observation_digest_v1(
    value: &KlogHelloWorldProcessObservedV1,
) -> Option<Digest256> {
    let bytes = value.output.get(..value.output_len as usize)?;
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.hello_world.process_observation.v1\0");
    hasher.update(value.version.to_le_bytes());
    hasher.update(value.flags.to_le_bytes());
    hasher.update(value.output_len.to_le_bytes());
    hasher.update(value.spawn_trace_id.to_le_bytes());
    hasher.update(value.spawn_req_seq.to_le_bytes());
    hasher.update(value.pid.to_le_bytes());
    hasher.update(value.exit_status.to_le_bytes());
    hasher.update(value.image_digest.as_bytes());
    hasher.update(bytes);
    Some(Digest256::from_bytes(hasher.finalize().into()))
}

pub fn decode_hello_world_observation_v1(bytes: &[u8]) -> Option<KlogHelloWorldProcessObservedV1> {
    if bytes.len() != 608 {
        return None;
    }
    let value = KlogHelloWorldProcessObservedV1 {
        version: u16::from_le_bytes(bytes[0..2].try_into().ok()?),
        flags: u16::from_le_bytes(bytes[2..4].try_into().ok()?),
        output_len: u32::from_le_bytes(bytes[4..8].try_into().ok()?),
        spawn_trace_id: u64::from_le_bytes(bytes[8..16].try_into().ok()?),
        spawn_req_seq: u64::from_le_bytes(bytes[16..24].try_into().ok()?),
        pid: u32::from_le_bytes(bytes[24..28].try_into().ok()?),
        exit_status: i32::from_le_bytes(bytes[28..32].try_into().ok()?),
        image_digest: Digest256::from_bytes(bytes[32..64].try_into().ok()?),
        output_digest: Digest256::from_bytes(bytes[64..96].try_into().ok()?),
        output: bytes[96..].try_into().ok()?,
    };
    (abi::klog2::hello_world_observation_shape_valid_v1(&value)
        && hello_world_observation_digest_v1(&value) == Some(value.output_digest))
    .then_some(value)
}

impl KlogPod for KlogGuestCommandPlannedV1 {
    const BYTE_LEN: usize = mem::size_of::<KlogGuestCommandPlannedV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_bytes(out, 0, &self.run_id.0);
        write_bytes(out, 16, self.source_generation.as_bytes());
        write_bytes(out, 48, self.challenge_digest.as_bytes());
        write_bytes(out, 80, self.command_digest.as_bytes());
        write_bytes(out, 112, self.image_digest.as_bytes());
        write_bytes(out, 144, self.workspace_digest.as_bytes());
        write_u64_le(out, 176, self.command_seq);
        write_u16_le(out, 184, self.command_kind);
        write_u16_le(out, 186, self.argv_count);
        write_u32_le(out, 188, self.flags);
    }
}

impl sealed::Sealed for KlogGuestCommandSpawnedV1 {}

impl KlogPod for KlogGuestCommandSpawnedV1 {
    const BYTE_LEN: usize = mem::size_of::<KlogGuestCommandSpawnedV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_bytes(out, 0, &self.run_id.0);
        write_bytes(out, 16, self.source_generation.as_bytes());
        write_bytes(out, 48, self.challenge_digest.as_bytes());
        write_bytes(out, 80, self.command_digest.as_bytes());
        write_bytes(out, 112, self.image_digest.as_bytes());
        write_u64_le(out, 144, self.command_seq);
        write_u64_le(out, 152, self.spawn_trace_id);
        write_u64_le(out, 160, self.spawn_req_seq);
        write_u32_le(out, 168, self.pid);
        write_u32_le(out, 172, self.stdout_sink_id);
        write_u32_le(out, 176, self.stdout_sink_owner_pid);
        write_u32_le(out, 180, self.stdout_sink_generation);
        write_u32_le(out, 184, self.flags);
        write_u32_le(out, 188, self.reserved);
    }
}

impl sealed::Sealed for KlogGuestCommandOutputChunkV1 {}

impl KlogPod for KlogGuestCommandOutputChunkV1 {
    const BYTE_LEN: usize = mem::size_of::<KlogGuestCommandOutputChunkV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_bytes(out, 0, &self.run_id.0);
        write_bytes(out, 16, self.source_generation.as_bytes());
        write_bytes(out, 48, self.challenge_digest.as_bytes());
        write_bytes(out, 80, self.command_digest.as_bytes());
        write_u64_le(out, 112, self.command_seq);
        write_u64_le(out, 120, self.chunk_seq);
        write_u64_le(out, 128, self.stream_offset);
        write_bytes(out, 136, self.data_digest.as_bytes());
        write_bytes(out, 168, self.cumulative_digest.as_bytes());
        write_u16_le(out, 200, self.data_len);
        write_u16_le(out, 202, self.flags);
        write_u32_le(out, 204, self.reserved);
        write_bytes(out, 208, &self.data);
    }
}

impl sealed::Sealed for KlogGuestCommandCompletedV1 {}

impl KlogPod for KlogGuestCommandCompletedV1 {
    const BYTE_LEN: usize = mem::size_of::<KlogGuestCommandCompletedV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_bytes(out, 0, &self.run_id.0);
        write_bytes(out, 16, self.source_generation.as_bytes());
        write_bytes(out, 48, self.challenge_digest.as_bytes());
        write_bytes(out, 80, self.command_digest.as_bytes());
        write_bytes(out, 112, self.image_digest.as_bytes());
        write_bytes(out, 144, self.output_digest.as_bytes());
        write_bytes(out, 176, self.receipt_digest.as_bytes());
        write_u64_le(out, 208, self.command_seq);
        write_u64_le(out, 216, self.spawn_trace_id);
        write_u64_le(out, 224, self.spawn_req_seq);
        write_u64_le(out, 232, self.output_bytes);
        write_u32_le(out, 240, self.pid);
        write_u32_le(out, 244, self.exit_status as u32);
        write_u32_le(out, 248, self.output_chunks);
        write_u32_le(out, 252, self.sink_dropped);
        write_u32_le(out, 256, self.flags);
        write_u32_le(out, 260, self.reserved);
    }
}

impl sealed::Sealed for KlogGuestCommandInvalidatedV1 {}

impl KlogPod for KlogGuestCommandInvalidatedV1 {
    const BYTE_LEN: usize = mem::size_of::<KlogGuestCommandInvalidatedV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_bytes(out, 0, &self.run_id.0);
        write_bytes(out, 16, self.source_generation.as_bytes());
        write_bytes(out, 48, self.challenge_digest.as_bytes());
        write_bytes(out, 80, self.command_digest.as_bytes());
        write_bytes(out, 112, self.output_digest.as_bytes());
        write_u64_le(out, 144, self.command_seq);
        write_u64_le(out, 152, self.spawn_trace_id);
        write_u64_le(out, 160, self.output_bytes);
        write_u32_le(out, 168, self.pid);
        write_u32_le(out, 172, self.reason_code);
        write_u32_le(out, 176, self.sink_dropped);
        write_u32_le(out, 180, self.flags);
    }
}

impl sealed::Sealed for KlogGuestCommandLinuxCompatProvenanceV1 {}

impl KlogPod for KlogGuestCommandLinuxCompatProvenanceV1 {
    const BYTE_LEN: usize = mem::size_of::<KlogGuestCommandLinuxCompatProvenanceV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_bytes(out, 0, &self.run_id.0);
        write_bytes(out, 16, self.source_generation.as_bytes());
        write_bytes(out, 48, self.challenge_digest.as_bytes());
        write_bytes(out, 80, self.endpoint_role_digest.as_bytes());
        write_bytes(out, 112, self.handoff_digest.as_bytes());
        write_u64_le(out, 144, self.command_seq);
        write_u64_le(out, 152, self.ready_request_seq);
        write_u64_le(out, 160, self.binding_generation);
        write_u32_le(out, 168, self.linux_compat_pid);
    }
}

impl sealed::Sealed for KlogGuestCommandAgentWorkspaceProvenanceV1 {}

impl KlogPod for KlogGuestCommandAgentWorkspaceProvenanceV1 {
    const BYTE_LEN: usize = mem::size_of::<KlogGuestCommandAgentWorkspaceProvenanceV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_bytes(out, 0, &self.run_id.0);
        write_bytes(out, 16, self.source_generation.as_bytes());
        write_bytes(out, 48, self.challenge_digest.as_bytes());
        write_bytes(out, 80, self.broker_image_digest.as_bytes());
        write_u64_le(out, 112, self.command_seq);
        write_u32_le(out, 120, self.broker_pid);
        write_u32_le(out, 124, self.state_flags);
    }
}

impl sealed::Sealed for KlogGuestCodexTaskLifecycleV1 {}

impl KlogPod for KlogGuestCodexTaskLifecycleV1 {
    const BYTE_LEN: usize = mem::size_of::<KlogGuestCodexTaskLifecycleV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_bytes(out, 0, &self.run_id.0);
        write_bytes(out, 16, self.source_generation.as_bytes());
        write_bytes(out, 48, self.challenge_digest.as_bytes());
        write_u64_le(out, 80, self.command_seq);
        write_bytes(out, 88, &self.task_id.0);
        write_bytes(out, 104, &self.request_nonce.0);
        write_bytes(out, 120, self.command_digest.as_bytes());
        write_bytes(out, 152, self.response_digest.as_bytes());
        write_bytes(out, 184, self.previous_transition_receipt.as_bytes());
        write_bytes(out, 216, self.receipt_digest.as_bytes());
        write_u16_le(out, 248, self.transition);
        write_u16_le(out, 250, self.flags);
        write_u32_le(out, 252, self.reserved);
    }
}

impl sealed::Sealed for KlogGuestCodexAuthProjectionLifecycleV1 {}

impl KlogPod for KlogGuestCodexAuthProjectionLifecycleV1 {
    const BYTE_LEN: usize = mem::size_of::<KlogGuestCodexAuthProjectionLifecycleV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u16_le(out, 0, self.phase);
        write_u16_le(out, 2, self.reason);
        write_u32_le(out, 4, self.reserved);
        write_u64_le(out, 8, self.transition_sequence);
        write_bytes(out, 16, &self.run_id.0);
        write_bytes(out, 32, self.source_generation.as_bytes());
        write_bytes(out, 64, self.challenge_digest.as_bytes());
        write_bytes(out, 96, &self.task_id.0);
        write_bytes(out, 112, &self.turn_one_nonce.0);
        write_bytes(out, 128, self.qemu_start_digest.as_bytes());
        write_bytes(out, 160, self.endpoint_digest.as_bytes());
        write_bytes(out, 192, &self.projection_id.0);
        write_bytes(out, 208, self.auth_metadata_digest.as_bytes());
        write_bytes(out, 240, self.canonical_binding_digest.as_bytes());
    }
}

impl sealed::Sealed for MappingLeaseBoundV1 {}

impl KlogPod for MappingLeaseBoundV1 {
    const BYTE_LEN: usize = mem::size_of::<MappingLeaseBoundV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u16_le(out, 0, self.version);
        write_u16_le(out, 2, self.size);
        write_u32_le(out, 4, self.flags);
        write_u64_le(out, 8, self.lease_id);
        write_u64_le(out, 16, self.address_space_incarnation);
        write_u64_le(out, 24, self.mapping_epoch);
        write_u32_le(out, 32, self.range_count);
        write_u32_le(out, 36, self.span_count);
        write_bytes(out, 40, self.receipt_digest.as_bytes());
    }
}

impl sealed::Sealed for MappingLeaseInvalidatedV1 {}

impl KlogPod for MappingLeaseInvalidatedV1 {
    const BYTE_LEN: usize = mem::size_of::<MappingLeaseInvalidatedV1>();

    fn encode_le(&self, out: &mut [u8]) {
        zero_padding(out);
        write_u16_le(out, 0, self.version);
        write_u16_le(out, 2, self.size);
        write_u32_le(out, 4, self.flags);
        write_u64_le(out, 8, self.lease_id);
        write_u64_le(out, 16, self.address_space_incarnation);
        write_u64_le(out, 24, self.mapping_epoch);
        write_u32_le(out, 32, self.reason);
        write_u32_le(out, 36, self.reserved0);
        write_bytes(out, 40, self.receipt_digest.as_bytes());
    }
}

#[macro_export]
macro_rules! klog2_emit {
    ($ring:expr, $event:expr, $actor:expr, $entity:expr, $corr:expr, $aux:expr, $payload:expr) => {{
        let payload = $payload;
        $ring.emit_pod(
            $event as u32,
            $actor as u32,
            $entity as u32,
            $corr as u64,
            $aux as u64,
            &payload,
        )
    }};
}

#[macro_export]
macro_rules! klog2_proof {
    ($ring:expr, $event:expr, $actor:expr, $entity:expr, $corr:expr, $aux:expr, $payload:expr) => {
        $crate::klog2_emit!($ring, $event, $actor, $entity, $corr, $aux, $payload)
    };
}

#[macro_export]
macro_rules! klog2_diag {
    ($ring:expr, $event:expr, $actor:expr, $entity:expr, $corr:expr, $aux:expr, $payload:expr) => {
        $crate::klog2_emit!($ring, $event, $actor, $entity, $corr, $aux, $payload)
    };
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn hello_observation_round_trip_and_tamper_rejection() {
        let mut value = KlogHelloWorldProcessObservedV1 {
            spawn_trace_id: abi::spawn::SPAWN_TRACE_STDOUT_SINK_BINDING_REQUIRED | 9,
            spawn_req_seq: 7,
            pid: (1 << abi::proc::PID_INDEX_BITS_V1) | 7,
            image_digest: Digest256::from_bytes([3; 32]),
            exit_status: -2,
            output_len: 3,
            ..Default::default()
        };
        value.output[..3].copy_from_slice(&[0, 255, 42]);
        value.output_digest = hello_world_observation_digest_v1(&value).unwrap();
        let mut encoded = [0; 608];
        value.encode_le(&mut encoded);
        assert_eq!(decode_hello_world_observation_v1(&encoded), Some(value));
        // Every field, including terminal status, identity and unused tail, is checked.
        for offset in [0, 2, 4, 8, 16, 24, 28, 32, 64, 96, 99, 607] {
            let mut corrupt = encoded;
            corrupt[offset] ^= 1;
            assert!(
                decode_hello_world_observation_v1(&corrupt).is_none(),
                "offset {offset}"
            );
        }
        assert!(decode_hello_world_observation_v1(&encoded[..607]).is_none());
        value.output_len = 513;
        assert!(hello_world_observation_digest_v1(&value).is_none());
        assert!(!abi::klog2::hello_world_observation_shape_valid_v1(&value));
    }
    use abi::klog2::{ArtifactAckV1, GateVerdictCode, KlogEventId, KlogGateVerdict};
    use abi::proof::{Correlation128, Digest256, TraceId128};
    use core::sync::atomic::{AtomicU64, Ordering};

    struct AtomicTestClock(AtomicU64);

    impl KlogClock for AtomicTestClock {
        fn counter(&self) -> u64 {
            self.0.load(Ordering::Relaxed)
        }
    }

    fn emit_gate_verdicts_until_frozen(ring: &mut KlogRing<'_>) {
        let payload = KlogGateVerdict {
            gate_id: 7,
            verdict: GateVerdictCode::Pass as u16,
            blocker_code: 0,
            missing_edge_count: 0,
            trace_loss_count: 0,
        };
        for _ in 0..4 {
            ring.emit_pod(
                KlogEventId::GateVerdict as u32,
                ActorId::DisplayOS as u32,
                12,
                99,
                0,
                &payload,
            )
            .expect("emit");
        }
    }

    #[test]
    fn emits_v2_full_correlation128_and_monotonic_counter_delta() {
        let clock = AtomicTestClock(AtomicU64::new(1_000));
        let mut buf = KlogAlignedBuffer::<512>::zeroed();
        let mut ring = KlogRing::init_v2_with_clock(
            buf.as_mut_slice(),
            1,
            KlogProducerKind::DisplayOS,
            &clock,
        )
        .expect("init ring");
        let payload = KlogGateVerdict {
            gate_id: 7,
            verdict: GateVerdictCode::Pass as u16,
            blocker_code: 0,
            missing_edge_count: 0,
            trace_loss_count: 0,
        };
        let correlation = Correlation128::from_u128(0x1122_3344_5566_7788_99aa_bbcc_ddee_ff00);

        clock.0.store(1_125, Ordering::Relaxed);
        ring.emit_pod_v2(
            KlogEventId::GateVerdict as u32,
            ActorId::DisplayOS as u32,
            12,
            correlation,
            0,
            &payload,
        )
        .expect("emit");

        let committed = ring.committed_bytes();
        assert_eq!(read_u64_le(committed, 24), 1_000);
        let event_offset = mem::size_of::<KlogChunkHeader>();
        assert_eq!(read_u64_le(committed, event_offset + 8), 1);
        assert_eq!(read_u64_le(committed, event_offset + 16), 125);
        assert_eq!(
            &committed[event_offset + 32..event_offset + 48],
            &correlation.0
        );
    }

    #[test]
    fn proof_overflow_records_rotation_boundary_loss() {
        let mut buf = KlogAlignedBuffer::<320>::zeroed();
        let mut ring = KlogRing::init(buf.as_mut_slice(), 1, KlogProducerKind::DisplayOS, 0)
            .expect("init ring");
        let payload = KlogGateVerdict {
            gate_id: 7,
            verdict: GateVerdictCode::Pass as u16,
            blocker_code: 0,
            missing_edge_count: 0,
            trace_loss_count: 0,
        };

        assert!(
            ring.emit_pod(
                KlogEventId::GateVerdict as u32,
                ActorId::DisplayOS as u32,
                12,
                99,
                0,
                &payload,
            )
            .is_ok()
        );
        assert!(
            ring.emit_pod(
                KlogEventId::GateVerdict as u32,
                ActorId::DisplayOS as u32,
                12,
                99,
                0,
                &payload,
            )
            .is_ok()
        );
        assert!(
            ring.emit_pod(
                KlogEventId::GateVerdict as u32,
                ActorId::DisplayOS as u32,
                12,
                99,
                0,
                &payload,
            )
            .is_ok()
        );
        assert!(
            ring.emit_pod(
                KlogEventId::GateVerdict as u32,
                ActorId::DisplayOS as u32,
                12,
                99,
                0,
                &payload,
            )
            .is_ok()
        );
        assert!(
            ring.emit_pod(
                KlogEventId::GateVerdict as u32,
                ActorId::DisplayOS as u32,
                12,
                99,
                0,
                &payload,
            )
            .is_ok()
        );
        assert_eq!(ring.chunk_seq(), 1);
        assert!(ring.dropped_proof() > 0);
        let committed = ring.committed_bytes();
        let mut offset = mem::size_of::<KlogChunkHeader>();
        let mut boundary_lost_bytes = None;
        while offset + mem::size_of::<KlogEventHeader>() <= committed.len() {
            let event_id = abi::klog2::event_id_from_schema_event(read_u32_le(committed, offset));
            let payload_len = read_u16_le(committed, offset + 32) as usize;
            if event_id == KlogEventId::RingSnapshotBoundary as u32 {
                boundary_lost_bytes = Some(read_u32_le(
                    committed,
                    offset + mem::size_of::<KlogEventHeader>() + 24,
                ));
                break;
            }
            let total = align_up(mem::size_of::<KlogEventHeader>() + payload_len, 8);
            offset += total;
        }
        assert!(boundary_lost_bytes.is_some());
        assert!(boundary_lost_bytes.unwrap() > 0);
    }

    #[test]
    fn rotation_freezes_undrained_chunk_until_ack() {
        let mut buf = KlogAlignedBuffer::<304>::zeroed();
        let mut frozen = [0u8; 608];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buf.as_mut_slice(),
            &mut frozen,
            304,
            1,
            KlogProducerKind::DisplayOS,
            0,
        )
        .expect("init ring");
        let payload = KlogGateVerdict {
            gate_id: 7,
            verdict: GateVerdictCode::Pass as u16,
            blocker_code: 0,
            missing_edge_count: 0,
            trace_loss_count: 0,
        };

        for index in 0..4 {
            assert_eq!(
                ring.can_emit_pod_without_chunk_rotation::<KlogGateVerdict>(),
                index < 3,
                "the third event fits exactly; the fourth requires rotation"
            );
            ring.emit_pod(
                KlogEventId::GateVerdict as u32,
                ActorId::DisplayOS as u32,
                12,
                99,
                0,
                &payload,
            )
            .expect("emit");
        }

        assert_eq!(ring.chunk_seq(), 1);
        assert_eq!(ring.dropped_proof(), 0);
        assert_eq!(ring.frozen_chunk_count(), 1);
        let snapshot = ring.frozen_chunk_snapshot(0).expect("frozen snapshot");
        assert_eq!(snapshot.chunk_seq, 0);
        assert_eq!(snapshot.committed_offset, 304);
        assert_eq!(snapshot.event_count, 3);

        let frozen_bytes = ring.frozen_chunk_bytes(0).expect("frozen bytes");
        assert_eq!(&frozen_bytes[0..4], &KLOG2_MAGIC);
        assert_eq!(read_u64_le(frozen_bytes, 8), 0);
        assert_eq!(read_u32_le(frozen_bytes, 36), 304);
        assert_eq!(read_u32_le(frozen_bytes, 40), 3);

        assert!(ring.ack_consumer_cursor(KlogConsumerAck {
            chunk_seq: snapshot.chunk_seq,
            committed_offset: snapshot.committed_offset,
        }));
        assert_eq!(ring.frozen_chunk_count(), 0);
        assert!(ring.frozen_chunk_snapshot(0).is_none());
    }

    #[test]
    fn artifact_chunk_generation_does_not_advance_consumer_cursor() {
        let mut buf = KlogAlignedBuffer::<320>::zeroed();
        let mut frozen = [0u8; 640];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buf.as_mut_slice(),
            &mut frozen,
            320,
            1,
            KlogProducerKind::DisplayOS,
            0,
        )
        .expect("init ring");
        emit_gate_verdicts_until_frozen(&mut ring);

        let before = ring.frozen_chunk_snapshot(0).expect("frozen snapshot");
        let (digest, committed_offset) = ring
            .artifact_chunk_digest_for_seq(before.chunk_seq)
            .expect("artifact digest");
        assert_ne!(digest, [0; 32]);
        assert_eq!(committed_offset, before.committed_offset);

        let after = ring.frozen_chunk_snapshot(0).expect("frozen snapshot");
        assert_eq!(after.observed_drain_offset, before.observed_drain_offset);
        assert_eq!(ring.frozen_chunk_count(), 1);
    }

    #[test]
    fn artifact_stream_status_and_publish_frame_cover_active_and_frozen_chunks() {
        let mut buf = KlogAlignedBuffer::<320>::zeroed();
        let mut frozen = [0u8; 640];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buf.as_mut_slice(),
            &mut frozen,
            320,
            1,
            KlogProducerKind::DisplayOS,
            0,
        )
        .expect("init ring");
        emit_gate_verdicts_until_frozen(&mut ring);

        let status = ring.artifact_stream_status();
        assert_eq!(status.producer_id, 1);
        assert_eq!(status.producer_kind, KlogProducerKind::DisplayOS as u16);
        assert_eq!(status.active_chunk_seq, ring.chunk_seq());
        assert_eq!(status.frozen_chunk_count, 1);
        assert!(!status.complete);

        let stream_id = TraceId128::from_bytes([0x44; 16]);
        let frozen_snapshot = ring.frozen_chunk_snapshot(0).expect("frozen snapshot");
        let frozen_frame = ring
            .artifact_publish_frame(stream_id, status.producer_id, frozen_snapshot.chunk_seq)
            .expect("frozen frame");
        let (frozen_digest, frozen_committed_offset) = ring
            .artifact_chunk_digest_for_seq(frozen_snapshot.chunk_seq)
            .expect("frozen digest");
        assert_eq!(frozen_frame.stream_id, stream_id);
        assert_eq!(frozen_frame.producer_id, 1);
        assert_eq!(frozen_frame.chunk_seq, frozen_snapshot.chunk_seq);
        assert_eq!(frozen_frame.total_len, frozen_committed_offset);
        assert_eq!(
            frozen_frame.payload_digest,
            Digest256::from_bytes(frozen_digest)
        );

        let active_frame = ring
            .artifact_publish_frame(stream_id, status.producer_id, status.active_chunk_seq)
            .expect("active frame");
        let (active_digest, active_committed_offset) = ring
            .artifact_chunk_digest_for_seq(status.active_chunk_seq)
            .expect("active digest");
        assert_eq!(active_frame.stream_id, stream_id);
        assert_eq!(active_frame.producer_id, 1);
        assert_eq!(active_frame.chunk_seq, status.active_chunk_seq);
        assert_eq!(active_frame.total_len, active_committed_offset);
        assert_eq!(
            active_frame.payload_digest,
            Digest256::from_bytes(active_digest)
        );
    }

    #[test]
    fn artifact_snapshot_active_publish_frame_tracks_later_committed_offset_and_digest() {
        let mut buf = KlogAlignedBuffer::<1024>::zeroed();
        let mut ring = KlogRing::init_v2(buf.as_mut_slice(), 1, KlogProducerKind::DisplayOS, 0)
            .expect("init ring");
        let stream_id = TraceId128::from_bytes([0x44; 16]);
        let payload = KlogGateVerdict {
            gate_id: 7,
            verdict: GateVerdictCode::Pass as u16,
            blocker_code: 0,
            missing_edge_count: 0,
            trace_loss_count: 0,
        };
        ring.emit_pod(
            KlogEventId::GateVerdict as u32,
            ActorId::DisplayOS as u32,
            12,
            99,
            0,
            &payload,
        )
        .expect("emit first edge");
        let first = ring
            .artifact_publish_frame(stream_id, 1, ring.chunk_seq())
            .expect("first active frame");

        ring.emit_pod(
            KlogEventId::GateVerdict as u32,
            ActorId::DisplayOS as u32,
            12,
            100,
            0,
            &payload,
        )
        .expect("emit later edge");
        let later = ring
            .artifact_publish_frame(stream_id, 1, first.chunk_seq)
            .expect("later active frame");

        assert_eq!(later.chunk_seq, first.chunk_seq);
        assert!(later.total_len > first.total_len);
        assert_ne!(later.payload_digest, first.payload_digest);
    }

    #[test]
    fn artifact_proof_loss_cannot_complete_after_ack_of_surviving_bytes() {
        for frozen_bytes in [0, 640] {
            let mut backing = KlogAlignedBuffer::<320>::zeroed();
            let mut frozen = [0u8; 640];
            let mut ring = if frozen_bytes == 0 {
                KlogRing::init_v2(backing.as_mut_slice(), 1, KlogProducerKind::DisplayOS, 0)
            } else {
                KlogRing::init_v2_with_frozen_chunks(
                    backing.as_mut_slice(),
                    &mut frozen[..frozen_bytes],
                    320,
                    1,
                    KlogProducerKind::DisplayOS,
                    0,
                )
            }
            .expect("ring");
            let payload = KlogGateVerdict::default();
            for _ in 0..16 {
                let _ = ring.emit_pod(KlogEventId::GateVerdict as u32, 1, 0, 0, 0, &payload);
                if ring.dropped_proof() != 0 {
                    break;
                }
            }
            assert!(ring.dropped_proof() > 0, "exercise actual rotation loss");
            let before_frozen = ring.frozen_chunk_count();
            let stream_id = TraceId128::from_bytes([0x44; 16]);
            let (digest, committed_offset) = ring
                .artifact_chunk_digest_for_seq(ring.chunk_seq())
                .expect("surviving active bytes");
            let ack_result = ring.artifact_accept_host_ack(
                ArtifactAckV1 {
                    stream_id,
                    producer_id: 1,
                    chunk_seq: ring.chunk_seq(),
                    committed_offset,
                    payload_digest: Digest256::from_bytes(digest),
                    host_commit_seq: 1,
                },
                stream_id,
                1,
            );
            let status = ring.artifact_stream_status();
            assert!(
                !status.complete,
                "ACK of survivors cannot repair lost proof"
            );
            assert!(status.invalidated);
            assert_eq!(status.invalidation_reason.as_str(), "proof_data_loss");
            assert_eq!(ack_result, Err(KlogArtifactAckError::StreamInvalidated));
            assert_eq!(status.last_host_commit_seq, 0);
            assert_eq!(ring.frozen_chunk_count(), before_frozen);

            // Exercise the cursor primitive without adding a caller to the
            // retired diagnostic setter. Neither operation resets loss state.
            assert!(ring.ack_consumer_cursor(KlogConsumerAck {
                chunk_seq: ring.chunk_seq(),
                committed_offset,
            }));
            ring.invalidate_artifact_stream(KlogArtifactStreamInvalidationReason::None);
            assert!(!ring.artifact_stream_status().complete);
            assert!(ring.artifact_stream_status().invalidated);
        }
    }

    #[test]
    fn artifact_proof_loss_on_raw_ring_full_preserves_first_reason() {
        for prior in [
            KlogArtifactStreamInvalidationReason::None,
            KlogArtifactStreamInvalidationReason::MappingLeaseProjectionLost,
        ] {
            let mut backing = KlogAlignedBuffer::<320>::zeroed();
            let mut ring =
                KlogRing::init(backing.as_mut_slice(), 1, KlogProducerKind::DisplayOS, 0)
                    .expect("ring");
            ring.invalidate_artifact_stream(prior);
            let payload = [0u8; 320];
            let result = unsafe {
                ring.emit_raw(KlogRawEventInput {
                    event_id: KlogEventId::GateVerdict as u32,
                    meta: 0,
                    actor_id: 1,
                    entity_id: 0,
                    correlation_id: 0,
                    aux: 0,
                    payload_ptr: payload.as_ptr(),
                    payload_len: payload.len() as u16,
                })
            };
            assert_eq!(result, Err(KlogEmitError::RingFull));
            let status = ring.artifact_stream_status();
            assert_eq!(status.dropped_proof, 1);
            assert!(!status.complete);
            assert!(status.invalidated);
            assert_eq!(
                status.invalidation_reason.as_str(),
                if prior.is_invalidated() {
                    prior.as_str()
                } else {
                    "proof_data_loss"
                }
            );
        }
    }

    #[test]
    fn artifact_proof_loss_after_completion_survives_missing_loss_event_space() {
        let mut backing = KlogAlignedBuffer::<64>::zeroed();
        let mut ring = KlogRing::init(backing.as_mut_slice(), 1, KlogProducerKind::DisplayOS, 0)
            .expect("header-only ring");
        let stream_id = TraceId128::from_bytes([0x44; 16]);
        let (digest, committed_offset) = ring.artifact_chunk_digest_for_seq(0).expect("header");
        let ack = ArtifactAckV1 {
            stream_id,
            producer_id: 1,
            chunk_seq: 0,
            committed_offset,
            payload_digest: Digest256::from_bytes(digest),
            host_commit_seq: 1,
        };
        ring.artifact_accept_host_ack(ack, stream_id, 1)
            .expect("initial ACK");
        assert!(ring.artifact_stream_status().complete);
        assert_eq!(
            ring.emit_pod(
                KlogEventId::GateVerdict as u32,
                1,
                0,
                0,
                0,
                &KlogGateVerdict::default()
            ),
            Err(KlogEmitError::RingFull)
        );
        let after = ring.artifact_stream_status();
        assert_eq!(
            after.active_event_count, 0,
            "no room for even the loss event"
        );
        assert_eq!(after.dropped_proof, 1);
        assert!(!after.complete);
        assert_eq!(
            after.invalidation_reason,
            KlogArtifactStreamInvalidationReason::ProofDataLoss
        );
        assert_eq!(after.last_host_commit_seq, 1);
        assert_eq!(
            ring.artifact_accept_host_ack(
                ArtifactAckV1 {
                    host_commit_seq: 2,
                    ..ack
                },
                stream_id,
                1
            ),
            Err(KlogArtifactAckError::StreamInvalidated)
        );
    }

    #[test]
    fn artifact_proof_loss_policy_keeps_diagnostic_drop_counter_only() {
        let mut backing = KlogAlignedBuffer::<64>::zeroed();
        let mut ring = KlogRing::init(backing.as_mut_slice(), 1, KlogProducerKind::DisplayOS, 0)
            .expect("header-only ring");
        assert_eq!(
            event_class_of(KlogEventId::BootStage as u32),
            EventClass::Diagnostic
        );
        assert_eq!(
            ring.emit_pod(
                KlogEventId::BootStage as u32,
                1,
                0,
                0,
                0,
                &KlogGateVerdict::default()
            ),
            Err(KlogEmitError::RingFull)
        );
        let status = ring.artifact_stream_status();
        assert_eq!(status.dropped_diag, 1);
        assert_eq!(status.dropped_proof, 0);
        assert!(!status.invalidated);
    }

    #[test]
    fn artifact_stream_status_requires_digest_bound_host_ack_before_complete() {
        let mut buf = KlogAlignedBuffer::<2048>::zeroed();
        let mut frozen = [0u8; 4096];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buf.as_mut_slice(),
            &mut frozen,
            2048,
            1,
            KlogProducerKind::DisplayOS,
            0,
        )
        .expect("init ring");

        let initial = ring.artifact_stream_status();
        assert!(!initial.complete);
        assert_eq!(initial.last_host_commit_seq, 0);
        assert!(!initial.invalidated);

        let payload = KlogGateVerdict {
            gate_id: 7,
            verdict: GateVerdictCode::Pass as u16,
            blocker_code: 0,
            missing_edge_count: 0,
            trace_loss_count: 0,
        };
        ring.emit_pod(
            KlogEventId::GateVerdict as u32,
            ActorId::DisplayOS as u32,
            12,
            99,
            0,
            &payload,
        )
        .expect("emit");
        let emitted_without_ack = ring.artifact_stream_status();
        assert!(!emitted_without_ack.complete);
        assert_eq!(emitted_without_ack.frozen_chunk_count, 0);

        let snapshot = ring
            .freeze_current_chunk_for_artifact_snapshot()
            .expect("snapshot");
        let frozen_without_ack = ring.artifact_stream_status();
        assert!(!frozen_without_ack.complete);
        assert_eq!(frozen_without_ack.frozen_chunk_count, 1);

        let stream_id = TraceId128::from_bytes([0x44; 16]);
        let (digest, committed_offset) = ring
            .artifact_chunk_digest_for_seq(snapshot.chunk_seq)
            .expect("digest");
        ring.artifact_accept_host_ack(
            ArtifactAckV1 {
                stream_id,
                producer_id: 1,
                chunk_seq: snapshot.chunk_seq,
                committed_offset,
                host_commit_seq: 1,
                payload_digest: Digest256::from_bytes(digest),
            },
            stream_id,
            1,
        )
        .expect("ack");

        let accepted = ring.artifact_stream_status();
        assert!(accepted.complete);
        assert_eq!(accepted.last_host_commit_seq, 1);
        assert_eq!(accepted.frozen_chunk_count, 0);
        assert!(!accepted.invalidated);
    }

    #[test]
    fn artifact_stream_status_reopens_after_new_active_event_until_current_ack() {
        let mut buf = KlogAlignedBuffer::<2048>::zeroed();
        let mut frozen = [0u8; 4096];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buf.as_mut_slice(),
            &mut frozen,
            2048,
            1,
            KlogProducerKind::DisplayOS,
            0,
        )
        .expect("init ring");
        let payload = KlogGateVerdict {
            gate_id: 7,
            verdict: GateVerdictCode::Pass as u16,
            blocker_code: 0,
            missing_edge_count: 0,
            trace_loss_count: 0,
        };
        ring.emit_pod(
            KlogEventId::GateVerdict as u32,
            ActorId::DisplayOS as u32,
            12,
            99,
            0,
            &payload,
        )
        .expect("emit");
        let snapshot = ring
            .freeze_current_chunk_for_artifact_snapshot()
            .expect("snapshot");
        let stream_id = TraceId128::from_bytes([0x44; 16]);
        let (frozen_digest, frozen_committed_offset) = ring
            .artifact_chunk_digest_for_seq(snapshot.chunk_seq)
            .expect("frozen digest");
        ring.artifact_accept_host_ack(
            ArtifactAckV1 {
                stream_id,
                producer_id: 1,
                chunk_seq: snapshot.chunk_seq,
                committed_offset: frozen_committed_offset,
                host_commit_seq: 1,
                payload_digest: Digest256::from_bytes(frozen_digest),
            },
            stream_id,
            1,
        )
        .expect("frozen ack");
        assert!(ring.artifact_stream_status().complete);

        ring.emit_pod(
            KlogEventId::GateVerdict as u32,
            ActorId::DisplayOS as u32,
            12,
            100,
            0,
            &payload,
        )
        .expect("emit after ack");
        let reopened = ring.artifact_stream_status();
        assert!(!reopened.complete);
        assert_eq!(reopened.frozen_chunk_count, 0);
        assert_eq!(reopened.last_host_commit_seq, 1);

        let active_chunk_seq = ring.chunk_seq();
        let (active_digest, active_committed_offset) = ring
            .artifact_chunk_digest_for_seq(active_chunk_seq)
            .expect("active digest");
        ring.artifact_accept_host_ack(
            ArtifactAckV1 {
                stream_id,
                producer_id: 1,
                chunk_seq: active_chunk_seq,
                committed_offset: active_committed_offset,
                host_commit_seq: 2,
                payload_digest: Digest256::from_bytes(active_digest),
            },
            stream_id,
            1,
        )
        .expect("active ack");
        let active_acked = ring.artifact_stream_status();
        assert!(active_acked.complete);
        assert_eq!(active_acked.active_chunk_seq, active_chunk_seq);
        assert_eq!(
            active_acked.active_committed_offset,
            active_committed_offset
        );
        assert_eq!(active_acked.last_host_commit_seq, 2);
    }

    #[test]
    fn artifact_snapshot_freezes_active_chunk_until_digest_bound_ack() {
        let mut buf = KlogAlignedBuffer::<2048>::zeroed();
        let mut frozen = [0u8; 4096];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buf.as_mut_slice(),
            &mut frozen,
            2048,
            1,
            KlogProducerKind::DisplayOS,
            0,
        )
        .expect("init ring");
        let payload = KlogGateVerdict {
            gate_id: 7,
            verdict: GateVerdictCode::Pass as u16,
            blocker_code: 0,
            missing_edge_count: 0,
            trace_loss_count: 0,
        };
        ring.emit_pod(
            KlogEventId::GateVerdict as u32,
            ActorId::DisplayOS as u32,
            12,
            99,
            0,
            &payload,
        )
        .expect("emit");
        assert_eq!(ring.chunk_seq(), 0);
        assert_eq!(ring.frozen_chunk_count(), 0);

        let snapshot = ring
            .freeze_current_chunk_for_artifact_snapshot()
            .expect("snapshot");
        assert_eq!(snapshot.chunk_seq, 0);
        assert_eq!(ring.chunk_seq(), 1);
        assert_eq!(ring.frozen_chunk_count(), 1);
        let (digest, committed_offset) = ring
            .artifact_chunk_digest_for_seq(snapshot.chunk_seq)
            .expect("digest");
        assert_eq!(committed_offset, snapshot.committed_offset);

        ring.artifact_accept_host_ack(
            ArtifactAckV1 {
                stream_id: TraceId128::from_bytes([0x44; 16]),
                producer_id: 1,
                chunk_seq: snapshot.chunk_seq,
                committed_offset,
                host_commit_seq: 1,
                payload_digest: Digest256::from_bytes(digest),
            },
            TraceId128::from_bytes([0x44; 16]),
            1,
        )
        .expect("ack");
        assert_eq!(ring.frozen_chunk_count(), 0);
    }

    #[test]
    fn artifact_snapshot_ready_waits_for_a_frozen_slot_and_returns_after_the_host_ack() {
        let mut buf = KlogAlignedBuffer::<2048>::zeroed();
        let mut frozen = [0u8; 2048];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buf.as_mut_slice(),
            &mut frozen,
            2048,
            1,
            KlogProducerKind::DisplayOS,
            0,
        )
        .expect("init ring");
        let payload = KlogGateVerdict {
            gate_id: 7,
            verdict: GateVerdictCode::Pass as u16,
            blocker_code: 0,
            missing_edge_count: 0,
            trace_loss_count: 0,
        };
        let emit = |ring: &mut KlogRing<'_>| {
            ring.emit_pod(
                KlogEventId::GateVerdict as u32,
                ActorId::DisplayOS as u32,
                12,
                99,
                0,
                &payload,
            )
        };
        emit(&mut ring).expect("emit");
        // A free slot: a replay can freeze and publish its snapshot.
        assert!(ring.artifact_snapshot_ready(false));
        // A completed stream takes no further replay.
        assert!(!ring.artifact_snapshot_ready(true));

        let snapshot = ring
            .freeze_current_chunk_for_artifact_snapshot()
            .expect("snapshot");
        emit(&mut ring).expect("emit");
        // The only slot is held for the host ACK and the active chunk holds
        // undrained bytes: a replay emitted now could not be published.
        assert!(ring.artifact_snapshot_freeze_blocked_by_backpressure());
        assert!(!ring.artifact_snapshot_ready(false));

        // The host ACK frees the slot: the replay may run again.
        let (digest, committed_offset) = ring
            .artifact_chunk_digest_for_seq(snapshot.chunk_seq)
            .expect("digest");
        ring.artifact_accept_host_ack(
            ArtifactAckV1 {
                stream_id: TraceId128::from_bytes([0x44; 16]),
                producer_id: 1,
                chunk_seq: snapshot.chunk_seq,
                committed_offset,
                host_commit_seq: 1,
                payload_digest: Digest256::from_bytes(digest),
            },
            TraceId128::from_bytes([0x44; 16]),
            1,
        )
        .expect("ack");
        assert!(ring.artifact_snapshot_ready(false));
    }

    #[test]
    fn re_emitting_while_no_snapshot_can_be_frozen_overwrites_unacknowledged_proof() {
        // The failure `artifact_snapshot_ready` lets a replay avoid: with the
        // frozen slot held for the host, filling the active chunk rotates it
        // over bytes the host never received.
        let mut buf = KlogAlignedBuffer::<2048>::zeroed();
        let mut frozen = [0u8; 2048];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buf.as_mut_slice(),
            &mut frozen,
            2048,
            1,
            KlogProducerKind::DisplayOS,
            0,
        )
        .expect("init ring");
        let payload = KlogGateVerdict {
            gate_id: 7,
            verdict: GateVerdictCode::Pass as u16,
            blocker_code: 0,
            missing_edge_count: 0,
            trace_loss_count: 0,
        };
        ring.emit_pod(
            KlogEventId::GateVerdict as u32,
            ActorId::DisplayOS as u32,
            12,
            99,
            0,
            &payload,
        )
        .expect("emit");
        ring.freeze_current_chunk_for_artifact_snapshot()
            .expect("snapshot");
        let mut repeats = 0;
        while !ring.artifact_stream_status().invalidated && repeats < 256 {
            let _ = ring.emit_pod(
                KlogEventId::GateVerdict as u32,
                ActorId::DisplayOS as u32,
                12,
                99,
                0,
                &payload,
            );
            repeats += 1;
        }
        assert_eq!(
            ring.artifact_stream_status().invalidation_reason,
            KlogArtifactStreamInvalidationReason::ProofDataLoss
        );
        assert!(!ring.artifact_snapshot_ready(false));
    }

    #[test]
    fn artifact_snapshot_positive_publish_and_ack_with_free_slot() {
        let mut buf = KlogAlignedBuffer::<2048>::zeroed();
        let mut frozen = [0u8; 4096];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buf.as_mut_slice(),
            &mut frozen,
            2048,
            1,
            KlogProducerKind::DisplayOS,
            0,
        )
        .expect("init ring");
        let payload = KlogGateVerdict {
            gate_id: 7,
            verdict: GateVerdictCode::Pass as u16,
            blocker_code: 0,
            missing_edge_count: 0,
            trace_loss_count: 0,
        };
        ring.emit_pod(
            KlogEventId::GateVerdict as u32,
            ActorId::DisplayOS as u32,
            12,
            99,
            0,
            &payload,
        )
        .expect("emit");

        assert!(!ring.artifact_snapshot_freeze_blocked_by_backpressure());
        let snapshot = ring
            .freeze_current_chunk_for_artifact_snapshot()
            .expect("snapshot");
        let stream_id = TraceId128::from_bytes([0x44; 16]);
        let frame = ring
            .artifact_publish_frame(stream_id, 1, snapshot.chunk_seq)
            .expect("frame");
        let (digest, committed_offset) = ring
            .artifact_chunk_digest_for_seq(snapshot.chunk_seq)
            .expect("digest");

        assert_eq!(frame.chunk_seq, snapshot.chunk_seq);
        assert_eq!(frame.total_len, committed_offset);
        assert_eq!(frame.payload_digest, Digest256::from_bytes(digest));
        ring.artifact_accept_host_ack(
            ArtifactAckV1 {
                stream_id,
                producer_id: 1,
                chunk_seq: snapshot.chunk_seq,
                committed_offset,
                payload_digest: Digest256::from_bytes(digest),
                host_commit_seq: 1,
            },
            stream_id,
            1,
        )
        .expect("ack");
        assert!(ring.artifact_stream_status().complete);
    }

    #[test]
    fn artifact_snapshot_backpressure_does_not_advance_chunk_and_invalidates_status() {
        let mut buf = KlogAlignedBuffer::<2048>::zeroed();
        let mut frozen = [0u8; 2048];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buf.as_mut_slice(),
            &mut frozen,
            2048,
            1,
            KlogProducerKind::DisplayOS,
            0,
        )
        .expect("init ring");
        let payload = KlogGateVerdict {
            gate_id: 7,
            verdict: GateVerdictCode::Pass as u16,
            blocker_code: 0,
            missing_edge_count: 0,
            trace_loss_count: 0,
        };
        ring.emit_pod(
            KlogEventId::GateVerdict as u32,
            ActorId::DisplayOS as u32,
            12,
            99,
            0,
            &payload,
        )
        .expect("emit");
        let first = ring
            .freeze_current_chunk_for_artifact_snapshot()
            .expect("first snapshot");
        assert_eq!(first.chunk_seq, 0);
        assert_eq!(ring.frozen_chunk_count(), 1);

        ring.emit_pod(
            KlogEventId::GateVerdict as u32,
            ActorId::DisplayOS as u32,
            12,
            100,
            0,
            &payload,
        )
        .expect("emit active");
        let before_chunk_seq = ring.chunk_seq();
        assert!(ring.artifact_snapshot_freeze_blocked_by_backpressure());
        assert!(ring.freeze_current_chunk_for_artifact_snapshot().is_none());
        assert_eq!(ring.chunk_seq(), before_chunk_seq);
        assert_eq!(ring.frozen_chunk_count(), 1);

        let invalidation_event_emitted = ring.invalidate_artifact_stream_with_event_if_space(
            TraceId128::from_bytes([0x44; 16]),
            ActorId::DisplayOS as u32,
            1,
            KlogArtifactStreamInvalidationReason::FrozenSlotBackpressure,
        );
        assert!(invalidation_event_emitted);
        let status = ring.artifact_stream_status();
        assert!(!status.complete);
        assert!(status.invalidated);
        assert_eq!(
            status.invalidation_reason,
            KlogArtifactStreamInvalidationReason::FrozenSlotBackpressure
        );
        assert_eq!(
            status.invalidation_reason.as_str(),
            "frozen_slot_backpressure"
        );

        let committed = ring.committed_bytes();
        let mut offset = mem::size_of::<KlogChunkHeader>();
        let mut invalidated_event_seen = false;
        while offset + mem::size_of::<KlogEventHeaderV2>() <= committed.len() {
            let event_id = abi::klog2::event_id_from_schema_event(read_u32_le(committed, offset));
            let payload_len = read_u16_le(committed, offset + 48) as usize;
            if event_id == KlogEventId::ArtifactStreamInvalidated as u32 {
                invalidated_event_seen = true;
                break;
            }
            let total = align_up(mem::size_of::<KlogEventHeaderV2>() + payload_len, 8);
            offset += total;
        }
        assert!(invalidated_event_seen);
    }

    #[test]
    fn artifact_ack_wrong_digest_does_not_advance_consumer_cursor() {
        let mut buf = KlogAlignedBuffer::<320>::zeroed();
        let mut frozen = [0u8; 640];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buf.as_mut_slice(),
            &mut frozen,
            320,
            1,
            KlogProducerKind::DisplayOS,
            0,
        )
        .expect("init ring");
        emit_gate_verdicts_until_frozen(&mut ring);

        let stream_id = TraceId128::from_bytes([0x44; 16]);
        let snapshot = ring.frozen_chunk_snapshot(0).expect("frozen snapshot");
        let ack = ArtifactAckV1 {
            stream_id,
            producer_id: 1,
            chunk_seq: snapshot.chunk_seq,
            committed_offset: snapshot.committed_offset,
            payload_digest: Digest256::from_bytes([0xff; 32]),
            host_commit_seq: 1,
        };

        assert_eq!(
            ring.artifact_accept_host_ack(ack, stream_id, 1),
            Err(KlogArtifactAckError::DigestMismatch)
        );
        let after = ring.frozen_chunk_snapshot(0).expect("frozen snapshot");
        assert_eq!(after.observed_drain_offset, snapshot.observed_drain_offset);
        assert_eq!(ring.frozen_chunk_count(), 1);
    }

    #[test]
    fn artifact_ack_matching_digest_advances_consumer_cursor() {
        let mut buf = KlogAlignedBuffer::<320>::zeroed();
        let mut frozen = [0u8; 640];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buf.as_mut_slice(),
            &mut frozen,
            320,
            1,
            KlogProducerKind::DisplayOS,
            0,
        )
        .expect("init ring");
        emit_gate_verdicts_until_frozen(&mut ring);

        let stream_id = TraceId128::from_bytes([0x44; 16]);
        let snapshot = ring.frozen_chunk_snapshot(0).expect("frozen snapshot");
        let (digest, committed_offset) = ring
            .artifact_chunk_digest_for_seq(snapshot.chunk_seq)
            .expect("artifact digest");
        let ack = ArtifactAckV1 {
            stream_id,
            producer_id: 1,
            chunk_seq: snapshot.chunk_seq,
            committed_offset,
            payload_digest: Digest256::from_bytes(digest),
            host_commit_seq: 1,
        };

        let before_status = ring.artifact_stream_status();
        let before_frozen = ring.frozen_chunk_snapshot(0).unwrap();
        assert_eq!(ring.artifact_validate_host_ack(ack, stream_id, 1), Ok(()));
        assert_eq!(ring.artifact_validate_host_ack(ack, stream_id, 1), Ok(()));
        let mut wrong = ack;
        wrong.payload_digest.0[0] ^= 1;
        assert_eq!(
            ring.artifact_validate_host_ack(wrong, stream_id, 1),
            Err(KlogArtifactAckError::DigestMismatch)
        );
        assert_eq!(ring.artifact_stream_status(), before_status);
        assert_eq!(ring.frozen_chunk_snapshot(0), Some(before_frozen));
        assert_eq!(ring.frozen_chunk_count(), 1);
        assert_eq!(ring.artifact_accept_host_ack(ack, stream_id, 1), Ok(()));
        assert_eq!(ring.frozen_chunk_count(), 0);
        assert!(ring.frozen_chunk_snapshot(0).is_none());
    }

    #[test]
    fn artifact_ack_stale_host_commit_seq_is_rejected_after_acceptance() {
        let mut buf = KlogAlignedBuffer::<320>::zeroed();
        let mut frozen = [0u8; 640];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buf.as_mut_slice(),
            &mut frozen,
            320,
            1,
            KlogProducerKind::DisplayOS,
            0,
        )
        .expect("init ring");
        emit_gate_verdicts_until_frozen(&mut ring);

        let stream_id = TraceId128::from_bytes([0x44; 16]);
        let snapshot = ring.frozen_chunk_snapshot(0).expect("frozen snapshot");
        let (digest, committed_offset) = ring
            .artifact_chunk_digest_for_seq(snapshot.chunk_seq)
            .expect("artifact digest");
        let ack = ArtifactAckV1 {
            stream_id,
            producer_id: 1,
            chunk_seq: snapshot.chunk_seq,
            committed_offset,
            payload_digest: Digest256::from_bytes(digest),
            host_commit_seq: 8,
        };

        assert_eq!(ring.artifact_accept_host_ack(ack, stream_id, 1), Ok(()));
        let frozen_accepted_status = ring.artifact_stream_status();
        assert!(!frozen_accepted_status.complete);
        assert!(!frozen_accepted_status.invalidated);
        assert_eq!(frozen_accepted_status.invalidation_reason.as_str(), "none");
        assert_eq!(frozen_accepted_status.last_host_commit_seq, 8);

        let active_chunk_seq = ring.chunk_seq();
        let (active_digest, active_committed_offset) = ring
            .artifact_chunk_digest_for_seq(active_chunk_seq)
            .expect("active artifact digest");
        let active_ack = ArtifactAckV1 {
            stream_id,
            producer_id: 1,
            chunk_seq: active_chunk_seq,
            committed_offset: active_committed_offset,
            payload_digest: Digest256::from_bytes(active_digest),
            host_commit_seq: 9,
        };
        assert_eq!(
            ring.artifact_accept_host_ack(active_ack, stream_id, 1),
            Ok(())
        );
        let accepted_status = ring.artifact_stream_status();
        assert!(accepted_status.complete);
        assert!(!accepted_status.invalidated);
        assert_eq!(accepted_status.invalidation_reason.as_str(), "none");
        assert_eq!(accepted_status.last_host_commit_seq, 9);

        assert_eq!(
            ring.artifact_accept_host_ack(ack, stream_id, 1),
            Err(KlogArtifactAckError::HostCommitSeqReplay)
        );
        let replay_status = ring.artifact_stream_status();
        assert!(!replay_status.complete);
        assert!(replay_status.invalidated);
        assert_eq!(
            replay_status.invalidation_reason,
            KlogArtifactStreamInvalidationReason::HostCommitSeqReplay
        );
        assert_eq!(
            replay_status.invalidation_reason.as_str(),
            "host_commit_seq_replay"
        );
        assert_eq!(replay_status.last_host_commit_seq, 9);
        assert_eq!(
            ring.artifact_accept_host_ack(ack, stream_id, 1),
            Err(KlogArtifactAckError::StreamInvalidated)
        );
    }

    #[test]
    fn rotation_loss_is_visible_when_frozen_pool_is_full() {
        let mut buf = KlogAlignedBuffer::<320>::zeroed();
        let mut frozen = [0u8; 320];
        let mut ring = KlogRing::init_v2_with_frozen_chunks(
            buf.as_mut_slice(),
            &mut frozen,
            320,
            1,
            KlogProducerKind::DisplayOS,
            0,
        )
        .expect("init ring");
        let payload = KlogGateVerdict {
            gate_id: 7,
            verdict: GateVerdictCode::Pass as u16,
            blocker_code: 0,
            missing_edge_count: 0,
            trace_loss_count: 0,
        };

        for _ in 0..7 {
            ring.emit_pod(
                KlogEventId::GateVerdict as u32,
                ActorId::DisplayOS as u32,
                12,
                99,
                0,
                &payload,
            )
            .expect("emit");
        }

        assert_eq!(ring.chunk_seq(), 2);
        assert_eq!(ring.frozen_chunk_count(), 1);
        assert!(ring.dropped_proof() > 0);
        let committed = ring.committed_bytes();
        let mut offset = mem::size_of::<KlogChunkHeader>();
        let mut boundary_lost_bytes = None;
        while offset + mem::size_of::<KlogEventHeaderV2>() <= committed.len() {
            let event_id = abi::klog2::event_id_from_schema_event(read_u32_le(committed, offset));
            let payload_len = read_u16_le(committed, offset + 48) as usize;
            if event_id == KlogEventId::RingSnapshotBoundary as u32 {
                boundary_lost_bytes = Some(read_u32_le(
                    committed,
                    offset + mem::size_of::<KlogEventHeaderV2>() + 24,
                ));
                break;
            }
            let total = align_up(mem::size_of::<KlogEventHeaderV2>() + payload_len, 8);
            offset += total;
        }
        assert!(boundary_lost_bytes.is_some());
        assert!(boundary_lost_bytes.unwrap() > 0);
    }

    fn read_u16_le(bytes: &[u8], offset: usize) -> u16 {
        u16::from_le_bytes([bytes[offset], bytes[offset + 1]])
    }

    fn read_u32_le(bytes: &[u8], offset: usize) -> u32 {
        u32::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
        ])
    }

    fn read_u64_le(bytes: &[u8], offset: usize) -> u64 {
        u64::from_le_bytes([
            bytes[offset],
            bytes[offset + 1],
            bytes[offset + 2],
            bytes[offset + 3],
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ])
    }
}
