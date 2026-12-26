//! Portable strict decoding for one durable KLog2 runtime chunk.
//!
//! This is the existing xtask runtime decoder, shared by native and VM
//! collectors. Parsed bytes do not confer live origin or acceptance authority.
use abi::klog2::{
    ActorId, EventClass, KLOG2_CHUNK_FLAG_EVENT_HEADER_V2, KLOG2_EVENT_HEADER_VERSION_V2,
    KLOG2_MAGIC, KLOG2_SCHEMA_ID_V1, KLOG2_VERSION, KlogChunkKind, KlogEventId,
    KlogWaylandPresentableSurfaceReady, ProofAuthority, ReasonCode, event_id_from_schema_event,
    schema_id_from_schema_event,
};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeEvent {
    pub offset: usize,
    pub producer_id: u32,
    pub chunk_seq: u64,
    pub event_id: u32,
    pub actor_id: u32,
    pub entity_id: u32,
    pub header_version: u16,
    pub correlation_id: u64,
    pub correlation_id_hi: u64,
    pub correlation_id_lo: u64,
    pub timestamp_delta: u64,
    pub monotonic_counter_delta: u64,
    pub event_class: u8,
    pub aux: u64,
    pub payload_len: u16,
    pub payload_version: u8,
    pub payload: Vec<u8>,
}
struct RuntimeChunk {
    committed_offset: u32,
    event_count: u32,
    dropped_count: u32,
}
#[derive(Default)]
struct RuntimeDecode {
    chunks: Vec<RuntimeChunk>,
    events: Vec<RuntimeEvent>,
    errors: Vec<String>,
}

pub fn parse_single_runtime_chunk_events(bytes: &[u8]) -> Result<Vec<RuntimeEvent>, &'static str> {
    let mut trace = RuntimeDecode::default();
    parse_chunks(bytes, &mut trace);
    if trace.chunks.len() != 1
        || !trace.errors.is_empty()
        || trace.chunks[0].committed_offset as usize != bytes.len()
        || trace.chunks[0].event_count as usize != trace.events.len()
        || trace.chunks[0].dropped_count != 0
        || trace.events.iter().any(is_proof_critical_loss_event)
    {
        return Err("INITIAL_EXPORT_RUNTIME_CHUNK_INVALID");
    }
    let parsed_end = trace.events.last().map_or(64, |event| {
        let header_len = if event.header_version == KLOG2_EVENT_HEADER_VERSION_V2 {
            64
        } else {
            48
        };
        event.offset + align_up(header_len + usize::from(event.payload_len), 8)
    });
    if parsed_end != bytes.len() {
        return Err("INITIAL_EXPORT_RUNTIME_CHUNK_UNPARSED_BYTES");
    }
    for event in &trace.events {
        if event.event_id == KlogEventId::NetworkImageObserved as u32
            && crate::storage_file::decode_network_image_event_v1(event).is_none()
        {
            return Err("NETWORK_IMAGE_EVENT_INVALID");
        }
        if event.event_id == KlogEventId::DiagnosticsImageObserved as u32
            && crate::storage_file::decode_diagnostic_image_event_v1(event).is_none()
        {
            return Err("DIAGNOSTICS_IMAGE_EVENT_INVALID");
        }
        if event.event_id == KlogEventId::CompatImageObserved as u32
            && crate::storage_file::decode_compat_image_event_v1(event).is_none()
        {
            return Err("COMPAT_IMAGE_EVENT_INVALID");
        }
        if event.event_id == KlogEventId::SupervisorImageObserved as u32
            && crate::storage_file::decode_supervisor_image_event_v1(event).is_none()
        {
            return Err("SUPERVISOR_IMAGE_EVENT_INVALID");
        }
        if event.event_id == KlogEventId::DisplayImageObserved as u32
            && crate::storage_file::decode_display_image_event_v1(event).is_none()
        {
            return Err("DISPLAY_IMAGE_EVENT_INVALID");
        }
        if event.event_id == KlogEventId::ReaderLabObserved as u32
            && crate::storage_file::decode_reader_lab_event_v1(event).is_none()
        {
            return Err("READER_LAB_EVENT_INVALID");
        }
        if event.event_id == KlogEventId::ReaderStreamObserved as u32
            && crate::storage_file::decode_reader_stream_event_v1(event).is_none()
        {
            return Err("READER_STREAM_EVENT_INVALID");
        }
        if event.event_id == KlogEventId::StorageReaderObserved as u32
            && crate::storage_file::decode_storage_reader_event_v1(event).is_none()
        {
            return Err("STORAGE_READER_EVENT_INVALID");
        }
        if event.event_id == KlogEventId::StorageFileCompleted as u32
            && crate::storage_file::decode_storage_file_completed_event_v1(event).is_none()
        {
            return Err("STORAGE_FILE_COMPLETED_EVENT_INVALID");
        }
        if event.event_id == KlogEventId::StorageFileRejected as u32
            && crate::storage_file::decode_storage_file_rejected_event_v1(event).is_none()
        {
            return Err("STORAGE_FILE_REJECTED_EVENT_INVALID");
        }
    }
    Ok(trace.events)
}

pub fn validate_runtime_event_sequence(
    sequences: impl IntoIterator<Item = u64>,
    last: u64,
) -> Result<u64, &'static str> {
    let mut next = last
        .checked_add(1)
        .ok_or("INITIAL_EXPORT_EVENT_SEQUENCE_EXHAUSTED")?;
    for sequence in sequences {
        if sequence != next {
            return Err("INITIAL_EXPORT_EVENT_SEQUENCE_INVALID");
        }
        next = next
            .checked_add(1)
            .ok_or("INITIAL_EXPORT_EVENT_SEQUENCE_EXHAUSTED")?;
    }
    Ok(next - 1)
}

fn parse_chunks(bytes: &[u8], trace: &mut RuntimeDecode) {
    let mut cursor = 0usize;
    while cursor + 64 <= bytes.len() {
        if &bytes[cursor..cursor + 4] != KLOG2_MAGIC.as_slice() {
            trace.errors.push(format!(
                "{}:{} invalid magic",
                "initial-export-runtime-chunk", cursor
            ));
            break;
        }
        let version = read_u16(bytes, cursor + 4);
        let chunk_kind = read_u16(bytes, cursor + 6);
        let chunk_seq = read_u64(bytes, cursor + 8);
        let producer_id = read_u32(bytes, cursor + 16);
        let chunk_flags = read_u16(bytes, cursor + 22);
        let committed_offset = read_u32(bytes, cursor + 36);
        let event_count = read_u32(bytes, cursor + 40);
        let dropped_count = read_u32(bytes, cursor + 44);
        if version != KLOG2_VERSION {
            trace.errors.push(format!(
                "{}:{} unsupported version {}",
                "initial-export-runtime-chunk", cursor, version
            ));
            break;
        }
        if chunk_kind != KlogChunkKind::Event as u16 {
            trace.errors.push(format!(
                "{}:{} unsupported chunk kind {}",
                "initial-export-runtime-chunk", cursor, chunk_kind
            ));
            break;
        }
        if chunk_flags & !KLOG2_CHUNK_FLAG_EVENT_HEADER_V2 != 0 {
            trace.errors.push(format!(
                "{}:{} unsupported chunk flags 0x{:x}",
                "initial-export-runtime-chunk", cursor, chunk_flags
            ));
            break;
        }
        let committed = committed_offset as usize;
        if committed < 64 || cursor + committed > bytes.len() {
            trace.errors.push(format!(
                "{}:{} invalid committed_offset {}",
                "initial-export-runtime-chunk", cursor, committed_offset
            ));
            break;
        }
        trace.chunks.push(RuntimeChunk {
            committed_offset,
            event_count,
            dropped_count,
        });
        let chunk_start = cursor;
        let chunk_end = cursor + committed;
        let mut off = chunk_start + 64;
        let event_header_v2 = chunk_flags & KLOG2_CHUNK_FLAG_EVENT_HEADER_V2 != 0;
        let header_len = if event_header_v2 { 64 } else { 48 };
        while off + header_len <= chunk_end {
            let schema_event = read_u32(bytes, off);
            let schema_id = schema_id_from_schema_event(schema_event);
            let event_id = event_id_from_schema_event(schema_event);
            let (
                header_version,
                timestamp_delta,
                monotonic_counter_delta,
                actor_id,
                entity_id,
                correlation_id_hi,
                correlation_id_lo,
                payload_len,
                payload_version,
                event_class_raw,
                aux,
            ) = if event_header_v2 {
                let correlation = read_u128_be(bytes, off + 32);
                (
                    KLOG2_EVENT_HEADER_VERSION_V2,
                    read_u64(bytes, off + 8),
                    read_u64(bytes, off + 16),
                    read_u32(bytes, off + 24),
                    read_u32(bytes, off + 28),
                    (correlation >> 64) as u64,
                    correlation as u64,
                    read_u16(bytes, off + 48),
                    bytes[off + 50],
                    bytes[off + 51],
                    read_u64(bytes, off + 56),
                )
            } else {
                let correlation = read_u64(bytes, off + 24);
                (
                    1,
                    read_u64(bytes, off + 8),
                    0,
                    read_u32(bytes, off + 16),
                    read_u32(bytes, off + 20),
                    0,
                    correlation,
                    read_u16(bytes, off + 32),
                    bytes[off + 34],
                    bytes[off + 35],
                    read_u64(bytes, off + 40),
                )
            };
            let correlation_id = correlation_id_lo;
            let total = align_up(header_len + payload_len as usize, 8);
            if schema_id != KLOG2_SCHEMA_ID_V1 {
                trace.errors.push(format!(
                    "{}:{} schema mismatch {}",
                    "initial-export-runtime-chunk", off, schema_id
                ));
                break;
            }
            if off + total > chunk_end {
                trace.errors.push(format!(
                    "{}:{} payload overruns chunk payload_len={}",
                    "initial-export-runtime-chunk", off, payload_len
                ));
                break;
            }
            let payload_start = off + header_len;
            let payload = bytes[payload_start..payload_start + payload_len as usize].to_vec();
            trace.events.push(RuntimeEvent {
                offset: off,
                producer_id,
                chunk_seq,
                event_id,
                actor_id,
                entity_id,
                header_version,
                correlation_id,
                correlation_id_hi,
                correlation_id_lo,
                timestamp_delta,
                monotonic_counter_delta,
                event_class: event_class_raw,
                aux,
                payload_len,
                payload_version,
                payload,
            });
            off += total;
        }
        cursor += committed;
    }
}
fn is_rotation_loss_event(event: &RuntimeEvent) -> bool {
    if event.event_id != KlogEventId::RingSnapshotBoundary as u32 {
        return false;
    }
    if event.payload.len() < 40 {
        return true;
    }
    read_u32(&event.payload, 24) > 0
        || read_u32(&event.payload, 32) == ReasonCode::ChunkRotationLoss as u32
}

fn is_artifact_transport_invalidation_event(event: &RuntimeEvent) -> bool {
    event.event_id == KlogEventId::ArtifactStreamInvalidated as u32
        || event.event_id == KlogEventId::ArtifactAckRejected as u32
        || is_network_transport_loss_event_id(event.event_id)
}

fn is_proof_critical_loss_event(event: &RuntimeEvent) -> bool {
    event.event_id == KlogEventId::TraceLoss as u32
        || is_rotation_loss_event(event)
        || is_artifact_transport_invalidation_event(event)
}

fn is_network_transport_loss_event_id(event_id: u32) -> bool {
    matches!(
        event_id,
        x if x == KlogEventId::NetworkTransportLossObserved as u32
            || x == KlogEventId::NetworkSocketRxQueueOverflow as u32
            || x == KlogEventId::NetworkSocketDatagramDropped as u32
    )
}

fn typed_presentable_surface_terminal_event_is_exact(event: &RuntimeEvent) -> bool {
    event.event_id == KlogEventId::PresentableSurfaceReady as u32
        && event.header_version == KLOG2_EVENT_HEADER_VERSION_V2
        && event.event_class == EventClass::Proof as u8
        && event.payload_version == 1
        && event.payload_len as usize == core::mem::size_of::<KlogWaylandPresentableSurfaceReady>()
        && event.payload.len() == core::mem::size_of::<KlogWaylandPresentableSurfaceReady>()
        && event.actor_id == ActorId::DisplayOS as u32
        && event.producer_id == ActorId::DisplayOS as u32
        && read_u16(&event.payload, 24) == ProofAuthority::DisplayObserved as u16
        && read_u16(&event.payload, 26) != 0
        && read_u16(&event.payload, 28) != 0
        && read_u16(&event.payload, 30) == 0
}

pub fn typed_presentable_surface_terminal_matches_client(
    event: &RuntimeEvent,
    session_id: u32,
    client_id: u32,
) -> bool {
    typed_presentable_surface_terminal_event_is_exact(event)
        && session_id != 0
        && client_id != 0
        && read_u32(&event.payload, 0) == session_id
        && read_u32(&event.payload, 4) == client_id
        && (8..=20).step_by(4).all(|offset| {
            let value = read_u32(&event.payload, offset);
            value != 0 && value != u32::MAX
        })
}

fn read_u16(bytes: &[u8], offset: usize) -> u16 {
    u16::from_le_bytes(bytes[offset..offset + 2].try_into().unwrap())
}
fn read_u32(bytes: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes(bytes[offset..offset + 4].try_into().unwrap())
}
fn read_u64(bytes: &[u8], offset: usize) -> u64 {
    u64::from_le_bytes(bytes[offset..offset + 8].try_into().unwrap())
}
fn read_u128_be(bytes: &[u8], offset: usize) -> u128 {
    u128::from_be_bytes(bytes[offset..offset + 16].try_into().unwrap())
}
fn align_up(value: usize, align: usize) -> usize {
    (value + align - 1) & !(align - 1)
}
