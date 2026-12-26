//! Bounded ArtifactStream ring state for XChan2-backed evidence transport.
//!
//! This module contains no RemoteOps JSON handling. It models the binary
//! descriptor / frame / ACK discipline required before a live XChan2 lane can be
//! accepted as primary artifact transport.

use abi::klog2::{
    ARTIFACT_STREAM_DESCRIPTOR_FLAGS_V1, ArtifactAckV1, ArtifactChunkFrameV1,
    ArtifactStreamControlPageStaticV1, ArtifactStreamDescriptorV1,
    KLOG2_ARTIFACT_STREAM_RING_MAGIC, KLOG2_ARTIFACT_STREAM_RING_VERSION_V1,
};
use abi::proof::{Digest256, TraceId128};
use core::sync::atomic::{AtomicU32, Ordering};
use kagiroi_rt::xchan2::{
    XChan2EndpointV2, XChan2LaneId, XChan2ValidationError, validate_xchan2_endpoint_v2,
};
use sha2::{Digest, Sha256};

use crate::trace::klog2::{KlogPod, KlogRing, artifact_chunk_payload_digest};

/// Fixed initial export policy for the native DisplayOS bootstrap image.
///
/// This is request data, not a grant or host authority. The creator must keep
/// the native KEX bootstrap route and explicitly negotiate the export feature;
/// this window must not be applied to arbitrary ELF images or dynamic spawns.
pub fn display_initial_image_export_request_v1()
-> abi::initial_image_export::InitialImageExportRequestV1 {
    use abi::initial_image_export::{
        INITIAL_IMAGE_EXPORT_EVENT_COUNT_V1, INITIAL_IMAGE_EXPORT_MAX_BUNDLES_V1,
        INITIAL_IMAGE_EXPORT_REGION_COUNT_V1, INITIAL_IMAGE_EXPORT_REQUEST_SIZE_V1,
        INITIAL_IMAGE_EXPORT_VERSION_V1, INITIAL_IMAGE_EXPORT_WRITER_EXTERNAL_V1,
        INITIAL_IMAGE_EXPORT_WRITER_KERNEL_V1, INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1,
        InitialImageExportEventRequestV1, InitialImageExportRegionRequestV1,
        InitialImageExportRequestV1,
    };
    use abi::mapping_lease::{MAPPING_LEASE_PERM_READ, MAPPING_LEASE_PERM_WRITE};

    let mut request = InitialImageExportRequestV1 {
        version: INITIAL_IMAGE_EXPORT_VERSION_V1,
        size: INITIAL_IMAGE_EXPORT_REQUEST_SIZE_V1,
        region_count: INITIAL_IMAGE_EXPORT_REGION_COUNT_V1 as u16,
        event_count: INITIAL_IMAGE_EXPORT_EVENT_COUNT_V1 as u16,
        bundle_count: INITIAL_IMAGE_EXPORT_MAX_BUNDLES_V1,
        events: [InitialImageExportEventRequestV1 {
            rate: crate::ipc::shm_ring::IPC_RING_DOORBELL_RATE,
            burst: crate::ipc::shm_ring::IPC_RING_DOORBELL_BURST,
        }; INITIAL_IMAGE_EXPORT_EVENT_COUNT_V1],
        ..InitialImageExportRequestV1::default()
    };
    let mut next = 0x0000_0003_0E00_0000;
    for (index, writer_domain) in [
        INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1,
        INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1,
        INITIAL_IMAGE_EXPORT_WRITER_EXTERNAL_V1,
        INITIAL_IMAGE_EXPORT_WRITER_EXTERNAL_V1,
        INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1,
        INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1,
        INITIAL_IMAGE_EXPORT_WRITER_KERNEL_V1,
    ]
    .into_iter()
    .enumerate()
    {
        let byte_len = if index == 0 { 524288 } else { 4096 };
        request.regions[index] = InitialImageExportRegionRequestV1 {
            start_va: next,
            byte_len,
            guest_perms: MAPPING_LEASE_PERM_READ
                | if writer_domain == INITIAL_IMAGE_EXPORT_WRITER_LOCAL_V1 {
                    MAPPING_LEASE_PERM_WRITE
                } else {
                    0
                },
            writer_domain,
            ..InitialImageExportRegionRequestV1::default()
        };
        next += byte_len;
    }
    request
}

pub const ARTIFACT_STREAM_RECORD_VERSION_V1: u16 = 1;
pub const ARTIFACT_STREAM_RECORD_HEADER_LEN: usize = 16;
pub const ARTIFACT_STREAM_RECORD_PAYLOAD_MAX: usize = 128;

#[repr(C)]
pub struct ArtifactStreamSharedRingHeaderV1 {
    pub magic: u32,
    pub version: u16,
    pub flags: u16,
    pub size: u32,
    pub prod: AtomicU32,
    pub cons: AtomicU32,
    pub dropped: AtomicU32,
    pub invalid_records: AtomicU32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ArtifactStreamRecordKind {
    #[default]
    Descriptor = 1,
    ChunkFrame = 2,
    HostAck = 3,
    ConfiguredHostAck = 4,
}

impl ArtifactStreamRecordKind {
    pub const fn from_raw(raw: u16) -> Option<Self> {
        match raw {
            1 => Some(Self::Descriptor),
            2 => Some(Self::ChunkFrame),
            3 => Some(Self::HostAck),
            4 => Some(Self::ConfiguredHostAck),
            _ => None,
        }
    }

    pub const fn as_raw(self) -> u16 {
        self as u16
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtifactStreamSharedRingError {
    NotReady,
    Empty,
    Full,
    TooLarge,
    InvalidRecord,
    WrongRecordKind,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtifactStreamRecordV1 {
    pub kind: ArtifactStreamRecordKind,
    pub record_seq: u64,
    pub payload_len: u32,
    pub payload: [u8; ARTIFACT_STREAM_RECORD_PAYLOAD_MAX],
}

impl Default for ArtifactStreamRecordV1 {
    fn default() -> Self {
        Self {
            kind: ArtifactStreamRecordKind::Descriptor,
            record_seq: 0,
            payload_len: 0,
            payload: [0; ARTIFACT_STREAM_RECORD_PAYLOAD_MAX],
        }
    }
}

impl ArtifactStreamRecordV1 {
    pub fn descriptor(&self) -> Result<ArtifactStreamDescriptorV1, ArtifactStreamSharedRingError> {
        if self.kind != ArtifactStreamRecordKind::Descriptor {
            return Err(ArtifactStreamSharedRingError::WrongRecordKind);
        }
        decode_descriptor_payload(self.payload_bytes())
    }

    pub fn frame(&self) -> Result<ArtifactChunkFrameV1, ArtifactStreamSharedRingError> {
        if self.kind != ArtifactStreamRecordKind::ChunkFrame {
            return Err(ArtifactStreamSharedRingError::WrongRecordKind);
        }
        decode_frame_payload(self.payload_bytes())
    }

    pub fn ack(&self) -> Result<ArtifactAckV1, ArtifactStreamSharedRingError> {
        if self.kind != ArtifactStreamRecordKind::HostAck {
            return Err(ArtifactStreamSharedRingError::WrongRecordKind);
        }
        decode_ack_payload(self.payload_bytes())
    }

    fn payload_bytes(&self) -> &[u8] {
        let len = (self.payload_len as usize).min(self.payload.len());
        &self.payload[..len]
    }
}

/// Split ring V2 is a two-page envelope around the unchanged V1 record bytes.
/// Each initializer writes only its own page. These codecs take detached byte
/// snapshots, never a concurrently changing shared-memory slice or authority.
pub const ARTIFACT_STREAM_SPLIT_RING_MAGIC_V2: u32 = u32::from_le_bytes(*b"KAS2");
pub const ARTIFACT_STREAM_SPLIT_RING_VERSION_V2: u16 = 2;
pub const ARTIFACT_STREAM_SPLIT_PAGE_BYTES_V2: usize = 4096;
pub const ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2: usize = 96;
pub const ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2: usize = 64;
pub const ARTIFACT_STREAM_SPLIT_LOSS_OFFSET_V2: usize = 72;
pub const ARTIFACT_STREAM_SPLIT_CAPACITY_V2: usize =
    ARTIFACT_STREAM_SPLIT_PAGE_BYTES_V2 - ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2;

const SPLIT_PRODUCER_PAGE_V2: u16 = 1;
const SPLIT_CONSUMER_PAGE_V2: u16 = 2;
const SPLIT_RECORD_BYTES_MAX_V2: usize =
    ARTIFACT_STREAM_RECORD_HEADER_LEN + ARTIFACT_STREAM_RECORD_PAYLOAD_MAX;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u16)]
pub enum ArtifactStreamSplitRingKindV2 {
    Records = 1,
    Acknowledgements = 2,
}

impl ArtifactStreamSplitRingKindV2 {
    fn permits(self, kind: ArtifactStreamRecordKind) -> bool {
        match self {
            Self::Records => matches!(
                kind,
                ArtifactStreamRecordKind::Descriptor | ArtifactStreamRecordKind::ChunkFrame
            ),
            Self::Acknowledgements => matches!(
                kind,
                ArtifactStreamRecordKind::HostAck | ArtifactStreamRecordKind::ConfiguredHostAck
            ),
        }
    }
}

/// Existing export_generation/export_identity_digest from the admitted export
/// adapter (InitialImageExportBootGrantV1). Matching these correlation bytes
/// does not establish Kernel origin, host admission, mapping liveness, or ACK
/// acceptance. Both pages must belong to the same exact export and ring kind.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ArtifactStreamSplitRingBindingV2 {
    pub kind: ArtifactStreamSplitRingKindV2,
    pub export_generation: u64,
    pub export_identity_digest: Digest256,
}

impl ArtifactStreamSplitRingBindingV2 {
    fn validate(self) -> Result<(), ArtifactStreamSplitRingErrorV2> {
        if self.export_generation == 0
            || self.export_generation == u64::MAX
            || self.export_identity_digest.is_zero()
        {
            return Err(ArtifactStreamSplitRingErrorV2::InvalidBinding);
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtifactStreamSplitRingErrorV2 {
    InvalidBinding,
    InvalidPageLength,
    AlreadyInitialized,
    NotReady,
    InvalidEnvelope,
    WrongBinding,
    InvalidCursor,
    LossObserved,
    Empty,
    Full,
    InvalidRecord,
    WrongRecordKind,
    IncompleteRecord,
    CursorExhausted,
}

/// Encode one producer-owned page before publication. The caller must own a
/// quiescent, zero-filled page; this never initializes the peer's consumer page.
pub fn init_split_ring_producer_page_v2(
    page: &mut [u8],
    binding: ArtifactStreamSplitRingBindingV2,
) -> Result<(), ArtifactStreamSplitRingErrorV2> {
    init_split_ring_page_v2(page, binding, SPLIT_PRODUCER_PAGE_V2)
}

/// Encode only the consumer-owned page, with the same prepublication contract.
pub fn init_split_ring_consumer_page_v2(
    page: &mut [u8],
    binding: ArtifactStreamSplitRingBindingV2,
) -> Result<(), ArtifactStreamSplitRingErrorV2> {
    init_split_ring_page_v2(page, binding, SPLIT_CONSUMER_PAGE_V2)
}

/// Pure consumer-envelope validation; keeps the ordinary V2 zero-tail rule.
pub fn validate_split_ring_consumer_page_v2(
    page: &[u8],
    binding: ArtifactStreamSplitRingBindingV2,
) -> Result<u64, ArtifactStreamSplitRingErrorV2> {
    binding.validate()?;
    validate_split_ring_page_v2(page, binding, SPLIT_CONSUMER_PAGE_V2)
}

fn init_split_ring_page_v2(
    page: &mut [u8],
    binding: ArtifactStreamSplitRingBindingV2,
    role: u16,
) -> Result<(), ArtifactStreamSplitRingErrorV2> {
    binding.validate()?;
    if page.len() != ARTIFACT_STREAM_SPLIT_PAGE_BYTES_V2 {
        return Err(ArtifactStreamSplitRingErrorV2::InvalidPageLength);
    }
    if page.iter().any(|byte| *byte != 0) {
        return Err(ArtifactStreamSplitRingErrorV2::AlreadyInitialized);
    }
    write_u32_le(page, 0, ARTIFACT_STREAM_SPLIT_RING_MAGIC_V2);
    write_u16_le(page, 4, ARTIFACT_STREAM_SPLIT_RING_VERSION_V2);
    write_u16_le(page, 6, role);
    write_u16_le(page, 8, binding.kind as u16);
    write_u32_le(page, 12, ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2 as u32);
    write_u32_le(page, 16, ARTIFACT_STREAM_SPLIT_PAGE_BYTES_V2 as u32);
    write_u32_le(page, 20, ARTIFACT_STREAM_SPLIT_CAPACITY_V2 as u32);
    write_u64_le(page, 24, binding.export_generation);
    page[32..64].copy_from_slice(binding.export_identity_digest.as_bytes());
    Ok(())
}

fn validate_split_ring_page_v2(
    page: &[u8],
    binding: ArtifactStreamSplitRingBindingV2,
    role: u16,
) -> Result<u64, ArtifactStreamSplitRingErrorV2> {
    if page.len() != ARTIFACT_STREAM_SPLIT_PAGE_BYTES_V2 {
        return Err(ArtifactStreamSplitRingErrorV2::InvalidPageLength);
    }
    if page[..ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2]
        .iter()
        .all(|byte| *byte == 0)
    {
        return Err(ArtifactStreamSplitRingErrorV2::NotReady);
    }
    if read_u32_le(page, 0) != ARTIFACT_STREAM_SPLIT_RING_MAGIC_V2
        || read_u16_le(page, 4) != ARTIFACT_STREAM_SPLIT_RING_VERSION_V2
        || read_u16_le(page, 6) != role
        || read_u16_le(page, 10) != 0
        || read_u32_le(page, 12) != ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2 as u32
        || read_u32_le(page, 16) != ARTIFACT_STREAM_SPLIT_PAGE_BYTES_V2 as u32
        || read_u32_le(page, 20) != ARTIFACT_STREAM_SPLIT_CAPACITY_V2 as u32
        || page[76..ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2]
            .iter()
            .any(|byte| *byte != 0)
        || (role == SPLIT_CONSUMER_PAGE_V2
            && page[ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2..]
                .iter()
                .any(|byte| *byte != 0))
    {
        return Err(ArtifactStreamSplitRingErrorV2::InvalidEnvelope);
    }
    if read_u16_le(page, 8) != binding.kind as u16
        || read_u64_le(page, 24) != binding.export_generation
        || page[32..64] != binding.export_identity_digest.as_bytes()[..]
    {
        return Err(ArtifactStreamSplitRingErrorV2::WrongBinding);
    }
    if read_u32_le(page, ARTIFACT_STREAM_SPLIT_LOSS_OFFSET_V2) != 0 {
        return Err(ArtifactStreamSplitRingErrorV2::LossObserved);
    }
    let cursor = read_u64_le(page, ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2);
    if cursor & 7 != 0 {
        return Err(ArtifactStreamSplitRingErrorV2::InvalidCursor);
    }
    Ok(cursor)
}

/// Canonical V1 record wire bytes, for either half of the split transport.
/// No descriptor/frame/ACK semantic validation or digest rewriting occurs here.
pub struct ArtifactStreamSplitRecordBytesV2 {
    kind: ArtifactStreamRecordKind,
    len: usize,
    bytes: [u8; SPLIT_RECORD_BYTES_MAX_V2],
}

impl ArtifactStreamSplitRecordBytesV2 {
    pub fn descriptor(record_seq: u64, value: &ArtifactStreamDescriptorV1) -> Self {
        Self::encode(ArtifactStreamRecordKind::Descriptor, record_seq, value)
    }

    pub fn frame(record_seq: u64, value: &ArtifactChunkFrameV1) -> Self {
        Self::encode(ArtifactStreamRecordKind::ChunkFrame, record_seq, value)
    }

    pub fn ack(record_seq: u64, value: &ArtifactAckV1) -> Self {
        Self::encode(ArtifactStreamRecordKind::HostAck, record_seq, value)
    }
    pub fn configured_ack(
        record_seq: u64,
        value: &ArtifactAckV1,
        mode: crate::control_retirement_probe::Mode,
    ) -> Self {
        let payload = crate::control_retirement_transport::configured_ack(value, mode);
        let mut bytes = [0; SPLIT_RECORD_BYTES_MAX_V2];
        write_u16_le(
            &mut bytes,
            0,
            ArtifactStreamRecordKind::ConfiguredHostAck.as_raw(),
        );
        write_u16_le(&mut bytes, 2, ARTIFACT_STREAM_RECORD_VERSION_V1);
        write_u32_le(&mut bytes, 4, payload.len() as u32);
        write_u64_le(&mut bytes, 8, record_seq);
        bytes[ARTIFACT_STREAM_RECORD_HEADER_LEN..ARTIFACT_STREAM_RECORD_HEADER_LEN + payload.len()]
            .copy_from_slice(&payload);
        Self {
            kind: ArtifactStreamRecordKind::ConfiguredHostAck,
            len: record_wire_len(payload.len()),
            bytes,
        }
    }

    fn encode<T: KlogPod>(kind: ArtifactStreamRecordKind, record_seq: u64, value: &T) -> Self {
        // Only the three fixed-size constructors above instantiate this helper.
        assert!(T::BYTE_LEN <= ARTIFACT_STREAM_RECORD_PAYLOAD_MAX);
        let mut bytes = [0; SPLIT_RECORD_BYTES_MAX_V2];
        write_u16_le(&mut bytes, 0, kind.as_raw());
        write_u16_le(&mut bytes, 2, ARTIFACT_STREAM_RECORD_VERSION_V1);
        write_u32_le(&mut bytes, 4, T::BYTE_LEN as u32);
        write_u64_le(&mut bytes, 8, record_seq);
        value.encode_le(
            &mut bytes[ARTIFACT_STREAM_RECORD_HEADER_LEN
                ..ARTIFACT_STREAM_RECORD_HEADER_LEN + T::BYTE_LEN],
        );
        Self {
            kind,
            len: record_wire_len(T::BYTE_LEN),
            bytes,
        }
    }

    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes[..self.len]
    }
}

/// Validated detached bytes, not a live ring handle, owner, or commit receipt.
///
/// A live adapter must retain its independently admitted mapping/export owner,
/// acquire the peer cursor before copying, and reject changed context. Producer
/// body writes precede one aligned release publication of the returned cursor.
/// Consumer publication is separate and occurs only after semantic acceptance
/// (and host durable storage where required). Cursor bytes are little-endian;
/// a host journal and a guest atomic adapter share these offsets and validation.
pub struct ArtifactStreamSplitRingSnapshotV2<'a> {
    producer: &'a [u8],
    binding: ArtifactStreamSplitRingBindingV2,
    producer_cursor: u64,
    consumer_cursor: u64,
}

impl<'a> ArtifactStreamSplitRingSnapshotV2<'a> {
    pub fn validate(
        producer: &'a [u8],
        consumer: &[u8],
        binding: ArtifactStreamSplitRingBindingV2,
    ) -> Result<Self, ArtifactStreamSplitRingErrorV2> {
        binding.validate()?;
        let producer_cursor =
            validate_split_ring_page_v2(producer, binding, SPLIT_PRODUCER_PAGE_V2)?;
        let consumer_cursor =
            validate_split_ring_page_v2(consumer, binding, SPLIT_CONSUMER_PAGE_V2)?;
        let used = producer_cursor
            .checked_sub(consumer_cursor)
            .ok_or(ArtifactStreamSplitRingErrorV2::InvalidCursor)?;
        if used > ARTIFACT_STREAM_SPLIT_CAPACITY_V2 as u64 {
            return Err(ArtifactStreamSplitRingErrorV2::InvalidCursor);
        }
        Ok(Self {
            producer,
            binding,
            producer_cursor,
            consumer_cursor,
        })
    }

    pub const fn producer_cursor(&self) -> u64 {
        self.producer_cursor
    }

    pub const fn consumer_cursor(&self) -> u64 {
        self.consumer_cursor
    }

    pub fn producer_cursor_after(
        &self,
        record: &ArtifactStreamSplitRecordBytesV2,
    ) -> Result<u64, ArtifactStreamSplitRingErrorV2> {
        if !self.binding.kind.permits(record.kind) {
            return Err(ArtifactStreamSplitRingErrorV2::WrongRecordKind);
        }
        let used = self.producer_cursor - self.consumer_cursor;
        if record.len as u64 > ARTIFACT_STREAM_SPLIT_CAPACITY_V2 as u64 - used {
            return Err(ArtifactStreamSplitRingErrorV2::Full);
        }
        self.producer_cursor
            .checked_add(record.len as u64)
            .ok_or(ArtifactStreamSplitRingErrorV2::CursorExhausted)
    }

    /// At most two body fragments, both offsets relative to the producer page.
    /// The consumer page and both cursor words are outside these writes.
    pub fn record_writes<'r>(
        &self,
        record: &'r ArtifactStreamSplitRecordBytesV2,
    ) -> Result<[(usize, &'r [u8]); 2], ArtifactStreamSplitRingErrorV2> {
        self.producer_cursor_after(record)?;
        let offset = (self.producer_cursor % ARTIFACT_STREAM_SPLIT_CAPACITY_V2 as u64) as usize;
        let first_len = record.len.min(ARTIFACT_STREAM_SPLIT_CAPACITY_V2 - offset);
        Ok([
            (
                ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2 + offset,
                &record.as_bytes()[..first_len],
            ),
            (
                ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2,
                &record.as_bytes()[first_len..],
            ),
        ])
    }

    /// Read without advancing either cursor. The returned next-consumer value
    /// is arithmetic only; the caller must accept the exact record before use.
    pub fn read_record(
        &self,
    ) -> Result<(ArtifactStreamRecordV1, u64), ArtifactStreamSplitRingErrorV2> {
        let available = (self.producer_cursor - self.consumer_cursor) as usize;
        if available == 0 {
            return Err(ArtifactStreamSplitRingErrorV2::Empty);
        }
        if available < ARTIFACT_STREAM_RECORD_HEADER_LEN {
            return Err(ArtifactStreamSplitRingErrorV2::IncompleteRecord);
        }
        let offset = (self.consumer_cursor % ARTIFACT_STREAM_SPLIT_CAPACITY_V2 as u64) as usize;
        let data = &self.producer[ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2..];
        let mut header = [0; ARTIFACT_STREAM_RECORD_HEADER_LEN];
        split_ring_read_bytes_v2(data, offset, &mut header);
        let kind = ArtifactStreamRecordKind::from_raw(read_u16_le(&header, 0))
            .ok_or(ArtifactStreamSplitRingErrorV2::InvalidRecord)?;
        if !self.binding.kind.permits(kind) {
            return Err(ArtifactStreamSplitRingErrorV2::WrongRecordKind);
        }
        let payload_len = read_u32_le(&header, 4) as usize;
        let expected_len = match kind {
            ArtifactStreamRecordKind::Descriptor => {
                <ArtifactStreamDescriptorV1 as KlogPod>::BYTE_LEN
            }
            ArtifactStreamRecordKind::ChunkFrame => <ArtifactChunkFrameV1 as KlogPod>::BYTE_LEN,
            ArtifactStreamRecordKind::HostAck => <ArtifactAckV1 as KlogPod>::BYTE_LEN,
            ArtifactStreamRecordKind::ConfiguredHostAck => {
                crate::control_retirement_transport::CONFIGURED_ACK_BYTES
            }
        };
        if read_u16_le(&header, 2) != ARTIFACT_STREAM_RECORD_VERSION_V1
            || payload_len != expected_len
            || payload_len > ARTIFACT_STREAM_RECORD_PAYLOAD_MAX
        {
            return Err(ArtifactStreamSplitRingErrorV2::InvalidRecord);
        }
        let need = record_wire_len(payload_len);
        if available < need {
            return Err(ArtifactStreamSplitRingErrorV2::IncompleteRecord);
        }
        let mut record = ArtifactStreamRecordV1 {
            kind,
            record_seq: read_u64_le(&header, 8),
            payload_len: payload_len as u32,
            payload: [0; ARTIFACT_STREAM_RECORD_PAYLOAD_MAX],
        };
        split_ring_read_bytes_v2(
            data,
            (offset + ARTIFACT_STREAM_RECORD_HEADER_LEN) % data.len(),
            &mut record.payload[..payload_len],
        );
        let mut padding = [0; 8];
        let padding_len = need - ARTIFACT_STREAM_RECORD_HEADER_LEN - payload_len;
        split_ring_read_bytes_v2(
            data,
            (offset + ARTIFACT_STREAM_RECORD_HEADER_LEN + payload_len) % data.len(),
            &mut padding[..padding_len],
        );
        if padding.iter().any(|byte| *byte != 0) {
            return Err(ArtifactStreamSplitRingErrorV2::InvalidRecord);
        }
        let next = self
            .consumer_cursor
            .checked_add(need as u64)
            .ok_or(ArtifactStreamSplitRingErrorV2::CursorExhausted)?;
        Ok((record, next))
    }
}

fn split_ring_read_bytes_v2(data: &[u8], offset: usize, out: &mut [u8]) {
    let first_len = out.len().min(data.len() - offset);
    out[..first_len].copy_from_slice(&data[offset..offset + first_len]);
    let remaining = out.len() - first_len;
    out[first_len..].copy_from_slice(&data[..remaining]);
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtifactStreamRingError {
    InvalidDescriptor,
    StreamInvalidated,
    StreamIdMismatch,
    ProducerIdMismatch,
    ZeroDigest,
    FrameBounds,
    SequenceGap,
    DuplicateConflict,
    NoCapacity,
    ChunkNotFound,
    DigestMismatch,
    AckRegression,
    AckBeyondChunk,
    HostCommitSeqReplay,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ArtifactStreamPrimaryTransportError {
    InvalidDescriptor,
    SharedDoorbell,
    StreamEndpointInvalid(XChan2ValidationError),
    AckEndpointInvalid(XChan2ValidationError),
    StreamEndpointLaneMismatch,
    AckEndpointLaneMismatch,
    StreamEndpointTraceMismatch,
    AckEndpointTraceMismatch,
    StreamEndpointRingIdentityMismatch,
    AckEndpointRingIdentityMismatch,
    StreamDoorbellMismatch,
    AckDoorbellMismatch,
    StreamRingLenMismatch,
    StreamMaxInflightTooSmall,
    AckMaxInflightTooSmall,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArtifactStreamSlot {
    pub frame: ArtifactChunkFrameV1,
    pub acked_offset: u32,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArtifactStreamRingStatus {
    pub published_chunks: u16,
    pub acked_chunks: u16,
    pub highest_chunk_seq: u64,
    pub complete: bool,
    pub invalidated: bool,
    pub invalidation_reason: Option<ArtifactStreamRingError>,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ArtifactStreamAckDrainStats {
    pub records_seen: u32,
    pub ack_records: u32,
    pub skipped_non_ack_records: u32,
    pub accepted_acks: u32,
    pub rejected_acks: u32,
    pub pop_errors: u32,
    pub decode_errors: u32,
    pub last_error: Option<&'static str>,
}

pub struct ArtifactStreamRing<const N: usize> {
    descriptor: ArtifactStreamDescriptorV1,
    slots: [Option<ArtifactStreamSlot>; N],
    published_chunks: u16,
    highest_chunk_seq: Option<u64>,
    last_host_commit_seq: Option<u64>,
    invalidation_reason: Option<ArtifactStreamRingError>,
}

impl<const N: usize> ArtifactStreamRing<N> {
    pub fn new(descriptor: ArtifactStreamDescriptorV1) -> Result<Self, ArtifactStreamRingError> {
        if N == 0
            || descriptor.stream_id.is_zero()
            || descriptor.producer_id == 0
            || descriptor.chunk_size == 0
            || descriptor.ring_len == 0
            || descriptor.max_inflight_chunks == 0
            || descriptor.max_fragment_bytes == 0
            || descriptor.flags & !ARTIFACT_STREAM_DESCRIPTOR_FLAGS_V1 != 0
            || descriptor.xchan2_lane != XChan2LaneId::ArtifactStream.as_raw()
            || descriptor.xchan2_reserved != 0
            || descriptor.xchan2_ring_magic != KLOG2_ARTIFACT_STREAM_RING_MAGIC
            || descriptor.xchan2_ring_version != KLOG2_ARTIFACT_STREAM_RING_VERSION_V1
            || descriptor.descriptor_digest.is_zero()
            || descriptor.descriptor_digest
                != Digest256::from_bytes(artifact_stream_descriptor_digest(&descriptor))
        {
            return Err(ArtifactStreamRingError::InvalidDescriptor);
        }

        Ok(Self {
            descriptor,
            slots: [None; N],
            published_chunks: 0,
            highest_chunk_seq: None,
            last_host_commit_seq: None,
            invalidation_reason: None,
        })
    }

    pub const fn descriptor(&self) -> &ArtifactStreamDescriptorV1 {
        &self.descriptor
    }

    pub fn publish_frame(
        &mut self,
        frame: ArtifactChunkFrameV1,
    ) -> Result<bool, ArtifactStreamRingError> {
        self.reject_if_invalidated()?;
        self.validate_frame_identity(&frame)?;
        validate_frame_bounds(&frame)?;

        if let Some(slot) = self.slot_for_chunk_mut(frame.chunk_seq) {
            if slot.frame == frame {
                return Ok(false);
            }
            return self.invalidate(ArtifactStreamRingError::DuplicateConflict);
        }

        let expected = self
            .highest_chunk_seq
            .map(|seq| seq.saturating_add(1))
            .unwrap_or(self.descriptor.chunk_seq_start);
        if frame.chunk_seq != expected {
            return self.invalidate(ArtifactStreamRingError::SequenceGap);
        }

        let Some(slot) = self.slots.iter_mut().find(|slot| slot.is_none()) else {
            return Err(ArtifactStreamRingError::NoCapacity);
        };
        *slot = Some(ArtifactStreamSlot {
            frame,
            acked_offset: 0,
        });
        self.published_chunks = self.published_chunks.saturating_add(1);
        self.highest_chunk_seq = Some(frame.chunk_seq);
        Ok(true)
    }

    pub fn accept_host_ack(&mut self, ack: ArtifactAckV1) -> Result<bool, ArtifactStreamRingError> {
        self.reject_if_invalidated()?;
        if ack.stream_id != self.descriptor.stream_id {
            return Err(ArtifactStreamRingError::StreamIdMismatch);
        }
        if ack.producer_id != self.descriptor.producer_id {
            return Err(ArtifactStreamRingError::ProducerIdMismatch);
        }
        if ack.payload_digest.is_zero() {
            return Err(ArtifactStreamRingError::ZeroDigest);
        }
        if self
            .last_host_commit_seq
            .is_some_and(|last| ack.host_commit_seq <= last)
        {
            return self.invalidate(ArtifactStreamRingError::HostCommitSeqReplay);
        }

        let advanced = {
            let Some(slot) = self.slot_for_chunk_mut(ack.chunk_seq) else {
                return Err(ArtifactStreamRingError::ChunkNotFound);
            };
            if ack.payload_digest != slot.frame.payload_digest {
                return Err(ArtifactStreamRingError::DigestMismatch);
            }
            if ack.committed_offset < slot.acked_offset {
                return Err(ArtifactStreamRingError::AckRegression);
            }
            if ack.committed_offset > slot.frame.total_len {
                return Err(ArtifactStreamRingError::AckBeyondChunk);
            }
            if ack.committed_offset == slot.acked_offset {
                false
            } else {
                slot.acked_offset = ack.committed_offset;
                true
            }
        };
        self.last_host_commit_seq = Some(ack.host_commit_seq);
        Ok(advanced)
    }

    pub fn status(&self) -> ArtifactStreamRingStatus {
        let mut acked_chunks = 0u16;
        for slot in self.slots.iter().flatten() {
            if slot.acked_offset == slot.frame.total_len {
                acked_chunks = acked_chunks.saturating_add(1);
            }
        }
        ArtifactStreamRingStatus {
            published_chunks: self.published_chunks,
            acked_chunks,
            highest_chunk_seq: self.highest_chunk_seq.unwrap_or(0),
            complete: self.published_chunks > 0
                && acked_chunks == self.published_chunks
                && self.invalidation_reason.is_none(),
            invalidated: self.invalidation_reason.is_some(),
            invalidation_reason: self.invalidation_reason,
        }
    }

    fn validate_frame_identity(
        &self,
        frame: &ArtifactChunkFrameV1,
    ) -> Result<(), ArtifactStreamRingError> {
        if frame.stream_id != self.descriptor.stream_id {
            return Err(ArtifactStreamRingError::StreamIdMismatch);
        }
        if frame.producer_id != self.descriptor.producer_id {
            return Err(ArtifactStreamRingError::ProducerIdMismatch);
        }
        if frame.payload_digest.is_zero() {
            return Err(ArtifactStreamRingError::ZeroDigest);
        }
        Ok(())
    }

    fn slot_for_chunk_mut(&mut self, chunk_seq: u64) -> Option<&mut ArtifactStreamSlot> {
        self.slots
            .iter_mut()
            .flatten()
            .find(|slot| slot.frame.chunk_seq == chunk_seq)
    }

    fn reject_if_invalidated(&self) -> Result<(), ArtifactStreamRingError> {
        if self.invalidation_reason.is_some() {
            return Err(ArtifactStreamRingError::StreamInvalidated);
        }
        Ok(())
    }

    fn invalidate<T>(
        &mut self,
        reason: ArtifactStreamRingError,
    ) -> Result<T, ArtifactStreamRingError> {
        self.invalidation_reason = Some(reason);
        Err(reason)
    }
}

pub fn publish_klog2_chunk_as_artifact_frame<const N: usize>(
    ring: &KlogRing<'_>,
    stream: &mut ArtifactStreamRing<N>,
    chunk_seq: u64,
    offset: u32,
    bytes: &[u8],
) -> Result<ArtifactChunkFrameV1, ArtifactStreamRingError> {
    let descriptor = stream.descriptor();
    let status = ring.artifact_stream_status();
    if descriptor.producer_id != status.producer_id {
        return Err(ArtifactStreamRingError::ProducerIdMismatch);
    }
    if descriptor.producer_kind != status.producer_kind {
        return Err(ArtifactStreamRingError::ProducerIdMismatch);
    }

    let Some(frame) =
        ring.artifact_publish_frame(descriptor.stream_id, descriptor.producer_id, chunk_seq)
    else {
        return Err(ArtifactStreamRingError::ChunkNotFound);
    };
    if frame.offset != offset
        || frame.len as usize != bytes.len()
        || frame.total_len as usize != bytes.len()
    {
        return Err(ArtifactStreamRingError::FrameBounds);
    }
    if frame.payload_digest != Digest256::from_bytes(artifact_chunk_payload_digest(bytes)) {
        return Err(ArtifactStreamRingError::DigestMismatch);
    }

    stream.publish_frame(frame)?;
    Ok(frame)
}

pub fn validate_primary_xchan2_transport_authority(
    descriptor: &ArtifactStreamDescriptorV1,
    stream_endpoint: XChan2EndpointV2,
    ack_endpoint: XChan2EndpointV2,
    now_tick: u64,
) -> Result<(), ArtifactStreamPrimaryTransportError> {
    validate_primary_transport_descriptor(descriptor)?;
    validate_xchan2_endpoint_v2(stream_endpoint, now_tick)
        .map_err(ArtifactStreamPrimaryTransportError::StreamEndpointInvalid)?;
    validate_xchan2_endpoint_v2(ack_endpoint, now_tick)
        .map_err(ArtifactStreamPrimaryTransportError::AckEndpointInvalid)?;

    if stream_endpoint.lane != XChan2LaneId::ArtifactStream.as_raw() {
        return Err(ArtifactStreamPrimaryTransportError::StreamEndpointLaneMismatch);
    }
    if ack_endpoint.lane != XChan2LaneId::ArtifactStream.as_raw() {
        return Err(ArtifactStreamPrimaryTransportError::AckEndpointLaneMismatch);
    }
    if stream_endpoint.trace_id() != artifact_stream_trace_id_as_u128(descriptor.stream_id) {
        return Err(ArtifactStreamPrimaryTransportError::StreamEndpointTraceMismatch);
    }
    if ack_endpoint.trace_id() != artifact_stream_trace_id_as_u128(descriptor.stream_id) {
        return Err(ArtifactStreamPrimaryTransportError::AckEndpointTraceMismatch);
    }
    if stream_endpoint.ring_magic != descriptor.xchan2_ring_magic
        || stream_endpoint.ring_version != descriptor.xchan2_ring_version
    {
        return Err(ArtifactStreamPrimaryTransportError::StreamEndpointRingIdentityMismatch);
    }
    if ack_endpoint.ring_magic != descriptor.xchan2_ring_magic
        || ack_endpoint.ring_version != descriptor.xchan2_ring_version
    {
        return Err(ArtifactStreamPrimaryTransportError::AckEndpointRingIdentityMismatch);
    }
    if stream_endpoint.doorbell_res_id != descriptor.doorbell_res_id {
        return Err(ArtifactStreamPrimaryTransportError::StreamDoorbellMismatch);
    }
    if ack_endpoint.doorbell_res_id != descriptor.ack_doorbell_res_id {
        return Err(ArtifactStreamPrimaryTransportError::AckDoorbellMismatch);
    }
    if stream_endpoint.ring_len != descriptor.ring_len {
        return Err(ArtifactStreamPrimaryTransportError::StreamRingLenMismatch);
    }
    if stream_endpoint.max_inflight < descriptor.max_inflight_chunks as u32 {
        return Err(ArtifactStreamPrimaryTransportError::StreamMaxInflightTooSmall);
    }
    if ack_endpoint.max_inflight < descriptor.max_inflight_chunks as u32 {
        return Err(ArtifactStreamPrimaryTransportError::AckMaxInflightTooSmall);
    }
    Ok(())
}

fn validate_primary_transport_descriptor(
    descriptor: &ArtifactStreamDescriptorV1,
) -> Result<(), ArtifactStreamPrimaryTransportError> {
    if descriptor.doorbell_res_id != 0
        && descriptor.doorbell_res_id == descriptor.ack_doorbell_res_id
    {
        return Err(ArtifactStreamPrimaryTransportError::SharedDoorbell);
    }
    if descriptor.stream_id.is_zero()
        || descriptor.producer_id == 0
        || descriptor.chunk_size == 0
        || descriptor.ring_base_res_id == 0
        || descriptor.ring_len == 0
        || descriptor.doorbell_res_id == 0
        || descriptor.ack_doorbell_res_id == 0
        || descriptor.max_inflight_chunks == 0
        || descriptor.max_fragment_bytes == 0
        || descriptor.flags & !ARTIFACT_STREAM_DESCRIPTOR_FLAGS_V1 != 0
        || descriptor.xchan2_lane != XChan2LaneId::ArtifactStream.as_raw()
        || descriptor.xchan2_reserved != 0
        || descriptor.xchan2_ring_magic != KLOG2_ARTIFACT_STREAM_RING_MAGIC
        || descriptor.xchan2_ring_version != KLOG2_ARTIFACT_STREAM_RING_VERSION_V1
        || descriptor.descriptor_digest.is_zero()
        || descriptor.descriptor_digest
            != Digest256::from_bytes(artifact_stream_descriptor_digest(descriptor))
    {
        return Err(ArtifactStreamPrimaryTransportError::InvalidDescriptor);
    }
    Ok(())
}

fn artifact_stream_trace_id_as_u128(stream_id: TraceId128) -> u128 {
    u128::from_be_bytes(stream_id.0)
}

fn validate_frame_bounds(frame: &ArtifactChunkFrameV1) -> Result<(), ArtifactStreamRingError> {
    if frame.len == 0 || frame.total_len == 0 {
        return Err(ArtifactStreamRingError::FrameBounds);
    }
    let Some(end) = frame.offset.checked_add(frame.len) else {
        return Err(ArtifactStreamRingError::FrameBounds);
    };
    if end > frame.total_len {
        return Err(ArtifactStreamRingError::FrameBounds);
    }
    Ok(())
}

pub fn init_shared_ring(
    base_uva: usize,
    total_len: usize,
) -> Result<(), ArtifactStreamSharedRingError> {
    if total_len <= shared_header_size() {
        return Err(ArtifactStreamSharedRingError::TooLarge);
    }
    let hdr = unsafe { &mut *shared_header_ptr(base_uva) };
    hdr.magic = KLOG2_ARTIFACT_STREAM_RING_MAGIC;
    hdr.version = KLOG2_ARTIFACT_STREAM_RING_VERSION_V1 as u16;
    hdr.flags = 0;
    hdr.size = shared_buf_size(total_len) as u32;
    hdr.prod.store(0, Ordering::Release);
    hdr.cons.store(0, Ordering::Release);
    hdr.dropped.store(0, Ordering::Release);
    hdr.invalid_records.store(0, Ordering::Release);
    Ok(())
}

pub fn shared_ring_ready(base_uva: usize) -> bool {
    let hdr = unsafe { &*shared_header_ptr(base_uva) };
    hdr.magic == KLOG2_ARTIFACT_STREAM_RING_MAGIC
        && hdr.version == KLOG2_ARTIFACT_STREAM_RING_VERSION_V1 as u16
        && hdr.size != 0
}

pub fn shared_ring_drops_total(base_uva: usize) -> u32 {
    let hdr = unsafe { &*shared_header_ptr(base_uva) };
    hdr.dropped.load(Ordering::Relaxed)
}

pub fn shared_ring_invalid_records_total(base_uva: usize) -> u32 {
    let hdr = unsafe { &*shared_header_ptr(base_uva) };
    hdr.invalid_records.load(Ordering::Relaxed)
}

pub fn push_descriptor_record(
    base_uva: usize,
    record_seq: u64,
    descriptor: &ArtifactStreamDescriptorV1,
) -> Result<(), ArtifactStreamSharedRingError> {
    let mut payload = [0u8; ARTIFACT_STREAM_RECORD_PAYLOAD_MAX];
    let len = encode_pod_payload(descriptor, &mut payload)?;
    push_raw_record(
        base_uva,
        ArtifactStreamRecordKind::Descriptor,
        record_seq,
        &payload[..len],
    )
}

pub fn push_frame_record(
    base_uva: usize,
    record_seq: u64,
    frame: &ArtifactChunkFrameV1,
) -> Result<(), ArtifactStreamSharedRingError> {
    let mut payload = [0u8; ARTIFACT_STREAM_RECORD_PAYLOAD_MAX];
    let len = encode_pod_payload(frame, &mut payload)?;
    push_raw_record(
        base_uva,
        ArtifactStreamRecordKind::ChunkFrame,
        record_seq,
        &payload[..len],
    )
}

pub fn push_ack_record(
    base_uva: usize,
    record_seq: u64,
    ack: &ArtifactAckV1,
) -> Result<(), ArtifactStreamSharedRingError> {
    let mut payload = [0u8; ARTIFACT_STREAM_RECORD_PAYLOAD_MAX];
    let len = encode_pod_payload(ack, &mut payload)?;
    push_raw_record(
        base_uva,
        ArtifactStreamRecordKind::HostAck,
        record_seq,
        &payload[..len],
    )
}

pub fn push_raw_record(
    base_uva: usize,
    kind: ArtifactStreamRecordKind,
    record_seq: u64,
    payload: &[u8],
) -> Result<(), ArtifactStreamSharedRingError> {
    if !shared_ring_ready(base_uva) {
        return Err(ArtifactStreamSharedRingError::NotReady);
    }
    if payload.is_empty() || payload.len() > ARTIFACT_STREAM_RECORD_PAYLOAD_MAX {
        return Err(ArtifactStreamSharedRingError::TooLarge);
    }

    let hdr = unsafe { &mut *shared_header_ptr(base_uva) };
    let cap = hdr.size as usize;
    let need = record_wire_len(payload.len());
    if need == 0 || need >= cap {
        hdr.dropped.fetch_add(1, Ordering::Relaxed);
        return Err(ArtifactStreamSharedRingError::TooLarge);
    }

    let prod = hdr.prod.load(Ordering::Acquire) as usize;
    let cons = hdr.cons.load(Ordering::Acquire) as usize;
    let used = shared_ring_used(prod, cons, cap);
    let free = cap.saturating_sub(used);
    if free <= need {
        hdr.dropped.fetch_add(1, Ordering::Relaxed);
        return Err(ArtifactStreamSharedRingError::Full);
    }

    let buf = shared_buf_ptr(base_uva);
    let mut header = [0u8; ARTIFACT_STREAM_RECORD_HEADER_LEN];
    write_u16_le(&mut header, 0, kind.as_raw());
    write_u16_le(&mut header, 2, ARTIFACT_STREAM_RECORD_VERSION_V1);
    write_u32_le(&mut header, 4, payload.len() as u32);
    write_u64_le(&mut header, 8, record_seq);
    shared_write_bytes(buf, cap, prod, &header);
    shared_write_bytes(
        buf,
        cap,
        (prod + ARTIFACT_STREAM_RECORD_HEADER_LEN) % cap,
        payload,
    );
    let padding_len = need - ARTIFACT_STREAM_RECORD_HEADER_LEN - payload.len();
    if padding_len > 0 {
        let zeros = [0u8; 8];
        shared_write_bytes(
            buf,
            cap,
            (prod + ARTIFACT_STREAM_RECORD_HEADER_LEN + payload.len()) % cap,
            &zeros[..padding_len],
        );
    }

    hdr.prod
        .store(((prod + need) % cap) as u32, Ordering::Release);
    Ok(())
}

pub fn pop_record(
    base_uva: usize,
    out: &mut ArtifactStreamRecordV1,
) -> Result<(), ArtifactStreamSharedRingError> {
    if !shared_ring_ready(base_uva) {
        return Err(ArtifactStreamSharedRingError::NotReady);
    }
    let hdr = unsafe { &mut *shared_header_ptr(base_uva) };
    let cap = hdr.size as usize;
    if cap == 0 {
        return Err(ArtifactStreamSharedRingError::NotReady);
    }
    let prod = hdr.prod.load(Ordering::Acquire) as usize;
    let cons = hdr.cons.load(Ordering::Acquire) as usize;
    if prod == cons {
        return Err(ArtifactStreamSharedRingError::Empty);
    }
    let avail = shared_ring_used(prod, cons, cap);
    if avail < ARTIFACT_STREAM_RECORD_HEADER_LEN {
        return Err(ArtifactStreamSharedRingError::NotReady);
    }

    let buf = shared_buf_ptr(base_uva);
    let mut header = [0u8; ARTIFACT_STREAM_RECORD_HEADER_LEN];
    shared_read_bytes(buf, cap, cons, &mut header);
    let Some(kind) = ArtifactStreamRecordKind::from_raw(read_u16_le(&header, 0)) else {
        advance_after_invalid_record(hdr, cons, cap);
        return Err(ArtifactStreamSharedRingError::InvalidRecord);
    };
    if read_u16_le(&header, 2) != ARTIFACT_STREAM_RECORD_VERSION_V1 {
        advance_after_invalid_record(hdr, cons, cap);
        return Err(ArtifactStreamSharedRingError::InvalidRecord);
    }
    let payload_len = read_u32_le(&header, 4) as usize;
    if payload_len == 0 || payload_len > ARTIFACT_STREAM_RECORD_PAYLOAD_MAX {
        let skip = record_wire_len(payload_len).min(avail).max(1);
        hdr.cons
            .store(((cons + skip) % cap) as u32, Ordering::Release);
        hdr.invalid_records.fetch_add(1, Ordering::Relaxed);
        return Err(ArtifactStreamSharedRingError::TooLarge);
    }
    let need = record_wire_len(payload_len);
    if avail < need {
        return Err(ArtifactStreamSharedRingError::NotReady);
    }

    out.kind = kind;
    out.record_seq = read_u64_le(&header, 8);
    out.payload_len = payload_len as u32;
    out.payload = [0; ARTIFACT_STREAM_RECORD_PAYLOAD_MAX];
    shared_read_bytes(
        buf,
        cap,
        (cons + ARTIFACT_STREAM_RECORD_HEADER_LEN) % cap,
        &mut out.payload[..payload_len],
    );
    hdr.cons
        .store(((cons + need) % cap) as u32, Ordering::Release);
    Ok(())
}

pub fn drain_host_ack_records_into_klog_ring(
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
        match pop_record(base_uva, &mut record) {
            Ok(()) => {
                stats.records_seen = stats.records_seen.saturating_add(1);
                if record.kind != ArtifactStreamRecordKind::HostAck {
                    stats.skipped_non_ack_records = stats.skipped_non_ack_records.saturating_add(1);
                    continue;
                }
                stats.ack_records = stats.ack_records.saturating_add(1);
                match record.ack() {
                    Ok(ack) => match ring.artifact_accept_host_ack(
                        ack,
                        expected_stream_id,
                        expected_producer_id,
                    ) {
                        Ok(()) => {
                            stats.accepted_acks = stats.accepted_acks.saturating_add(1);
                        }
                        Err(err) => {
                            stats.rejected_acks = stats.rejected_acks.saturating_add(1);
                            stats.last_error = Some(err.as_str());
                        }
                    },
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

pub fn artifact_stream_descriptor_digest(descriptor: &ArtifactStreamDescriptorV1) -> [u8; 32] {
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

pub fn artifact_stream_control_page_producer_generation(
    binding: &ArtifactStreamControlPageStaticV1,
) -> u64 {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.artifact_stream.control_page.producer_generation.v1\0");
    hasher.update(binding.descriptor_digest.0);
    hasher.update(binding.stream_endpoint_descriptor_hash.0);
    hasher.update(binding.ack_endpoint_descriptor_hash.0);
    hasher.update(binding.producer_id.to_le_bytes());
    hasher.update(binding.stream_id.0);
    hasher.update(binding.chunk_seq_start.to_le_bytes());
    hasher.update(binding.stream_ring_base_pa.to_le_bytes());
    hasher.update(binding.stream_ring_len.to_le_bytes());
    hasher.update(binding.stream_ring_page_count.to_le_bytes());
    hasher.update(binding.record_ring_base_pa.to_le_bytes());
    hasher.update(binding.record_ring_len.to_le_bytes());
    hasher.update(binding.ack_ring_base_pa.to_le_bytes());
    hasher.update(binding.ack_ring_len.to_le_bytes());
    hasher.update(binding.lease_id.to_le_bytes());
    hasher.update(binding.address_space_incarnation.to_le_bytes());
    hasher.update(binding.mapping_epoch.to_le_bytes());
    hasher.update(binding.mapping_receipt_digest.0);
    hasher.update(binding.mapping_spans_digest.0);
    hasher.update(binding.control_page_self_pa.to_le_bytes());
    hasher.update(binding.control_page_len.to_le_bytes());
    hasher.update(binding.control_page_version.to_le_bytes());
    hasher.update(binding.control_page_header_len.to_le_bytes());
    hasher.update(binding.control_page_static_offset.to_le_bytes());
    hasher.update(binding.control_page_static_len.to_le_bytes());
    hasher.update(binding.control_page_dynamic_offset.to_le_bytes());
    hasher.update(binding.control_page_dynamic_len.to_le_bytes());
    hasher.update(binding.control_page_slots_offset.to_le_bytes());
    hasher.update(binding.control_page_slot_len.to_le_bytes());
    hasher.update(binding.control_page_slot_count.to_le_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 8];
    bytes.copy_from_slice(&digest[..8]);
    let generation = u64::from_le_bytes(bytes);
    if generation == 0 { 1 } else { generation }
}

pub fn artifact_stream_control_page_static_binding_digest(
    binding: &ArtifactStreamControlPageStaticV1,
) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.artifact_stream.control_page.static_binding.v1\0");
    hasher.update(binding.descriptor_schema_version.to_le_bytes());
    hasher.update(binding.descriptor_flags.to_le_bytes());
    hasher.update(binding.producer_kind.to_le_bytes());
    hasher.update(binding.xchan2_lane.to_le_bytes());
    hasher.update(binding.producer_id.to_le_bytes());
    hasher.update(binding.ring_base_res_id.to_le_bytes());
    hasher.update(binding.stream_id.0);
    hasher.update(binding.chunk_seq_start.to_le_bytes());
    hasher.update(binding.chunk_size.to_le_bytes());
    hasher.update(binding.ring_len.to_le_bytes());
    hasher.update(binding.doorbell_res_id.to_le_bytes());
    hasher.update(binding.ack_doorbell_res_id.to_le_bytes());
    hasher.update(binding.max_inflight_chunks.to_le_bytes());
    hasher.update(binding.max_fragment_bytes.to_le_bytes());
    hasher.update(binding.xchan2_ring_magic.to_le_bytes());
    hasher.update(binding.xchan2_ring_version.to_le_bytes());
    hasher.update(binding.descriptor_digest.0);
    hasher.update(binding.stream_endpoint_descriptor_hash.0);
    hasher.update(binding.ack_endpoint_descriptor_hash.0);
    hasher.update(binding.stream_ring_base_pa.to_le_bytes());
    hasher.update(binding.stream_ring_len.to_le_bytes());
    hasher.update(binding.stream_ring_page_count.to_le_bytes());
    hasher.update(binding.record_ring_base_pa.to_le_bytes());
    hasher.update(binding.record_ring_len.to_le_bytes());
    hasher.update(binding.ack_ring_base_pa.to_le_bytes());
    hasher.update(binding.ack_ring_len.to_le_bytes());
    hasher.update(binding.lease_id.to_le_bytes());
    hasher.update(binding.address_space_incarnation.to_le_bytes());
    hasher.update(binding.mapping_epoch.to_le_bytes());
    hasher.update(binding.mapping_receipt_digest.0);
    hasher.update(binding.mapping_spans_digest.0);
    hasher.update(binding.control_page_self_pa.to_le_bytes());
    hasher.update(binding.control_page_len.to_le_bytes());
    hasher.update(binding.control_page_version.to_le_bytes());
    hasher.update(binding.control_page_header_len.to_le_bytes());
    hasher.update(binding.producer_generation.to_le_bytes());
    hasher.update(binding.control_page_static_offset.to_le_bytes());
    hasher.update(binding.control_page_static_len.to_le_bytes());
    hasher.update(binding.control_page_dynamic_offset.to_le_bytes());
    hasher.update(binding.control_page_dynamic_len.to_le_bytes());
    hasher.update(binding.control_page_slots_offset.to_le_bytes());
    hasher.update(binding.control_page_slot_len.to_le_bytes());
    hasher.update(binding.control_page_slot_count.to_le_bytes());
    let digest = hasher.finalize();
    let mut bytes = [0u8; 32];
    bytes.copy_from_slice(&digest[..]);
    bytes
}

fn encode_pod_payload<T: KlogPod>(
    value: &T,
    out: &mut [u8; ARTIFACT_STREAM_RECORD_PAYLOAD_MAX],
) -> Result<usize, ArtifactStreamSharedRingError> {
    if T::BYTE_LEN > out.len() {
        return Err(ArtifactStreamSharedRingError::TooLarge);
    }
    value.encode_le(&mut out[..T::BYTE_LEN]);
    Ok(T::BYTE_LEN)
}

fn decode_descriptor_payload(
    bytes: &[u8],
) -> Result<ArtifactStreamDescriptorV1, ArtifactStreamSharedRingError> {
    if bytes.len() != <ArtifactStreamDescriptorV1 as KlogPod>::BYTE_LEN {
        return Err(ArtifactStreamSharedRingError::InvalidRecord);
    }
    Ok(ArtifactStreamDescriptorV1 {
        schema_version: read_u16_le(bytes, 0),
        flags: read_u16_le(bytes, 2),
        stream_id: TraceId128::from_bytes(read_16(bytes, 4)),
        producer_id: read_u32_le(bytes, 20),
        producer_kind: read_u16_le(bytes, 24),
        chunk_size: read_u32_le(bytes, 28),
        ring_base_res_id: read_u32_le(bytes, 32),
        ring_len: read_u32_le(bytes, 36),
        doorbell_res_id: read_u32_le(bytes, 40),
        ack_doorbell_res_id: read_u32_le(bytes, 44),
        chunk_seq_start: read_u64_le(bytes, 48),
        max_inflight_chunks: read_u16_le(bytes, 56),
        max_fragment_bytes: read_u16_le(bytes, 58),
        xchan2_lane: read_u16_le(bytes, 60),
        xchan2_reserved: read_u16_le(bytes, 62),
        xchan2_ring_magic: read_u32_le(bytes, 64),
        xchan2_ring_version: read_u32_le(bytes, 68),
        descriptor_digest: Digest256::from_bytes(read_32(bytes, 72)),
    })
}

fn decode_frame_payload(
    bytes: &[u8],
) -> Result<ArtifactChunkFrameV1, ArtifactStreamSharedRingError> {
    if bytes.len() != <ArtifactChunkFrameV1 as KlogPod>::BYTE_LEN {
        return Err(ArtifactStreamSharedRingError::InvalidRecord);
    }
    Ok(ArtifactChunkFrameV1 {
        stream_id: TraceId128::from_bytes(read_16(bytes, 0)),
        producer_id: read_u32_le(bytes, 16),
        chunk_seq: read_u64_le(bytes, 24),
        offset: read_u32_le(bytes, 32),
        len: read_u32_le(bytes, 36),
        total_len: read_u32_le(bytes, 40),
        flags: read_u32_le(bytes, 44),
        event_seq_first: read_u64_le(bytes, 48),
        event_seq_last: read_u64_le(bytes, 56),
        payload_digest: Digest256::from_bytes(read_32(bytes, 64)),
    })
}

pub(crate) fn decode_ack_payload(
    bytes: &[u8],
) -> Result<ArtifactAckV1, ArtifactStreamSharedRingError> {
    if bytes.len() != <ArtifactAckV1 as KlogPod>::BYTE_LEN {
        return Err(ArtifactStreamSharedRingError::InvalidRecord);
    }
    Ok(ArtifactAckV1 {
        stream_id: TraceId128::from_bytes(read_16(bytes, 0)),
        producer_id: read_u32_le(bytes, 16),
        chunk_seq: read_u64_le(bytes, 24),
        committed_offset: read_u32_le(bytes, 32),
        payload_digest: Digest256::from_bytes(read_32(bytes, 36)),
        host_commit_seq: read_u64_le(bytes, 72),
    })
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

fn advance_after_invalid_record(hdr: &ArtifactStreamSharedRingHeaderV1, cons: usize, cap: usize) {
    hdr.cons.store(((cons + 1) % cap) as u32, Ordering::Release);
    hdr.invalid_records.fetch_add(1, Ordering::Relaxed);
}

fn shared_header_ptr(base_uva: usize) -> *mut ArtifactStreamSharedRingHeaderV1 {
    base_uva as *mut ArtifactStreamSharedRingHeaderV1
}

fn shared_header_size() -> usize {
    core::mem::size_of::<ArtifactStreamSharedRingHeaderV1>()
}

fn shared_buf_ptr(base_uva: usize) -> *mut u8 {
    (base_uva + shared_header_size()) as *mut u8
}

fn shared_buf_size(total_len: usize) -> usize {
    total_len.saturating_sub(shared_header_size())
}

fn shared_ring_used(prod: usize, cons: usize, cap: usize) -> usize {
    if prod >= cons {
        prod - cons
    } else {
        cap - (cons - prod)
    }
}

fn record_wire_len(payload_len: usize) -> usize {
    align_up(
        ARTIFACT_STREAM_RECORD_HEADER_LEN.saturating_add(payload_len),
        8,
    )
}

fn align_up(value: usize, align: usize) -> usize {
    (value + align - 1) & !(align - 1)
}

fn shared_write_bytes(buf: *mut u8, cap: usize, off: usize, src: &[u8]) {
    for (i, b) in src.iter().enumerate() {
        let idx = (off + i) % cap;
        unsafe {
            *buf.add(idx) = *b;
        }
    }
}

fn shared_read_bytes(buf: *mut u8, cap: usize, off: usize, dst: &mut [u8]) {
    for (i, b) in dst.iter_mut().enumerate() {
        let idx = (off + i) % cap;
        unsafe {
            *b = *buf.add(idx);
        }
    }
}

fn write_u16_le(out: &mut [u8], offset: usize, value: u16) {
    out[offset..offset + 2].copy_from_slice(&value.to_le_bytes());
}

fn write_u32_le(out: &mut [u8], offset: usize, value: u32) {
    out[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
}

fn write_u64_le(out: &mut [u8], offset: usize, value: u64) {
    out[offset..offset + 8].copy_from_slice(&value.to_le_bytes());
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

fn read_16(bytes: &[u8], offset: usize) -> [u8; 16] {
    let mut out = [0u8; 16];
    out.copy_from_slice(&bytes[offset..offset + 16]);
    out
}

fn read_32(bytes: &[u8], offset: usize) -> [u8; 32] {
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes[offset..offset + 32]);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::trace::klog2::KlogAlignedBuffer;
    use crate::xchan2::{
        XChan2EndpointV2Binding, artifact_stream_endpoint_v2, net_socket_v1_endpoint_v2,
    };
    use abi::klog2::{ActorId, GateVerdictCode, KlogEventId, KlogGateVerdict, KlogProducerKind};
    use abi::proof::{Digest256, TraceId128};
    use std::vec::Vec;

    #[test]
    fn display_initial_export_request_freezes_native_window_writers_and_events() {
        let request = display_initial_image_export_request_v1();
        assert_eq!(
            abi::initial_image_export::validate_display_initial_image_export_request_v1(&request),
            Ok(())
        );
        assert_eq!((request.flags, request.reserved0), (0, 0));
        assert_eq!(
            (
                request.region_count,
                request.event_count,
                request.bundle_count
            ),
            (7, 2, 1)
        );
        let mut next = 0x0000_0003_0E00_0000;
        for (index, region) in request.regions.iter().enumerate() {
            assert_eq!(region.start_va, next);
            assert_eq!(region.byte_len, if index == 0 { 524288 } else { 4096 });
            assert_eq!(region.writer_domain, [1, 1, 2, 2, 1, 1, 3][index]);
            assert_eq!(region.guest_perms, [3, 3, 1, 1, 3, 3, 1][index]);
            assert_eq!((region.reserved0, region.reserved1), (0, 0));
            next += region.byte_len;
        }
        assert_eq!(next, 0x0000_0003_0E08_6000);
        assert_eq!((next - request.regions[0].start_va) / 4096, 134);
        for event in request.events {
            assert_eq!((event.rate, event.burst), (1, 8));
        }
    }

    fn descriptor() -> ArtifactStreamDescriptorV1 {
        let mut descriptor = ArtifactStreamDescriptorV1 {
            schema_version: 1,
            flags: 0,
            stream_id: TraceId128::from_bytes([0x11; 16]),
            producer_id: 7,
            producer_kind: 1,
            chunk_size: 4096,
            ring_base_res_id: 10,
            ring_len: 4096,
            doorbell_res_id: 11,
            ack_doorbell_res_id: 12,
            chunk_seq_start: 3,
            max_inflight_chunks: 4,
            max_fragment_bytes: 4096,
            xchan2_lane: XChan2LaneId::ArtifactStream.as_raw(),
            xchan2_reserved: 0,
            xchan2_ring_magic: KLOG2_ARTIFACT_STREAM_RING_MAGIC,
            xchan2_ring_version: KLOG2_ARTIFACT_STREAM_RING_VERSION_V1,
            descriptor_digest: Digest256::zero(),
        };
        descriptor.descriptor_digest =
            Digest256::from_bytes(artifact_stream_descriptor_digest(&descriptor));
        descriptor
    }

    fn descriptor_for_klog_ring(
        stream_id: TraceId128,
        producer_id: u32,
        producer_kind: KlogProducerKind,
        chunk_seq_start: u64,
        chunk_size: u32,
    ) -> ArtifactStreamDescriptorV1 {
        let mut descriptor = ArtifactStreamDescriptorV1 {
            schema_version: 1,
            flags: 0,
            stream_id,
            producer_id,
            producer_kind: producer_kind as u16,
            chunk_size,
            ring_base_res_id: 10,
            ring_len: 4096,
            doorbell_res_id: 11,
            ack_doorbell_res_id: 12,
            chunk_seq_start,
            max_inflight_chunks: 4,
            max_fragment_bytes: chunk_size.min(u16::MAX as u32) as u16,
            xchan2_lane: XChan2LaneId::ArtifactStream.as_raw(),
            xchan2_reserved: 0,
            xchan2_ring_magic: KLOG2_ARTIFACT_STREAM_RING_MAGIC,
            xchan2_ring_version: KLOG2_ARTIFACT_STREAM_RING_VERSION_V1,
            descriptor_digest: Digest256::zero(),
        };
        descriptor.descriptor_digest =
            Digest256::from_bytes(artifact_stream_descriptor_digest(&descriptor));
        descriptor
    }

    fn frame(seq: u64, digest: [u8; 32]) -> ArtifactChunkFrameV1 {
        ArtifactChunkFrameV1 {
            stream_id: TraceId128::from_bytes([0x11; 16]),
            producer_id: 7,
            chunk_seq: seq,
            offset: 0,
            len: 64,
            total_len: 64,
            flags: 0,
            event_seq_first: 1,
            event_seq_last: 2,
            payload_digest: Digest256::from_bytes(digest),
        }
    }

    fn ack(seq: u64, digest: [u8; 32], committed_offset: u32) -> ArtifactAckV1 {
        ack_with_host_commit_seq(seq, digest, committed_offset, 1)
    }

    fn ack_with_host_commit_seq(
        seq: u64,
        digest: [u8; 32],
        committed_offset: u32,
        host_commit_seq: u64,
    ) -> ArtifactAckV1 {
        ArtifactAckV1 {
            stream_id: TraceId128::from_bytes([0x11; 16]),
            producer_id: 7,
            chunk_seq: seq,
            committed_offset,
            payload_digest: Digest256::from_bytes(digest),
            host_commit_seq,
        }
    }

    fn make_shared_ring(total_len: usize) -> (usize, Vec<u64>) {
        let words = total_len.div_ceil(core::mem::size_of::<u64>());
        let mut backing = vec![0u64; words.max(1)];
        let base_uva = backing.as_mut_ptr() as usize;
        init_shared_ring(base_uva, total_len).expect("shared artifact ring init");
        (base_uva, backing)
    }

    fn primary_stream_endpoint(descriptor: &ArtifactStreamDescriptorV1) -> XChan2EndpointV2 {
        artifact_stream_endpoint_v2(XChan2EndpointV2Binding {
            trace_id: artifact_stream_trace_id_as_u128(descriptor.stream_id),
            doorbell_res_id: descriptor.doorbell_res_id,
            doorbell_rights: 0b11,
            doorbell_mac: 0xAA55,
            lease_res_id: 33,
            lease_epoch: 1,
            lease_expiry_tick: 1_000,
            ring_base_uva: 0x4000,
            ring_len: descriptor.ring_len,
            max_inflight: descriptor.max_inflight_chunks as u32,
        })
    }

    fn primary_ack_endpoint(descriptor: &ArtifactStreamDescriptorV1) -> XChan2EndpointV2 {
        artifact_stream_endpoint_v2(XChan2EndpointV2Binding {
            trace_id: artifact_stream_trace_id_as_u128(descriptor.stream_id),
            doorbell_res_id: descriptor.ack_doorbell_res_id,
            doorbell_rights: 0b11,
            doorbell_mac: 0xBB66,
            lease_res_id: 34,
            lease_epoch: 1,
            lease_expiry_tick: 1_000,
            ring_base_uva: 0x8000,
            ring_len: 4096,
            max_inflight: descriptor.max_inflight_chunks as u32,
        })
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
    fn primary_xchan2_transport_authority_accepts_matching_stream_and_ack_endpoints() {
        let descriptor = descriptor();

        assert_eq!(
            validate_primary_xchan2_transport_authority(
                &descriptor,
                primary_stream_endpoint(&descriptor),
                primary_ack_endpoint(&descriptor),
                10,
            ),
            Ok(())
        );
    }

    #[test]
    fn primary_xchan2_transport_authority_rejects_unsealed_or_missing_doorbell_authority() {
        let descriptor = descriptor();
        let mut stream_endpoint = primary_stream_endpoint(&descriptor);
        stream_endpoint.doorbell_mac = 0;
        stream_endpoint = stream_endpoint.sealed();

        assert_eq!(
            validate_primary_xchan2_transport_authority(
                &descriptor,
                stream_endpoint,
                primary_ack_endpoint(&descriptor),
                10,
            ),
            Err(ArtifactStreamPrimaryTransportError::StreamEndpointInvalid(
                XChan2ValidationError::MissingDoorbellAuthority
            ))
        );
    }

    #[test]
    fn primary_xchan2_transport_authority_rejects_wrong_ack_doorbell() {
        let descriptor = descriptor();
        let wrong_ack_endpoint = artifact_stream_endpoint_v2(XChan2EndpointV2Binding {
            trace_id: artifact_stream_trace_id_as_u128(descriptor.stream_id),
            doorbell_res_id: descriptor.doorbell_res_id,
            doorbell_rights: 0b11,
            doorbell_mac: 0xBB66,
            lease_res_id: 34,
            lease_epoch: 1,
            lease_expiry_tick: 1_000,
            ring_base_uva: 0x8000,
            ring_len: 4096,
            max_inflight: descriptor.max_inflight_chunks as u32,
        });

        assert_eq!(
            validate_primary_xchan2_transport_authority(
                &descriptor,
                primary_stream_endpoint(&descriptor),
                wrong_ack_endpoint,
                10,
            ),
            Err(ArtifactStreamPrimaryTransportError::AckDoorbellMismatch)
        );
    }

    #[test]
    fn primary_xchan2_transport_authority_rejects_wrong_lane_endpoint() {
        let descriptor = descriptor();
        let wrong_lane_endpoint = net_socket_v1_endpoint_v2(XChan2EndpointV2Binding {
            trace_id: artifact_stream_trace_id_as_u128(descriptor.stream_id),
            doorbell_res_id: descriptor.doorbell_res_id,
            doorbell_rights: 0b11,
            doorbell_mac: 0xAA55,
            lease_res_id: 33,
            lease_epoch: 1,
            lease_expiry_tick: 1_000,
            ring_base_uva: 0x4000,
            ring_len: descriptor.ring_len,
            max_inflight: descriptor.max_inflight_chunks as u32,
        });

        assert_eq!(
            validate_primary_xchan2_transport_authority(
                &descriptor,
                wrong_lane_endpoint,
                primary_ack_endpoint(&descriptor),
                10,
            ),
            Err(ArtifactStreamPrimaryTransportError::StreamEndpointLaneMismatch)
        );
    }

    #[test]
    fn primary_xchan2_transport_authority_rejects_shared_descriptor_doorbell() {
        let mut descriptor = descriptor();
        descriptor.ack_doorbell_res_id = descriptor.doorbell_res_id;
        descriptor.descriptor_digest =
            Digest256::from_bytes(artifact_stream_descriptor_digest(&descriptor));

        assert_eq!(
            validate_primary_xchan2_transport_authority(
                &descriptor,
                primary_stream_endpoint(&descriptor),
                primary_ack_endpoint(&descriptor),
                10,
            ),
            Err(ArtifactStreamPrimaryTransportError::SharedDoorbell)
        );
    }

    #[test]
    fn control_page_descriptor_flag_is_hash_bound_and_unknown_flags_fail_closed() {
        let mut control_page = descriptor();
        control_page.flags = abi::klog2::ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1;
        control_page.descriptor_digest =
            Digest256::from_bytes(artifact_stream_descriptor_digest(&control_page));
        assert!(ArtifactStreamRing::<4>::new(control_page).is_ok());
        assert!(
            validate_primary_xchan2_transport_authority(
                &control_page,
                primary_stream_endpoint(&control_page),
                primary_ack_endpoint(&control_page),
                10,
            )
            .is_ok()
        );

        let mut unknown = control_page;
        unknown.flags |= 1 << 15;
        unknown.descriptor_digest =
            Digest256::from_bytes(artifact_stream_descriptor_digest(&unknown));
        assert_eq!(
            ArtifactStreamRing::<4>::new(unknown).err(),
            Some(ArtifactStreamRingError::InvalidDescriptor)
        );
        assert_eq!(
            validate_primary_xchan2_transport_authority(
                &unknown,
                primary_stream_endpoint(&unknown),
                primary_ack_endpoint(&unknown),
                10,
            ),
            Err(ArtifactStreamPrimaryTransportError::InvalidDescriptor)
        );
    }

    #[test]
    fn control_page_static_binding_digest_is_canonical_and_self_excluding() {
        let descriptor = descriptor();
        let mut binding = ArtifactStreamControlPageStaticV1 {
            descriptor_schema_version: descriptor.schema_version,
            descriptor_flags: abi::klog2::ARTIFACT_STREAM_DESCRIPTOR_FLAG_CONTROL_PAGE_V1,
            producer_kind: descriptor.producer_kind,
            xchan2_lane: descriptor.xchan2_lane,
            producer_id: descriptor.producer_id,
            ring_base_res_id: descriptor.ring_base_res_id,
            stream_id: descriptor.stream_id,
            chunk_seq_start: descriptor.chunk_seq_start,
            chunk_size: descriptor.chunk_size,
            ring_len: descriptor.ring_len,
            doorbell_res_id: descriptor.doorbell_res_id,
            ack_doorbell_res_id: descriptor.ack_doorbell_res_id,
            max_inflight_chunks: descriptor.max_inflight_chunks,
            max_fragment_bytes: descriptor.max_fragment_bytes,
            xchan2_ring_magic: descriptor.xchan2_ring_magic,
            xchan2_ring_version: descriptor.xchan2_ring_version,
            descriptor_digest: descriptor.descriptor_digest,
            stream_ring_base_pa: 0x1000,
            stream_ring_len: descriptor.ring_len,
            stream_ring_page_count: 1,
            record_ring_base_pa: 0x2000,
            record_ring_len: 4096,
            ack_ring_base_pa: 0x3000,
            ack_ring_len: 4096,
            mapping_epoch: 1,
            ..ArtifactStreamControlPageStaticV1::default()
        };
        let producer_generation = artifact_stream_control_page_producer_generation(&binding);
        assert_ne!(producer_generation, 0);
        binding.producer_generation = producer_generation;
        let canonical = artifact_stream_control_page_static_binding_digest(&binding);
        binding.static_binding_digest = Digest256::from_bytes([0xa5; 32]);
        binding.reserved4 = u16::MAX;

        assert_eq!(
            artifact_stream_control_page_static_binding_digest(&binding),
            canonical
        );

        let mut changed = binding;
        changed.stream_ring_base_pa = changed.stream_ring_base_pa.saturating_add(4096);
        assert_ne!(
            artifact_stream_control_page_producer_generation(&changed),
            producer_generation
        );
        assert_ne!(
            artifact_stream_control_page_static_binding_digest(&changed),
            canonical
        );

        let mut changed_epoch = binding;
        changed_epoch.mapping_epoch = changed_epoch.mapping_epoch.saturating_add(1);
        assert_ne!(
            artifact_stream_control_page_producer_generation(&changed_epoch),
            producer_generation
        );
        assert_ne!(
            artifact_stream_control_page_static_binding_digest(&changed_epoch),
            canonical
        );
    }

    #[test]
    fn artifact_stream_ring_rejects_wrong_lane_descriptor() {
        let mut descriptor = descriptor();
        descriptor.xchan2_lane = XChan2LaneId::ProcIpc.as_raw();
        assert_eq!(
            ArtifactStreamRing::<4>::new(descriptor).err(),
            Some(ArtifactStreamRingError::InvalidDescriptor)
        );
    }

    #[test]
    fn artifact_stream_ring_rejects_tampered_descriptor_digest() {
        let mut descriptor = descriptor();
        descriptor.ring_len = descriptor.ring_len.saturating_add(1);
        assert_eq!(
            ArtifactStreamRing::<4>::new(descriptor).err(),
            Some(ArtifactStreamRingError::InvalidDescriptor)
        );
    }

    #[test]
    fn artifact_stream_ring_duplicate_same_digest_is_idempotent() {
        let mut ring = ArtifactStreamRing::<4>::new(descriptor()).expect("ring");
        let frame = frame(3, [0x44; 32]);
        assert_eq!(ring.publish_frame(frame), Ok(true));
        assert_eq!(ring.publish_frame(frame), Ok(false));
        assert!(!ring.status().invalidated);
    }

    #[test]
    fn artifact_stream_ring_duplicate_different_digest_invalidates() {
        let mut ring = ArtifactStreamRing::<4>::new(descriptor()).expect("ring");
        assert_eq!(ring.publish_frame(frame(3, [0x44; 32])), Ok(true));
        assert_eq!(
            ring.publish_frame(frame(3, [0x45; 32])),
            Err(ArtifactStreamRingError::DuplicateConflict)
        );
        let status = ring.status();
        assert!(status.invalidated);
        assert_eq!(
            status.invalidation_reason,
            Some(ArtifactStreamRingError::DuplicateConflict)
        );
    }

    #[test]
    fn artifact_stream_ring_missing_chunk_seq_invalidates() {
        let mut ring = ArtifactStreamRing::<4>::new(descriptor()).expect("ring");
        assert_eq!(
            ring.publish_frame(frame(4, [0x44; 32])),
            Err(ArtifactStreamRingError::SequenceGap)
        );
        assert!(ring.status().invalidated);
    }

    #[test]
    fn artifact_stream_ring_rejects_frame_offset_len_overflow() {
        let mut ring = ArtifactStreamRing::<4>::new(descriptor()).expect("ring");
        let mut frame = frame(3, [0x44; 32]);
        frame.offset = u32::MAX;
        frame.len = 2;
        assert_eq!(
            ring.publish_frame(frame),
            Err(ArtifactStreamRingError::FrameBounds)
        );
        assert!(!ring.status().invalidated);
    }

    #[test]
    fn artifact_stream_ring_wrong_digest_ack_does_not_complete() {
        let mut ring = ArtifactStreamRing::<4>::new(descriptor()).expect("ring");
        assert_eq!(ring.publish_frame(frame(3, [0x44; 32])), Ok(true));
        assert_eq!(
            ring.accept_host_ack(ack(3, [0x45; 32], 64)),
            Err(ArtifactStreamRingError::DigestMismatch)
        );
        let status = ring.status();
        assert_eq!(status.acked_chunks, 0);
        assert!(!status.complete);
    }

    #[test]
    fn artifact_stream_ring_ack_regression_rejected() {
        let mut ring = ArtifactStreamRing::<4>::new(descriptor()).expect("ring");
        assert_eq!(ring.publish_frame(frame(3, [0x44; 32])), Ok(true));
        assert_eq!(ring.accept_host_ack(ack(3, [0x44; 32], 64)), Ok(true));
        assert_eq!(
            ring.accept_host_ack(ack_with_host_commit_seq(3, [0x44; 32], 32, 2)),
            Err(ArtifactStreamRingError::AckRegression)
        );
        assert!(ring.status().complete);
    }

    #[test]
    fn artifact_stream_ring_stale_host_commit_seq_ack_invalidates_completion() {
        let mut ring = ArtifactStreamRing::<4>::new(descriptor()).expect("ring");
        let first_ack = ack_with_host_commit_seq(3, [0x44; 32], 64, 7);
        assert_eq!(ring.publish_frame(frame(3, [0x44; 32])), Ok(true));
        assert_eq!(ring.accept_host_ack(first_ack), Ok(true));
        assert!(ring.status().complete);

        assert_eq!(
            ring.accept_host_ack(first_ack),
            Err(ArtifactStreamRingError::HostCommitSeqReplay)
        );
        let status = ring.status();
        assert!(status.invalidated);
        assert!(!status.complete);
        assert_eq!(
            status.invalidation_reason,
            Some(ArtifactStreamRingError::HostCommitSeqReplay)
        );
    }

    #[test]
    fn artifact_stream_ring_matching_ack_completes_chunk() {
        let mut ring = ArtifactStreamRing::<4>::new(descriptor()).expect("ring");
        assert_eq!(ring.publish_frame(frame(3, [0x44; 32])), Ok(true));
        assert_eq!(ring.accept_host_ack(ack(3, [0x44; 32], 64)), Ok(true));
        let status = ring.status();
        assert_eq!(status.published_chunks, 1);
        assert_eq!(status.acked_chunks, 1);
        assert!(status.complete);
    }

    #[test]
    fn artifact_stream_shared_ring_descriptor_frame_ack_roundtrip() {
        let (base_uva, _backing) = make_shared_ring(1024);
        let descriptor = descriptor();
        let frame = frame(3, [0x44; 32]);
        let ack = ack(3, [0x44; 32], 64);

        push_descriptor_record(base_uva, 1, &descriptor).expect("push descriptor");
        push_frame_record(base_uva, 2, &frame).expect("push frame");
        push_ack_record(base_uva, 3, &ack).expect("push ack");

        let mut record = ArtifactStreamRecordV1::default();
        pop_record(base_uva, &mut record).expect("pop descriptor");
        assert_eq!(record.kind, ArtifactStreamRecordKind::Descriptor);
        assert_eq!(record.record_seq, 1);
        assert_eq!(record.descriptor().expect("decode descriptor"), descriptor);

        pop_record(base_uva, &mut record).expect("pop frame");
        assert_eq!(record.kind, ArtifactStreamRecordKind::ChunkFrame);
        assert_eq!(record.record_seq, 2);
        assert_eq!(record.frame().expect("decode frame"), frame);

        pop_record(base_uva, &mut record).expect("pop ack");
        assert_eq!(record.kind, ArtifactStreamRecordKind::HostAck);
        assert_eq!(record.record_seq, 3);
        assert_eq!(record.ack().expect("decode ack"), ack);

        assert_eq!(
            pop_record(base_uva, &mut record),
            Err(ArtifactStreamSharedRingError::Empty)
        );
    }

    #[test]
    fn artifact_stream_shared_ring_feeds_validation_model() {
        let (base_uva, _backing) = make_shared_ring(1024);
        let descriptor = descriptor();
        let frame = frame(3, [0x44; 32]);
        let ack = ack(3, [0x44; 32], 64);
        push_descriptor_record(base_uva, 1, &descriptor).expect("push descriptor");
        push_frame_record(base_uva, 2, &frame).expect("push frame");
        push_ack_record(base_uva, 3, &ack).expect("push ack");

        let mut record = ArtifactStreamRecordV1::default();
        pop_record(base_uva, &mut record).expect("pop descriptor");
        let mut validation_ring =
            ArtifactStreamRing::<4>::new(record.descriptor().expect("decode descriptor"))
                .expect("validation ring");
        pop_record(base_uva, &mut record).expect("pop frame");
        assert_eq!(
            validation_ring.publish_frame(record.frame().expect("decode frame")),
            Ok(true)
        );
        pop_record(base_uva, &mut record).expect("pop ack");
        assert_eq!(
            validation_ring.accept_host_ack(record.ack().expect("decode ack")),
            Ok(true)
        );
        assert!(validation_ring.status().complete);
    }

    #[test]
    fn klog2_chunk_publish_creates_artifact_frame_with_digest() {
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

        let snapshot = ring.frozen_chunk_snapshot(0).expect("frozen snapshot");
        let chunk_bytes = ring.frozen_chunk_bytes(0).expect("frozen bytes").to_vec();
        let stream_id = TraceId128::from_bytes([0x44; 16]);
        let descriptor = descriptor_for_klog_ring(
            stream_id,
            1,
            KlogProducerKind::DisplayOS,
            snapshot.chunk_seq,
            chunk_bytes.len() as u32,
        );
        let mut stream = ArtifactStreamRing::<4>::new(descriptor).expect("artifact stream");

        let frame = publish_klog2_chunk_as_artifact_frame(
            &ring,
            &mut stream,
            snapshot.chunk_seq,
            0,
            &chunk_bytes,
        )
        .expect("publish frame");

        assert_eq!(frame.stream_id, stream_id);
        assert_eq!(frame.producer_id, 1);
        assert_eq!(frame.chunk_seq, snapshot.chunk_seq);
        assert_eq!(frame.offset, 0);
        assert_eq!(frame.total_len, chunk_bytes.len() as u32);
        assert_eq!(
            frame.payload_digest,
            Digest256::from_bytes(artifact_chunk_payload_digest(&chunk_bytes))
        );
        assert_eq!(stream.status().published_chunks, 1);
        assert_eq!(stream.status().acked_chunks, 0);
        assert_eq!(ring.frozen_chunk_count(), 1);
        let after = ring.frozen_chunk_snapshot(0).expect("frozen snapshot");
        assert_eq!(after.observed_drain_offset, snapshot.observed_drain_offset);
    }

    #[test]
    fn klog2_chunk_publish_rejects_payload_digest_mismatch_without_cursor_advance() {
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

        let snapshot = ring.frozen_chunk_snapshot(0).expect("frozen snapshot");
        let mut chunk_bytes = ring.frozen_chunk_bytes(0).expect("frozen bytes").to_vec();
        chunk_bytes[0] ^= 0xff;
        let descriptor = descriptor_for_klog_ring(
            TraceId128::from_bytes([0x44; 16]),
            1,
            KlogProducerKind::DisplayOS,
            snapshot.chunk_seq,
            chunk_bytes.len() as u32,
        );
        let mut stream = ArtifactStreamRing::<4>::new(descriptor).expect("artifact stream");

        assert_eq!(
            publish_klog2_chunk_as_artifact_frame(
                &ring,
                &mut stream,
                snapshot.chunk_seq,
                0,
                &chunk_bytes,
            ),
            Err(ArtifactStreamRingError::DigestMismatch)
        );
        assert_eq!(stream.status().published_chunks, 0);
        assert_eq!(ring.frozen_chunk_count(), 1);
        let after = ring.frozen_chunk_snapshot(0).expect("frozen snapshot");
        assert_eq!(after.observed_drain_offset, snapshot.observed_drain_offset);
    }

    #[test]
    fn ack_record_drain_advances_klog_consumer_after_digest_match() {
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
        let (base_uva, _backing) = make_shared_ring(512);
        push_ack_record(base_uva, 1, &ack).expect("push ack");

        let stats = drain_host_ack_records_into_klog_ring(base_uva, &mut ring, stream_id, 1);
        assert_eq!(stats.records_seen, 1);
        assert_eq!(stats.ack_records, 1);
        assert_eq!(stats.accepted_acks, 1);
        assert_eq!(stats.rejected_acks, 0);
        assert_eq!(ring.frozen_chunk_count(), 0);
    }

    #[test]
    fn ack_record_drain_rejects_wrong_digest_without_cursor_advance() {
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
        let (base_uva, _backing) = make_shared_ring(512);
        push_ack_record(base_uva, 1, &ack).expect("push ack");

        let stats = drain_host_ack_records_into_klog_ring(base_uva, &mut ring, stream_id, 1);
        assert_eq!(stats.records_seen, 1);
        assert_eq!(stats.ack_records, 1);
        assert_eq!(stats.accepted_acks, 0);
        assert_eq!(stats.rejected_acks, 1);
        assert_eq!(stats.last_error, Some("digest_mismatch"));
        assert_eq!(ring.frozen_chunk_count(), 1);
    }

    #[test]
    fn artifact_stream_shared_ring_overflow_latches_drop() {
        let total_len = core::mem::size_of::<ArtifactStreamSharedRingHeaderV1>() + 128;
        let (base_uva, _backing) = make_shared_ring(total_len);
        push_descriptor_record(base_uva, 1, &descriptor()).expect("first descriptor fits");
        assert_eq!(
            push_frame_record(base_uva, 2, &frame(3, [0x44; 32])),
            Err(ArtifactStreamSharedRingError::Full)
        );
        assert_eq!(shared_ring_drops_total(base_uva), 1);
    }

    #[test]
    fn artifact_stream_shared_ring_rejects_uninitialized_buffer() {
        let mut backing = vec![0u64; 128];
        let base_uva = backing.as_mut_ptr() as usize;
        assert_eq!(
            push_frame_record(base_uva, 1, &frame(3, [0x44; 32])),
            Err(ArtifactStreamSharedRingError::NotReady)
        );
        let mut record = ArtifactStreamRecordV1::default();
        assert_eq!(
            pop_record(base_uva, &mut record),
            Err(ArtifactStreamSharedRingError::NotReady)
        );
    }

    // Detached host byte fixtures only: these tests do not construct a mapping
    // owner, emulate release/acquire publication, or prove live ACK acceptance.
    fn split_ring_fixture(
        kind: ArtifactStreamSplitRingKindV2,
    ) -> (Vec<u8>, Vec<u8>, ArtifactStreamSplitRingBindingV2) {
        let binding = ArtifactStreamSplitRingBindingV2 {
            kind,
            export_generation: 7,
            export_identity_digest: Digest256::from_bytes([0x41; 32]),
        };
        let mut producer = vec![0; ARTIFACT_STREAM_SPLIT_PAGE_BYTES_V2];
        let mut consumer = producer.clone();
        init_split_ring_producer_page_v2(&mut producer, binding).unwrap();
        init_split_ring_consumer_page_v2(&mut consumer, binding).unwrap();
        (producer, consumer, binding)
    }

    fn append_split_ring_fixture(
        producer: &mut [u8],
        consumer: &[u8],
        binding: ArtifactStreamSplitRingBindingV2,
        record: &ArtifactStreamSplitRecordBytesV2,
    ) {
        let (next, writes) = {
            let snapshot =
                ArtifactStreamSplitRingSnapshotV2::validate(producer, consumer, binding).unwrap();
            (
                snapshot.producer_cursor_after(record).unwrap(),
                snapshot.record_writes(record).unwrap(),
            )
        };
        for (offset, bytes) in writes {
            producer[offset..offset + bytes.len()].copy_from_slice(bytes);
        }
        write_u64_le(producer, ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2, next);
    }

    #[test]
    fn artifact_stream_split_v2_layout_and_single_page_initialization() {
        assert_eq!(ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2, 96);
        assert_eq!(ARTIFACT_STREAM_SPLIT_CAPACITY_V2, 4000);
        assert_eq!(ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2, 64);
        assert_eq!(ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2 % 8, 0);
        let (producer, consumer, binding) =
            split_ring_fixture(ArtifactStreamSplitRingKindV2::Records);
        assert_eq!(&producer[..4], b"KAS2");
        assert_eq!(read_u16_le(&producer, 4), 2);
        assert_eq!(read_u16_le(&producer, 6), 1);
        assert_eq!(read_u16_le(&consumer, 6), 2);
        assert_eq!(read_u16_le(&producer, 8), 1);
        assert_eq!(read_u32_le(&producer, 12), 96);
        assert_eq!(read_u32_le(&producer, 16), 4096);
        assert_eq!(read_u32_le(&producer, 20), 4000);
        assert_eq!(read_u64_le(&producer, 24), 7);
        assert_eq!(&producer[32..64], binding.export_identity_digest.as_bytes());
        assert!(producer[64..].iter().all(|byte| *byte == 0));
        assert!(consumer[64..].iter().all(|byte| *byte == 0));
        let mut repeated = producer.clone();
        assert_eq!(
            init_split_ring_producer_page_v2(&mut repeated, binding),
            Err(ArtifactStreamSplitRingErrorV2::AlreadyInitialized)
        );
        assert_eq!(repeated, producer);
        let mut nonzero = vec![0; ARTIFACT_STREAM_SPLIT_PAGE_BYTES_V2];
        nonzero[4095] = 1;
        let before = nonzero.clone();
        assert_eq!(
            init_split_ring_consumer_page_v2(&mut nonzero, binding),
            Err(ArtifactStreamSplitRingErrorV2::AlreadyInitialized)
        );
        assert_eq!(nonzero, before);
        for invalid in [
            ArtifactStreamSplitRingBindingV2 {
                export_generation: 0,
                ..binding
            },
            ArtifactStreamSplitRingBindingV2 {
                export_generation: u64::MAX,
                ..binding
            },
            ArtifactStreamSplitRingBindingV2 {
                export_identity_digest: Digest256::zero(),
                ..binding
            },
        ] {
            let mut untouched = vec![0; ARTIFACT_STREAM_SPLIT_PAGE_BYTES_V2];
            assert_eq!(
                init_split_ring_producer_page_v2(&mut untouched, invalid),
                Err(ArtifactStreamSplitRingErrorV2::InvalidBinding)
            );
            assert!(untouched.iter().all(|byte| *byte == 0));
            assert_eq!(
                ArtifactStreamSplitRingSnapshotV2::validate(&producer, &consumer, invalid).err(),
                Some(ArtifactStreamSplitRingErrorV2::InvalidBinding)
            );
        }
    }

    #[test]
    fn artifact_stream_split_v2_preserves_all_v1_record_bytes_and_payload_decoders() {
        let descriptor = descriptor();
        let frame = frame(3, [0x44; 32]);
        let ack = ack(3, [0x44; 32], 64);
        let cases = [
            ArtifactStreamSplitRecordBytesV2::descriptor(9, &descriptor),
            ArtifactStreamSplitRecordBytesV2::frame(9, &frame),
            ArtifactStreamSplitRecordBytesV2::ack(9, &ack),
        ];
        for bytes in cases {
            let (base, backing) = make_shared_ring(512);
            match bytes.kind {
                ArtifactStreamRecordKind::Descriptor => {
                    push_descriptor_record(base, 9, &descriptor)
                }
                ArtifactStreamRecordKind::ChunkFrame => push_frame_record(base, 9, &frame),
                ArtifactStreamRecordKind::HostAck => push_ack_record(base, 9, &ack),
                ArtifactStreamRecordKind::ConfiguredHostAck => unreachable!(),
            }
            .unwrap();
            let v1_bytes: Vec<u8> = backing.iter().flat_map(|word| word.to_ne_bytes()).collect();
            let start = core::mem::size_of::<ArtifactStreamSharedRingHeaderV1>();
            assert_eq!(&v1_bytes[start..start + bytes.len], bytes.as_bytes());
            let mut v1_record = ArtifactStreamRecordV1::default();
            pop_record(base, &mut v1_record).unwrap();
            let kind = if bytes.kind == ArtifactStreamRecordKind::HostAck {
                ArtifactStreamSplitRingKindV2::Acknowledgements
            } else {
                ArtifactStreamSplitRingKindV2::Records
            };
            let (mut producer, consumer, binding) = split_ring_fixture(kind);
            append_split_ring_fixture(&mut producer, &consumer, binding, &bytes);
            let before = (producer.clone(), consumer.clone());
            let snapshot =
                ArtifactStreamSplitRingSnapshotV2::validate(&producer, &consumer, binding).unwrap();
            let (record, next) = snapshot.read_record().unwrap();
            assert_eq!(record, v1_record);
            assert_eq!(next, bytes.len as u64);
            assert_eq!(snapshot.consumer_cursor(), 0);
            assert_eq!(snapshot.read_record().unwrap(), (record, next));
            match record.kind {
                ArtifactStreamRecordKind::Descriptor => {
                    assert_eq!(record.descriptor().unwrap(), descriptor)
                }
                ArtifactStreamRecordKind::ChunkFrame => assert_eq!(record.frame().unwrap(), frame),
                ArtifactStreamRecordKind::HostAck => assert_eq!(record.ack().unwrap(), ack),
                ArtifactStreamRecordKind::ConfiguredHostAck => unreachable!(),
            }
            assert_eq!((producer, consumer), before);
        }
    }

    #[test]
    fn artifact_stream_split_v2_wraps_body_without_writing_peer_or_headers() {
        let (mut producer, mut consumer, binding) =
            split_ring_fixture(ArtifactStreamSplitRingKindV2::Records);
        let start = ARTIFACT_STREAM_SPLIT_CAPACITY_V2 as u64 - 8;
        write_u64_le(&mut producer, ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2, start);
        write_u64_le(&mut consumer, ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2, start);
        let descriptor = descriptor();
        let bytes = ArtifactStreamSplitRecordBytesV2::descriptor(12, &descriptor);
        let header_before = producer[..ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2].to_vec();
        let peer_before = consumer.clone();
        let snapshot =
            ArtifactStreamSplitRingSnapshotV2::validate(&producer, &consumer, binding).unwrap();
        let writes = snapshot.record_writes(&bytes).unwrap();
        assert_eq!(writes[0].1.len(), 8);
        assert_eq!(writes[1].1.len(), bytes.len - 8);
        for (offset, fragment) in writes {
            assert!(offset >= ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2);
            assert!(offset + fragment.len() <= ARTIFACT_STREAM_SPLIT_PAGE_BYTES_V2);
        }
        append_split_ring_fixture(&mut producer, &consumer, binding, &bytes);
        assert_eq!(consumer, peer_before);
        let mut expected_header = header_before;
        write_u64_le(
            &mut expected_header,
            ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2,
            start + bytes.len as u64,
        );
        assert_eq!(
            &producer[..ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2],
            expected_header.as_slice()
        );
        let snapshot =
            ArtifactStreamSplitRingSnapshotV2::validate(&producer, &consumer, binding).unwrap();
        let (record, next) = snapshot.read_record().unwrap();
        assert_eq!(record.record_seq, 12);
        assert_eq!(record.descriptor().unwrap(), descriptor);
        assert_eq!(next, start + bytes.len as u64);
        // The fixture explicitly consumes only after checking the payload.
        write_u64_le(&mut consumer, ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2, next);
        assert_eq!(
            ArtifactStreamSplitRingSnapshotV2::validate(&producer, &consumer, binding)
                .unwrap()
                .read_record(),
            Err(ArtifactStreamSplitRingErrorV2::Empty)
        );
    }

    #[test]
    fn artifact_stream_split_v2_monotonic_cursor_bounds_and_exact_capacity() {
        let (producer, consumer, binding) =
            split_ring_fixture(ArtifactStreamSplitRingKindV2::Records);
        let bytes = ArtifactStreamSplitRecordBytesV2::descriptor(1, &descriptor());
        for (prod, cons) in [(8, 16), (4008, 0), (1, 0), (8, 1)] {
            let mut producer = producer.clone();
            let mut consumer = consumer.clone();
            write_u64_le(&mut producer, ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2, prod);
            write_u64_le(&mut consumer, ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2, cons);
            assert_eq!(
                ArtifactStreamSplitRingSnapshotV2::validate(&producer, &consumer, binding).err(),
                Some(ArtifactStreamSplitRingErrorV2::InvalidCursor)
            );
        }
        let mut producer = producer;
        let mut consumer = consumer;
        write_u64_le(
            &mut producer,
            ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2,
            (4000 - bytes.len) as u64,
        );
        let snapshot =
            ArtifactStreamSplitRingSnapshotV2::validate(&producer, &consumer, binding).unwrap();
        assert_eq!(snapshot.producer_cursor_after(&bytes), Ok(4000));
        append_split_ring_fixture(&mut producer, &consumer, binding, &bytes);
        let snapshot =
            ArtifactStreamSplitRingSnapshotV2::validate(&producer, &consumer, binding).unwrap();
        assert_eq!(snapshot.producer_cursor(), 4000);
        assert_eq!(
            snapshot.producer_cursor_after(&bytes),
            Err(ArtifactStreamSplitRingErrorV2::Full)
        );
        assert_eq!(
            snapshot.record_writes(&bytes),
            Err(ArtifactStreamSplitRingErrorV2::Full)
        );
        write_u64_le(
            &mut producer,
            ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2,
            u64::MAX - 7,
        );
        write_u64_le(
            &mut consumer,
            ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2,
            u64::MAX - 7,
        );
        let snapshot =
            ArtifactStreamSplitRingSnapshotV2::validate(&producer, &consumer, binding).unwrap();
        assert_eq!(
            snapshot.read_record(),
            Err(ArtifactStreamSplitRingErrorV2::Empty)
        );
        assert_eq!(
            snapshot.producer_cursor_after(&bytes),
            Err(ArtifactStreamSplitRingErrorV2::CursorExhausted)
        );
    }

    #[test]
    fn artifact_stream_split_v2_rejects_envelope_drift_and_partial_families() {
        use ArtifactStreamSplitRingErrorV2::{InvalidEnvelope, LossObserved, WrongBinding};
        let (producer, consumer, binding) =
            split_ring_fixture(ArtifactStreamSplitRingKindV2::Records);
        assert!(ArtifactStreamSplitRingSnapshotV2::validate(&producer, &consumer, binding).is_ok());
        for mutate_producer in [true, false] {
            for (offset, error) in [
                (0, InvalidEnvelope),
                (4, InvalidEnvelope),
                (6, InvalidEnvelope),
                (8, WrongBinding),
                (10, InvalidEnvelope),
                (12, InvalidEnvelope),
                (16, InvalidEnvelope),
                (20, InvalidEnvelope),
                (24, WrongBinding),
                (32, WrongBinding),
                (72, LossObserved),
                (76, InvalidEnvelope),
                (95, InvalidEnvelope),
            ] {
                let mut producer = producer.clone();
                let mut consumer = consumer.clone();
                let page = if mutate_producer {
                    &mut producer
                } else {
                    &mut consumer
                };
                let before = page[offset];
                page[offset] ^= 0x80;
                assert_ne!(page[offset], before);
                assert_eq!(
                    ArtifactStreamSplitRingSnapshotV2::validate(&producer, &consumer, binding)
                        .err(),
                    Some(error),
                    "producer={mutate_producer} offset={offset}"
                );
            }
        }
        let mut reserved = consumer.clone();
        reserved[4095] = 1;
        assert_eq!(
            ArtifactStreamSplitRingSnapshotV2::validate(&producer, &reserved, binding).err(),
            Some(InvalidEnvelope)
        );
        assert_eq!(
            ArtifactStreamSplitRingSnapshotV2::validate(&consumer, &producer, binding).err(),
            Some(InvalidEnvelope)
        );
        for len in [4095, 4097] {
            let wrong = vec![0; len];
            assert_eq!(
                ArtifactStreamSplitRingSnapshotV2::validate(&wrong, &consumer, binding).err(),
                Some(ArtifactStreamSplitRingErrorV2::InvalidPageLength)
            );
            assert_eq!(
                ArtifactStreamSplitRingSnapshotV2::validate(&producer, &wrong, binding).err(),
                Some(ArtifactStreamSplitRingErrorV2::InvalidPageLength)
            );
        }
        let zero = vec![0; ARTIFACT_STREAM_SPLIT_PAGE_BYTES_V2];
        assert_eq!(
            ArtifactStreamSplitRingSnapshotV2::validate(&producer, &zero, binding).err(),
            Some(ArtifactStreamSplitRingErrorV2::NotReady)
        );
        assert_eq!(
            ArtifactStreamSplitRingSnapshotV2::validate(&zero, &consumer, binding).err(),
            Some(ArtifactStreamSplitRingErrorV2::NotReady)
        );
        for wrong in [
            ArtifactStreamSplitRingBindingV2 {
                kind: ArtifactStreamSplitRingKindV2::Acknowledgements,
                ..binding
            },
            ArtifactStreamSplitRingBindingV2 {
                export_generation: 8,
                ..binding
            },
            ArtifactStreamSplitRingBindingV2 {
                export_identity_digest: Digest256::from_bytes([0x42; 32]),
                ..binding
            },
        ] {
            let mut other = zero.clone();
            init_split_ring_consumer_page_v2(&mut other, wrong).unwrap();
            assert_eq!(
                ArtifactStreamSplitRingSnapshotV2::validate(&producer, &other, binding).err(),
                Some(WrongBinding)
            );
        }
        // V1 is not auto-detected or accepted by the new envelope reader.
        let mut old = producer.clone();
        write_u32_le(&mut old, 0, KLOG2_ARTIFACT_STREAM_RING_MAGIC);
        write_u16_le(&mut old, 4, KLOG2_ARTIFACT_STREAM_RING_VERSION_V1 as u16);
        assert_eq!(
            ArtifactStreamSplitRingSnapshotV2::validate(&old, &consumer, binding).err(),
            Some(InvalidEnvelope)
        );
    }

    #[test]
    fn artifact_stream_split_v2_rejects_bad_records_without_resynchronizing() {
        let (mut producer, consumer, binding) =
            split_ring_fixture(ArtifactStreamSplitRingKindV2::Records);
        let bytes = ArtifactStreamSplitRecordBytesV2::descriptor(4, &descriptor());
        append_split_ring_fixture(&mut producer, &consumer, binding, &bytes);
        assert!(
            ArtifactStreamSplitRingSnapshotV2::validate(&producer, &consumer, binding)
                .unwrap()
                .read_record()
                .is_ok()
        );
        for (offset, replacement, error) in [
            (0, 0xffff, ArtifactStreamSplitRingErrorV2::InvalidRecord),
            (
                0,
                ArtifactStreamRecordKind::HostAck.as_raw(),
                ArtifactStreamSplitRingErrorV2::WrongRecordKind,
            ),
            (2, 2, ArtifactStreamSplitRingErrorV2::InvalidRecord),
            (4, 0, ArtifactStreamSplitRingErrorV2::InvalidRecord),
            (4, 129, ArtifactStreamSplitRingErrorV2::InvalidRecord),
            (4, 100, ArtifactStreamSplitRingErrorV2::InvalidRecord),
        ] {
            let mut changed = producer.clone();
            let at = ARTIFACT_STREAM_SPLIT_HEADER_BYTES_V2 + offset;
            assert_ne!(read_u16_le(&changed, at), replacement);
            write_u16_le(&mut changed, at, replacement);
            let before = (changed.clone(), consumer.clone());
            let snapshot =
                ArtifactStreamSplitRingSnapshotV2::validate(&changed, &consumer, binding).unwrap();
            assert_eq!(snapshot.read_record(), Err(error));
            assert_eq!(snapshot.read_record(), Err(error));
            assert_eq!((changed, consumer.clone()), before);
        }
        for incomplete in [8, 16, bytes.len as u64 - 8] {
            let mut changed = producer.clone();
            write_u64_le(
                &mut changed,
                ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2,
                incomplete,
            );
            assert_eq!(
                ArtifactStreamSplitRingSnapshotV2::validate(&changed, &consumer, binding)
                    .unwrap()
                    .read_record(),
                Err(ArtifactStreamSplitRingErrorV2::IncompleteRecord)
            );
            assert_eq!(
                read_u64_le(&consumer, ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2),
                0
            );
        }
    }

    #[test]
    fn artifact_stream_split_v2_separates_record_and_ack_lanes() {
        let records = [
            ArtifactStreamSplitRecordBytesV2::descriptor(1, &descriptor()),
            ArtifactStreamSplitRecordBytesV2::frame(2, &frame(3, [0x44; 32])),
        ];
        let (mut producer, mut consumer, binding) =
            split_ring_fixture(ArtifactStreamSplitRingKindV2::Records);
        for record in &records {
            append_split_ring_fixture(&mut producer, &consumer, binding, record);
        }
        for (index, expected) in [
            ArtifactStreamRecordKind::Descriptor,
            ArtifactStreamRecordKind::ChunkFrame,
        ]
        .into_iter()
        .enumerate()
        {
            let snapshot =
                ArtifactStreamSplitRingSnapshotV2::validate(&producer, &consumer, binding).unwrap();
            let (record, next) = snapshot.read_record().unwrap();
            assert_eq!(record.kind, expected);
            assert_eq!(record.record_seq, index as u64 + 1);
            write_u64_le(&mut consumer, ARTIFACT_STREAM_SPLIT_CURSOR_OFFSET_V2, next);
        }
        let ack = ArtifactStreamSplitRecordBytesV2::ack(3, &ack(3, [0x44; 32], 64));
        let snapshot =
            ArtifactStreamSplitRingSnapshotV2::validate(&producer, &consumer, binding).unwrap();
        assert_eq!(
            snapshot.record_writes(&ack),
            Err(ArtifactStreamSplitRingErrorV2::WrongRecordKind)
        );
        let (producer, consumer, binding) =
            split_ring_fixture(ArtifactStreamSplitRingKindV2::Acknowledgements);
        let snapshot =
            ArtifactStreamSplitRingSnapshotV2::validate(&producer, &consumer, binding).unwrap();
        for record in &records {
            assert_eq!(
                snapshot.record_writes(record),
                Err(ArtifactStreamSplitRingErrorV2::WrongRecordKind)
            );
        }
    }
}
