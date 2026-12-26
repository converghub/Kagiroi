//! StorageOS file completion checks for a retained KLog2 window.

use crate::runtime_chunk::RuntimeEvent;
use abi::klog2::{
    ActorId, EventClass, KLOG2_EVENT_HEADER_VERSION_V2, KlogEventId, KlogStorageFileCompletedV1,
    KlogStorageFileRejectedV1,
};
use abi::storage::file_record::StorageFileRecordV1;
use abi::storage_channel::{
    STORAGE_CHANNEL_OP_FILE_LOAD_V1, STORAGE_CHANNEL_OP_FILE_SAVE_V1,
    STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1, STORAGE_CHANNEL_SLOT_DATA_BYTES_V1,
};

/// Decode the payload shared by the live parser and diagnostic renderer.
pub fn decode_storage_file_completed_payload_v1(
    bytes: &[u8],
) -> Option<KlogStorageFileCompletedV1> {
    if bytes.len() != core::mem::size_of::<KlogStorageFileCompletedV1>() {
        return None;
    }
    let value = KlogStorageFileCompletedV1 {
        request_seq: u64::from_le_bytes(bytes[0..8].try_into().ok()?),
        channel_generation: u64::from_le_bytes(bytes[8..16].try_into().ok()?),
        opcode: u32::from_le_bytes(bytes[16..20].try_into().ok()?),
        byte_len: u32::from_le_bytes(bytes[20..24].try_into().ok()?),
        attach_receipt_digest: bytes[24..56].try_into().ok()?,
        name_digest: bytes[56..88].try_into().ok()?,
        payload_digest: bytes[88..120].try_into().ok()?,
        save_receipt_digest: bytes[120..152].try_into().ok()?,
    };
    let byte_len = value.byte_len as usize;
    let operation_valid = match value.opcode {
        abi::storage::build_volume::COPY => byte_len == 64 && value.save_receipt_digest != [0; 32],
        abi::storage::build_volume::VERIFY => {
            byte_len == 64 && value.save_receipt_digest == [0; 32]
        }
        STORAGE_CHANNEL_OP_FILE_SAVE_V1 => {
            // A save request carries a u16 name length and at least one name byte.
            byte_len <= STORAGE_CHANNEL_SLOT_DATA_BYTES_V1 - 3
                && value.save_receipt_digest != [0; 32]
        }
        STORAGE_CHANNEL_OP_FILE_LOAD_V1 => {
            byte_len <= STORAGE_CHANNEL_SLOT_DATA_BYTES_V1 && value.save_receipt_digest == [0; 32]
        }
        _ => false,
    };
    (operation_valid
        && value.request_seq != 0
        && value.request_seq != u64::MAX
        && value.channel_generation != 0
        && value.attach_receipt_digest != [0; 32]
        && value.name_digest != [0; 32]
        && value.payload_digest != [0; 32])
        .then_some(value)
}

/// Validate the producer, correlation and payload of a completed file operation.
pub fn decode_storage_file_completed_event_v1(
    event: &RuntimeEvent,
) -> Option<KlogStorageFileCompletedV1> {
    let value = decode_storage_file_completed_payload_v1(&event.payload)?;
    storage_event_envelope_matches(
        event,
        KlogEventId::StorageFileCompleted,
        value.request_seq,
        value.channel_generation,
    )
    .then_some(value)
}

/// A volatile control has its own grammar. It cannot certify a file operation.
pub fn decode_storage_reader_event_v1(
    event: &RuntimeEvent,
) -> Option<abi::klog2::KlogStorageReaderObservedV1> {
    let value = abi::klog2::KlogStorageReaderObservedV1::decode(&event.payload)?;
    storage_event_envelope_matches(
        event,
        KlogEventId::StorageReaderObserved,
        value.request_seq,
        value.channel_generation,
    )
    .then_some(value)
}

pub(crate) fn decode_storage_file_rejected_event_v1(
    event: &RuntimeEvent,
) -> Option<KlogStorageFileRejectedV1> {
    let value = KlogStorageFileRejectedV1::decode(&event.payload)?;
    storage_event_envelope_matches(
        event,
        KlogEventId::StorageFileRejected,
        value.request_seq,
        value.channel_generation,
    )
    .then_some(value)
}

pub fn decode_network_image_event_v1(event: &RuntimeEvent) -> Option<abi::net::resident::Receipt> {
    let row = abi::net::resident::Receipt::decode(&event.payload)?;
    (event.entity_id == row.pid
        && event_envelope_matches(
            event,
            KlogEventId::NetworkImageObserved,
            row.request.job,
            row.request.marker(),
        ))
    .then_some(row)
}

pub fn decode_diagnostic_image_event_v1(
    event: &RuntimeEvent,
) -> Option<(abi::diagnostic_turn::Receipt, &[u8])> {
    use abi::diagnostic_turn::{Frame, History, MAX_FRAMES, Receipt};
    let (header, frames) = event.payload.split_at_checked(Receipt::SIZE)?;
    let row = Receipt::decode(header)?;
    if event.entity_id != row.pid
        || !event_envelope_matches(
            event,
            KlogEventId::DiagnosticsImageObserved,
            row.request.job,
            row.request.generation.into(),
        )
        || !(2 * Frame::SIZE..=MAX_FRAMES * Frame::SIZE).contains(&frames.len())
        || frames.len() % Frame::SIZE != 0
    {
        return None;
    }
    if row.request.generation == 1 {
        row.verify(History::default(), frames)?;
    }
    Some((row, frames))
}

pub fn decode_compat_image_event_v1(event: &RuntimeEvent) -> Option<abi::compat_turn::Observed> {
    let observed = abi::compat_turn::Observed::decode(&event.payload)?;
    (observed.row.server == event.entity_id
        && event_envelope_matches(
            event,
            KlogEventId::CompatImageObserved,
            observed.job,
            u64::from(observed.row.ordinal),
        ))
    .then_some(observed)
}

pub fn decode_supervisor_image_event_v1(
    event: &RuntimeEvent,
) -> Option<abi::supervisor_turn::Receipt> {
    let row = abi::supervisor_turn::Receipt::decode(&event.payload)?;
    (row.pid == event.entity_id
        && event_envelope_matches(
            event,
            KlogEventId::SupervisorImageObserved,
            row.request.edge.job,
            row.request.marker(),
        ))
    .then_some(row)
}

pub fn decode_display_image_event_v1(
    event: &RuntimeEvent,
) -> Option<abi::klog2::KlogDisplayImageV1> {
    let row = abi::klog2::KlogDisplayImageV1::decode(&event.payload)?;
    (row.pid == event.entity_id
        && event_envelope_matches(
            event,
            KlogEventId::DisplayImageObserved,
            row.job,
            row.marker(),
        ))
    .then_some(row)
}

pub fn decode_reader_lab_event_v1(event: &RuntimeEvent) -> Option<abi::storage::reader_lab::Reply> {
    let row = abi::storage::reader_lab::Reply::decode(&event.payload)?;
    (row.score.pid == event.entity_id
        && event_envelope_matches(
            event,
            KlogEventId::ReaderLabObserved,
            row.score.job,
            row.score.request_seq,
        ))
    .then_some(row)
}

pub fn decode_reader_stream_event_v1(
    event: &RuntimeEvent,
) -> Option<abi::klog2::KlogReaderStreamV1> {
    let row = abi::klog2::KlogReaderStreamV1::decode(&event.payload)?;
    (event.entity_id == row.pid
        && event_envelope_matches(
            event,
            KlogEventId::ReaderStreamObserved,
            row.job,
            u64::from(row.generation),
        ))
    .then_some(row)
}

fn storage_event_envelope_matches(
    event: &RuntimeEvent,
    id: KlogEventId,
    seq: u64,
    generation: u64,
) -> bool {
    event.entity_id == 0 && event_envelope_matches(event, id, seq, generation)
}

fn event_envelope_matches(
    event: &RuntimeEvent,
    id: KlogEventId,
    seq: u64,
    generation: u64,
) -> bool {
    let displayos = ActorId::DisplayOS as u32;
    event.event_id == id as u32
        && event.producer_id == displayos
        && event.actor_id == displayos
        && event.header_version == KLOG2_EVENT_HEADER_VERSION_V2
        && event.payload_version == 1
        && usize::from(event.payload_len) == event.payload.len()
        && event.event_class == EventClass::Proof as u8
        && event.timestamp_delta != 0
        && event.correlation_id_hi == 0
        && event.correlation_id_lo == seq
        && event.aux == generation
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StorageFileReadbackError {
    InvalidSaveEvent,
    InvalidReadEvent,
    WrongOperation,
    InvalidCommittedFile,
    FileRecordMismatch,
    SaveReceiptMismatch,
}

/// Match the save and readback events to the file recovered from KGAUTH01.
/// The caller supplies the save receipt digest calculated from the validated
/// FILE_COMMIT chain after boot 1. Capture ownership must establish the
/// run/boot binding, stream completeness and disk continuity before using
/// this check for live evidence.
pub fn verify_storage_file_readback_v1(
    save: &RuntimeEvent,
    readback: &RuntimeEvent,
    committed_file: &StorageFileRecordV1,
    expected_save_receipt_digest: &[u8; 32],
) -> Result<(), StorageFileReadbackError> {
    verify_readback(
        save,
        readback,
        committed_file,
        expected_save_receipt_digest,
        [
            STORAGE_CHANNEL_OP_FILE_SAVE_V1,
            STORAGE_CHANNEL_OP_FILE_LOAD_V1,
        ],
    )
}

pub fn verify_build_volume_readback(
    save: &RuntimeEvent,
    readback: &RuntimeEvent,
    file: &StorageFileRecordV1,
    receipt: &[u8; 32],
) -> Result<(), StorageFileReadbackError> {
    verify_readback(
        save,
        readback,
        file,
        receipt,
        [
            abi::storage::build_volume::COPY,
            abi::storage::build_volume::VERIFY,
        ],
    )
}

fn verify_readback(
    save: &RuntimeEvent,
    readback: &RuntimeEvent,
    committed_file: &StorageFileRecordV1,
    expected_save_receipt_digest: &[u8; 32],
    operations: [u32; 2],
) -> Result<(), StorageFileReadbackError> {
    use StorageFileReadbackError::*;
    let save = decode_storage_file_completed_event_v1(save).ok_or(InvalidSaveEvent)?;
    let readback = decode_storage_file_completed_event_v1(readback).ok_or(InvalidReadEvent)?;
    if [save.opcode, readback.opcode] != operations {
        return Err(WrongOperation);
    }
    if !committed_file.valid()
        || committed_file.namespace_id != STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1
    {
        return Err(InvalidCommittedFile);
    }
    for completion in [save, readback] {
        if completion.byte_len != committed_file.byte_len
            || completion.name_digest != committed_file.name_digest
            || completion.payload_digest != committed_file.payload_digest
        {
            return Err(FileRecordMismatch);
        }
    }
    if save.save_receipt_digest != *expected_save_receipt_digest {
        return Err(SaveReceiptMismatch);
    }
    Ok(())
}
