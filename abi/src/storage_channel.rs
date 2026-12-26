//! `storage.request_channel.v1` wire layout.
//!
//! OrchestratorOS allocates the channel pages as SharedData RAM and projects
//! the same tokens to StorageOS and to the client through BootInfo
//! `BOOTREC_STORAGE_CAPS`. This module fixes only the shared byte layout and
//! pure shape checks. The request/completion state machine, sequencing,
//! recovery and payload copy policy belong to StorageOS (server) and the client
//! libOS; the Kernel never interprets these pages.

use core::sync::atomic::{AtomicU32, AtomicU64};
use sha2::{Digest, Sha256};

use crate::capability::{CapToken, ResId};

pub const STORAGE_CHANNEL_SCHEMA_V1: &str = "storage.request_channel.v1";
/// `"SQC1"` in little-endian byte order.
pub const STORAGE_CHANNEL_MAGIC_V1: u32 = u32::from_le_bytes(*b"SQC1");
pub const STORAGE_CHANNEL_VERSION_V1: u32 = 1;
pub const STORAGE_CHANNEL_PAGE_BYTES_V1: usize = 4096;
pub const STORAGE_CHANNEL_SLOT_COUNT_V1: usize = 4;
/// Page 0 holds the header and slot descriptors; page `1 + slot` holds the
/// payload bytes of that slot.
pub const STORAGE_CHANNEL_PAGES_V1: usize = 1 + STORAGE_CHANNEL_SLOT_COUNT_V1;
pub const STORAGE_CHANNEL_BLOCK_BYTES_V1: usize = 512;
pub const STORAGE_CHANNEL_SLOT_DATA_BYTES_V1: usize = STORAGE_CHANNEL_PAGE_BYTES_V1;
pub const STORAGE_CHANNEL_MAX_BLOCKS_V1: u32 =
    (STORAGE_CHANNEL_SLOT_DATA_BYTES_V1 / STORAGE_CHANNEL_BLOCK_BYTES_V1) as u32;
pub const STORAGE_CHANNEL_HEADER_BYTES_V1: usize = 128;
pub const STORAGE_CHANNEL_SLOT_BYTES_V1: usize = 64;
pub const STORAGE_CHANNEL_SLOTS_OFFSET_V1: usize = STORAGE_CHANNEL_HEADER_BYTES_V1;

/// Named-file operations served by StorageOS on top of the block channel.
/// Payload layout for both: little-endian `u16` name length, the name bytes
/// (1..=64, no NUL), then (save only) the file content. Load completions carry
/// the verified content; save completions carry the payload digest followed by
/// the StorageOS file receipt digest (64 bytes), and only after the durability
/// chain completed.
pub const STORAGE_CHANNEL_OP_FILE_SAVE_V1: u32 = 0x100;
pub const STORAGE_CHANNEL_OP_FILE_LOAD_V1: u32 = 0x101;
/// Bounded, volatile named-file reader controls use a length-prefixed command
/// (at most 64 bytes) and no content. Success carries exactly the wire bytes
/// of storage::reader::ReaderStateV1, never a file save or a commit receipt.
pub const STORAGE_CHANNEL_OP_READER_V1: u32 = 0x107;
/// A length-prefixed "wasm <generation> <canary>" request followed by one
/// complete scalar WebAssembly module. The control is volatile, never a save.
pub const STORAGE_CHANNEL_OP_READER_MODULE_V1: u32 = 0x108;
/// Explicit checkpoint or retirement of an eligible development image.
/// Success reports live state. Durable selection requires the matching
/// committed file and a subsequent independent boot.
pub const STORAGE_CHANNEL_OP_READER_SELECTION_V1: u32 = 0x109;
pub const STORAGE_CHANNEL_FILE_NAME_MAX_V1: usize = 64;
pub const STORAGE_CHANNEL_FILE_SAVE_COMPLETION_BYTES_V1: usize = 64;
pub const STORAGE_CHANNEL_PRIMARY_NAMESPACE_V1: u32 = 0;

pub const STORAGE_CHANNEL_COMPLETION_NOT_FOUND_V1: u16 = 3;
pub const STORAGE_CHANNEL_COMPLETION_IO_ERROR_V1: u16 = 4;

/// Completion reason of a request outside what the service serves: a range
/// past the end of the device, or one kept for the service itself.
pub const STORAGE_CHANNEL_REASON_REQUEST_INVALID_V1: u16 = 502;

/// File failures with a defined StorageOS response or observed before submit.
/// The two queue failures are client-side and never come from a channel slot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u32)]
pub enum StorageFileRejectionV1 {
    QueueNotMapped = 1,
    QueueNotAttached = 2,
    DeviceUnavailable = 403,
    CapacityExhausted = 601,
    FileNotFound = 602,
    FileNotCommitted = 603,
}

impl StorageFileRejectionV1 {
    pub const fn from_code(code: u32) -> Option<Self> {
        match code {
            1 => Some(Self::QueueNotMapped),
            2 => Some(Self::QueueNotAttached),
            403 => Some(Self::DeviceUnavailable),
            601 => Some(Self::CapacityExhausted),
            602 => Some(Self::FileNotFound),
            603 => Some(Self::FileNotCommitted),
            _ => None,
        }
    }

    pub const fn before_submit(self) -> bool {
        matches!(self, Self::QueueNotMapped | Self::QueueNotAttached)
    }

    pub const fn matches_opcode(self, opcode: u32) -> bool {
        match self {
            Self::CapacityExhausted | Self::FileNotCommitted => {
                matches!(
                    opcode,
                    STORAGE_CHANNEL_OP_FILE_SAVE_V1
                        | crate::storage::build_volume::COPY
                        | crate::storage::owner_file::SAVE
                )
            }
            Self::FileNotFound => matches!(
                opcode,
                STORAGE_CHANNEL_OP_FILE_LOAD_V1
                    | crate::storage::build_volume::VERIFY
                    | crate::storage::owner_file::LOAD
            ),
            _ => matches!(
                opcode,
                STORAGE_CHANNEL_OP_FILE_SAVE_V1
                    | STORAGE_CHANNEL_OP_FILE_LOAD_V1
                    | crate::storage::owner_file::SAVE
                    | crate::storage::owner_file::LOAD
                    | crate::storage::build_volume::COPY
                    | crate::storage::build_volume::VERIFY
            ),
        }
    }

    pub const fn matches_completion(self, opcode: u32, error: u32) -> bool {
        self.matches_opcode(opcode)
            && match self {
                Self::DeviceUnavailable | Self::FileNotFound => {
                    error == STORAGE_CHANNEL_COMPLETION_NOT_FOUND_V1 as u32
                }
                Self::CapacityExhausted | Self::FileNotCommitted => {
                    error == STORAGE_CHANNEL_COMPLETION_IO_ERROR_V1 as u32
                }
                Self::QueueNotMapped | Self::QueueNotAttached => false,
            }
    }
}

/// Header `server_state`: written by StorageOS only.
pub const STORAGE_CHANNEL_SERVER_UNATTACHED: u32 = 0;
pub const STORAGE_CHANNEL_SERVER_ATTACHED: u32 = 1;
/// A sequence/shape violation invalidated the channel generation. No further
/// request is executed until a new generation is attached.
pub const STORAGE_CHANNEL_SERVER_QUARANTINED: u32 = 2;
pub const STORAGE_CHANNEL_SERVER_DETACHED: u32 = 3;

/// The single producer reserves EMPTY as WRITING, then publishes SUBMITTED.
/// StorageOS may cancel WRITING during reattachment. A published submission
/// goes through PROCESSING and COMPLETED before the producer releases EMPTY.
pub const STORAGE_CHANNEL_SLOT_EMPTY: u32 = 0;
pub const STORAGE_CHANNEL_SLOT_SUBMITTED: u32 = 1;
pub const STORAGE_CHANNEL_SLOT_PROCESSING: u32 = 2;
pub const STORAGE_CHANNEL_SLOT_COMPLETED: u32 = 3;
pub const STORAGE_CHANNEL_SLOT_WRITING: u32 = 4;

#[repr(C)]
pub struct StorageChannelHeaderV1 {
    pub magic: AtomicU32,
    pub version: AtomicU32,
    pub page_count: AtomicU32,
    pub slot_count: AtomicU32,
    pub slot_data_bytes: AtomicU32,
    pub server_state: AtomicU32,
    /// Nonzero once StorageOS attached this channel incarnation.
    pub generation: AtomicU64,
    /// Next sequence StorageOS will accept. Client sequences start at 1.
    pub next_seq: AtomicU64,
    /// Count of slots StorageOS completed in this generation.
    pub completed: AtomicU64,
    /// StorageOS `StorageQueueAttachReceiptV1` digest for this generation.
    pub attach_receipt_digest: [AtomicU64; 4],
    /// Optional size hint for primary block reads. Ignore it unless the
    /// generation matches. Older servers leave these two words untouched.
    pub capacity_generation: AtomicU64,
    /// Number of 512-byte sectors at attach time, or zero if unknown.
    /// This is not authority to access a sector. StorageOS checks each request.
    pub primary_sectors: AtomicU64,
    pub reserved: [AtomicU64; 4],
}

#[repr(C)]
pub struct StorageChannelSlotV1 {
    pub state: AtomicU32,
    pub opcode: AtomicU32,
    pub namespace_id: AtomicU32,
    pub block_count: AtomicU32,
    pub seq: AtomicU64,
    pub lba: AtomicU64,
    pub user_token: AtomicU64,
    /// Write: client payload bytes. Read completion: bytes StorageOS wrote.
    pub payload_len: AtomicU32,
    /// Zero on success; otherwise the StorageOS completion error flag.
    pub completion_error: AtomicU32,
    pub completion_reason: AtomicU32,
    pub reserved0: AtomicU32,
    /// Channel generation the client observed when it submitted.
    pub generation: AtomicU64,
}

const _: [(); STORAGE_CHANNEL_HEADER_BYTES_V1] =
    [(); core::mem::size_of::<StorageChannelHeaderV1>()];
const _: [(); STORAGE_CHANNEL_SLOT_BYTES_V1] = [(); core::mem::size_of::<StorageChannelSlotV1>()];
const _: () = assert!(
    STORAGE_CHANNEL_SLOTS_OFFSET_V1 + STORAGE_CHANNEL_SLOT_COUNT_V1 * STORAGE_CHANNEL_SLOT_BYTES_V1
        <= STORAGE_CHANNEL_PAGE_BYTES_V1
);

/// Byte offset of slot `index` descriptor from the channel base.
pub const fn storage_channel_slot_offset_v1(index: usize) -> Option<usize> {
    if index >= STORAGE_CHANNEL_SLOT_COUNT_V1 {
        return None;
    }
    Some(STORAGE_CHANNEL_SLOTS_OFFSET_V1 + index * STORAGE_CHANNEL_SLOT_BYTES_V1)
}

/// Byte offset of slot `index` payload page from the channel base.
pub const fn storage_channel_slot_data_offset_v1(index: usize) -> Option<usize> {
    if index >= STORAGE_CHANNEL_SLOT_COUNT_V1 {
        return None;
    }
    Some((1 + index) * STORAGE_CHANNEL_PAGE_BYTES_V1)
}

/// Slot index that must carry sequence `seq` (sequences start at 1).
pub const fn storage_channel_slot_for_seq_v1(seq: u64) -> Option<usize> {
    if seq == 0 {
        return None;
    }
    Some(((seq - 1) % STORAGE_CHANNEL_SLOT_COUNT_V1 as u64) as usize)
}

/// Shape check for the exclusive SharedData projection used by both peers.
/// The kernel still checks each token at mapping time.
pub fn storage_channel_caps_valid_v1(caps: &[CapToken]) -> bool {
    caps.len() == STORAGE_CHANNEL_PAGES_V1
        && caps.iter().enumerate().all(|(index, cap)| {
            ResId(cap.res_id).ty() == 0
                && cap.rights == crate::syscall::UnmappedRamModeV1::SharedData.rights()
                && cap.mac != 0
                && !caps[..index].iter().any(|old| old.res_id == cap.res_id)
        })
}

pub fn file_name_digest(namespace_id: u32, name: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.storage.file_name.v1\0");
    hasher.update(namespace_id.to_le_bytes());
    hasher.update((name.len() as u32).to_le_bytes());
    hasher.update(name);
    hasher.finalize().into()
}

pub fn file_payload_digest(content: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(b"kagiroi.storage.file_payload.v1\0");
    hasher.update((content.len() as u64).to_le_bytes());
    hasher.update(content);
    hasher.finalize().into()
}

/// Split a named-file payload into `(name, content)`.
pub fn storage_channel_file_payload_split_v1(payload: &[u8]) -> Option<(&[u8], &[u8])> {
    let len_bytes: [u8; 2] = payload.get(..2)?.try_into().ok()?;
    let name_len = u16::from_le_bytes(len_bytes) as usize;
    if name_len == 0 || name_len > STORAGE_CHANNEL_FILE_NAME_MAX_V1 {
        return None;
    }
    let name = payload.get(2..2 + name_len)?;
    if name.contains(&0) {
        return None;
    }
    Some((name, &payload[2 + name_len..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_fits_one_header_page_and_one_payload_page_per_slot() {
        assert_eq!(STORAGE_CHANNEL_PAGES_V1, 5);
        assert_eq!(storage_channel_slot_offset_v1(0), Some(128));
        assert_eq!(storage_channel_slot_offset_v1(3), Some(128 + 3 * 64));
        assert_eq!(storage_channel_slot_offset_v1(4), None);
        assert_eq!(storage_channel_slot_data_offset_v1(0), Some(4096));
        assert_eq!(storage_channel_slot_data_offset_v1(3), Some(4 * 4096));
        assert_eq!(storage_channel_slot_data_offset_v1(4), None);
        assert_eq!(STORAGE_CHANNEL_MAX_BLOCKS_V1, 8);
        assert_eq!(&STORAGE_CHANNEL_MAGIC_V1.to_le_bytes(), b"SQC1");
    }

    #[test]
    fn file_payload_split_requires_a_bounded_nul_free_name() {
        let mut payload = std::vec::Vec::new();
        payload.extend_from_slice(&4u16.to_le_bytes());
        payload.extend_from_slice(b"a.md");
        payload.extend_from_slice(b"body");
        assert_eq!(
            storage_channel_file_payload_split_v1(&payload),
            Some((&b"a.md"[..], &b"body"[..]))
        );
        assert_eq!(storage_channel_file_payload_split_v1(&[0, 0]), None);
        assert_eq!(storage_channel_file_payload_split_v1(&[5, 0, b'a']), None);
        assert_eq!(
            storage_channel_file_payload_split_v1(&[2, 0, b'a', 0]),
            None
        );
        let mut long = std::vec::Vec::new();
        long.extend_from_slice(&65u16.to_le_bytes());
        long.extend_from_slice(&[b'x'; 65]);
        assert_eq!(storage_channel_file_payload_split_v1(&long), None);
    }

    #[test]
    fn sequence_maps_to_a_fixed_ring_slot_and_zero_is_invalid() {
        assert_eq!(storage_channel_slot_for_seq_v1(0), None);
        assert_eq!(storage_channel_slot_for_seq_v1(1), Some(0));
        assert_eq!(storage_channel_slot_for_seq_v1(4), Some(3));
        assert_eq!(storage_channel_slot_for_seq_v1(5), Some(0));
    }
}
