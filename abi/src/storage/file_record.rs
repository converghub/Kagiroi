//! Named-file records stored in KGAUTH01 snapshots.
//!
//! StorageOS and the host verifier use the same stored bytes and bounds.
//! The record and its digests carry no device or execution authority.

use sha2::{Digest, Sha256};

pub const FILE_BLOCK_BYTES: usize = 512;
pub const AUTHORITY_SNAPSHOT_START_LBA: u64 = 8192;
pub const AUTHORITY_SNAPSHOT_BLOCKS: u32 = 128;
/// First LBA after the two 64 KiB authority snapshot planes.
pub const FILE_DATA_START_LBA: u64 =
    AUTHORITY_SNAPSHOT_START_LBA + 2 * AUTHORITY_SNAPSHOT_BLOCKS as u64;
pub const FILE_DATA_BLOCKS: u64 = 2048;
pub const STORAGE_FILE_RECORD_VERSION_V1: u32 = 1;
pub const STORAGE_FILE_RECORD_ENCODED_BYTES_V1: usize = 96;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageFileRecordV1 {
    pub version: u32,
    pub namespace_id: u32,
    pub data_lba: u64,
    pub block_count: u32,
    pub byte_len: u32,
    /// Per-name save count.
    pub revision: u64,
    pub name_digest: [u8; 32],
    pub payload_digest: [u8; 32],
}

impl StorageFileRecordV1 {
    pub fn encode(&self) -> [u8; STORAGE_FILE_RECORD_ENCODED_BYTES_V1] {
        let mut bytes = [0; STORAGE_FILE_RECORD_ENCODED_BYTES_V1];
        bytes[0..4].copy_from_slice(&self.version.to_le_bytes());
        bytes[4..8].copy_from_slice(&self.namespace_id.to_le_bytes());
        bytes[8..16].copy_from_slice(&self.data_lba.to_le_bytes());
        bytes[16..20].copy_from_slice(&self.block_count.to_le_bytes());
        bytes[20..24].copy_from_slice(&self.byte_len.to_le_bytes());
        bytes[24..32].copy_from_slice(&self.revision.to_le_bytes());
        bytes[32..64].copy_from_slice(&self.name_digest);
        bytes[64..96].copy_from_slice(&self.payload_digest);
        bytes
    }

    pub fn decode(bytes: &[u8]) -> Option<Self> {
        if bytes.len() != STORAGE_FILE_RECORD_ENCODED_BYTES_V1 {
            return None;
        }
        let record = Self {
            version: u32::from_le_bytes(bytes[0..4].try_into().ok()?),
            namespace_id: u32::from_le_bytes(bytes[4..8].try_into().ok()?),
            data_lba: u64::from_le_bytes(bytes[8..16].try_into().ok()?),
            block_count: u32::from_le_bytes(bytes[16..20].try_into().ok()?),
            byte_len: u32::from_le_bytes(bytes[20..24].try_into().ok()?),
            revision: u64::from_le_bytes(bytes[24..32].try_into().ok()?),
            name_digest: bytes[32..64].try_into().ok()?,
            payload_digest: bytes[64..96].try_into().ok()?,
        };
        record.valid().then_some(record)
    }

    pub fn valid(&self) -> bool {
        let blocks = self.byte_len.div_ceil(FILE_BLOCK_BYTES as u32);
        let end = self.data_lba.checked_add(u64::from(self.block_count));
        self.version == STORAGE_FILE_RECORD_VERSION_V1
            && self.block_count == blocks
            && self.revision != 0
            && self.data_lba >= FILE_DATA_START_LBA
            && end.is_some_and(|end| end <= FILE_DATA_START_LBA + FILE_DATA_BLOCKS)
    }

    pub fn digest(&self) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(b"kagiroi.storage.file_record.v1\0");
        hasher.update(self.encode());
        hasher.finalize().into()
    }

    pub fn save_receipt_digest(&self, journal_record_hash: &[u8; 32]) -> [u8; 32] {
        let mut hasher = Sha256::new();
        hasher.update(b"kagiroi.storage.file_receipt.v1\0");
        hasher.update(self.digest());
        hasher.update(journal_record_hash);
        hasher.finalize().into()
    }
}
