use core::sync::atomic::{AtomicU32, AtomicU64};

pub mod file_record;
pub mod owner_file;
pub mod reader;
pub mod reader_lab;

pub const STORAGE_QUEUE_MAGIC: u32 = 0x5351_4E30; // 'SQN0'
pub const STORAGE_QUEUE_VERSION: u32 = 1;
pub const STORAGE_QUEUE_MAX_IOV: usize = 4;

pub const STORAGE_QUEUE_STATUS_EMPTY: u32 = 0;
pub const STORAGE_QUEUE_STATUS_READY: u32 = 1;
pub const STORAGE_QUEUE_STATUS_PROCESSING: u32 = 2;
pub const STORAGE_QUEUE_STATUS_COMPLETED: u32 = 3;

pub const STORAGE_DMA_REGION_QUEUE: u32 = 0;
pub const STORAGE_DMA_REGION_DATA: u32 = 1;

pub const STORAGE_IPC_FLAG_HAS_CAPS: u16 = 1 << 0;

pub const STORAGE_IOV_FLAG_HAS_CAP: u32 = 1 << 0;

pub const STORAGE_COMPLETION_STATUS_OK: u16 = 0;
pub const STORAGE_COMPLETION_STATUS_INVALID: u16 = 1;
pub const STORAGE_COMPLETION_STATUS_PERM: u16 = 2;
pub const STORAGE_COMPLETION_STATUS_NOT_FOUND: u16 = 3;
pub const STORAGE_COMPLETION_STATUS_IO: u16 = 4;

pub const STORAGE_EVIDENCE_OBJECT_VERSION_V1: u32 = 1;
pub const STORAGE_RECOVERABILITY_PRECONDITION_VERSION_V1: u32 = 1;
pub const STORAGE_COMMIT_WITNESS_VERSION_V1: u32 = 1;
pub const STORAGE_COMMIT_RECEIPT_VERSION_V1: u32 = 1;
pub const STORAGE_NAMESPACE_DESCRIPTOR_VERSION_V1: u32 = 1;
pub const STORAGE_AUTHORITY_DECISION_VERSION_V1: u32 = 1;
pub const STORAGE_JOURNAL_SEGMENT_HEADER_VERSION_V1: u32 = 1;
pub const STORAGE_JOURNAL_RECORD_VERSION_V1: u32 = 1;
pub const STORAGE_FLUSH_SEAL_VERSION_V1: u32 = 1;
pub const STORAGE_REPLAY_RECEIPT_VERSION_V1: u32 = 1;
pub const STORAGE_CORRUPTION_REPORT_VERSION_V1: u32 = 1;

pub const STORAGE_EVIDENCE_KIND_PAYLOAD_DIGEST: u16 = 1;
pub const STORAGE_EVIDENCE_KIND_JOURNAL_ENTRY: u16 = 2;
pub const STORAGE_EVIDENCE_KIND_RECOVERY_SCAN: u16 = 3;

pub const STORAGE_RECOVERABILITY_FLAG_QUEUE_REPLAYABLE: u32 = 1 << 0;
pub const STORAGE_RECOVERABILITY_FLAG_ARTIFACT_PRESENT: u32 = 1 << 1;
pub const STORAGE_RECOVERABILITY_FLAG_DIGEST_VERIFIED: u32 = 1 << 2;

pub const STORAGE_COMMIT_WITNESS_FLAG_FLUSH_REQUIRED: u32 = 1 << 0;
pub const STORAGE_COMMIT_WITNESS_FLAG_RECOVERY_SAFE: u32 = 1 << 1;
pub const STORAGE_COMMIT_WITNESS_FLAG_TRACE_BOUND: u32 = 1 << 2;

pub const STORAGE_CORRUPTION_NONE: u16 = 0;
pub const STORAGE_CORRUPTION_DIGEST_MISMATCH: u16 = 1;
pub const STORAGE_CORRUPTION_LENGTH_MISMATCH: u16 = 2;
pub const STORAGE_CORRUPTION_PRECONDITION_MISSING: u16 = 3;

pub const STORAGE_NAMESPACE_CLASS_PERSISTENT_BLOCK: u16 = 0;
pub const STORAGE_NAMESPACE_CLASS_SWAP_EPHEMERAL: u16 = 1;
pub const STORAGE_NAMESPACE_CLASS_ARTIFACT_STORE: u16 = 2;
pub const STORAGE_NAMESPACE_CLASS_JOURNAL_ONLY_TEST: u16 = 5;

pub const STORAGE_BACKEND_KIND_VIRTIO_BLOCK: u16 = 0;
pub const STORAGE_BACKEND_KIND_SWAP_STORE: u16 = 2;
pub const STORAGE_BACKEND_KIND_JOURNAL_ONLY_TEST: u16 = 5;

pub const STORAGE_EFFECT_READ: u32 = 1 << 0;
pub const STORAGE_EFFECT_WRITE: u32 = 1 << 1;
pub const STORAGE_EFFECT_FLUSH: u32 = 1 << 2;
pub const STORAGE_EFFECT_IDENTIFY: u32 = 1 << 3;

pub const STORAGE_AUTHORITY_ALLOW: u16 = 0;
pub const STORAGE_AUTHORITY_REJECT_UNKNOWN_NAMESPACE: u16 = 2;
pub const STORAGE_AUTHORITY_REJECT_MISSING_CAPABILITY: u16 = 3;
pub const STORAGE_AUTHORITY_REJECT_LEASE_REVOKED: u16 = 4;
pub const STORAGE_AUTHORITY_REJECT_POLICY: u16 = 5;

pub const STORAGE_JOURNAL_RECORD_NAMESPACE_DESCRIPTOR: u16 = 1;
pub const STORAGE_JOURNAL_RECORD_AUTHORITY_DECISION: u16 = 2;
pub const STORAGE_JOURNAL_RECORD_WRITE_INTENT: u16 = 3;
pub const STORAGE_JOURNAL_RECORD_DEVICE_SUBMIT: u16 = 4;
pub const STORAGE_JOURNAL_RECORD_DEVICE_COMPLETE: u16 = 5;
pub const STORAGE_JOURNAL_RECORD_COMMIT_RECEIPT: u16 = 6;
pub const STORAGE_JOURNAL_RECORD_FLUSH_REQUESTED: u16 = 7;
pub const STORAGE_JOURNAL_RECORD_FLUSH_SEALED: u16 = 8;
pub const STORAGE_JOURNAL_RECORD_COMMIT_WITNESS: u16 = 9;
pub const STORAGE_JOURNAL_RECORD_RECOVERY_REPLAY: u16 = 12;
pub const STORAGE_JOURNAL_RECORD_LEASE_REVOKED: u16 = 13;
pub const STORAGE_JOURNAL_RECORD_CORRUPTION_REPORT: u16 = 14;
/// Binds one StorageOS named-file record (name/payload digest, data LBA).
pub const STORAGE_JOURNAL_RECORD_FILE_COMMIT: u16 = 15;
/// First record of a compacted journal: binds the discarded chain root and
/// record count; the live file records follow it.
pub const STORAGE_JOURNAL_RECORD_JOURNAL_COMPACTED: u16 = 16;

pub const STORAGE_FLUSH_SEAL_FLAG_NO_NEW_RECORDS: u32 = 1 << 0;
pub const STORAGE_FLUSH_SEAL_FLAG_EMPTY: u32 = STORAGE_FLUSH_SEAL_FLAG_NO_NEW_RECORDS;
pub const STORAGE_FLUSH_SEAL_FLAG_DURABLE_MUTATION: u32 = 1 << 1;

pub const STORAGE_REPLAY_STATUS_ACCEPTED: u16 = 0;
pub const STORAGE_REPLAY_STATUS_REJECTED_MISSING_PRECONDITION: u16 = 1;
pub const STORAGE_REPLAY_STATUS_REJECTED_DIGEST_MISMATCH: u16 = 2;
pub const STORAGE_REPLAY_STATUS_REJECTED_JOURNAL_GAP: u16 = 4;
pub const STORAGE_REPLAY_STATUS_REJECTED_NAMESPACE_EPOCH: u16 = 5;

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageQueueDmaInfo {
    pub base_pfn: u32,
    pub page_count: u32,
    pub kernel_vaddr: u64,
    pub flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageEvidenceObjectV1 {
    pub version: u32,
    pub kind: u16,
    pub flags: u16,
    pub namespace_id: u32,
    pub reserved0: u32,
    pub seq_no: u64,
    pub token: u64,
    pub len: u64,
    pub digest: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageRecoverabilityPreconditionV1 {
    pub version: u32,
    pub flags: u32,
    pub namespace_id: u32,
    pub required_evidence_count: u32,
    pub last_seq_no: u64,
    pub queue_head: u32,
    pub queue_tail: u32,
    pub evidence_root: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageCommitWitnessV1 {
    pub version: u32,
    pub flags: u32,
    pub namespace_id: u32,
    pub opcode: u32,
    pub seq_no: u64,
    pub token: u64,
    pub lba: u64,
    pub block_count: u32,
    pub evidence_count: u32,
    pub precondition_digest: [u8; 32],
    pub payload_digest: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageCommitReceiptV1 {
    pub version: u32,
    pub status: u16,
    pub corruption_code: u16,
    pub namespace_id: u32,
    pub reserved0: u32,
    pub seq_no: u64,
    pub token: u64,
    pub witness_digest: [u8; 32],
    pub committed_digest: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageNamespaceDescriptorV1 {
    pub version: u32,
    pub flags: u32,
    pub namespace_id: u32,
    pub namespace_class: u16,
    pub backend_kind: u16,
    pub allowed_effects: u32,
    pub capability_rights: u32,
    pub lease_epoch: u64,
    pub lease_expiry_ticks: u64,
    pub journal_epoch: u64,
    pub policy_digest: [u8; 32],
    pub backend_digest: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageAuthorityDecisionV1 {
    pub version: u32,
    pub decision_code: u16,
    pub opcode: u16,
    pub namespace_id: u32,
    pub allowed_effects: u32,
    pub requested_effects: u32,
    pub seq_no: u64,
    pub token: u64,
    pub lease_epoch: u64,
    pub journal_epoch: u64,
    pub namespace_descriptor_digest: [u8; 32],
    pub policy_digest: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageJournalSegmentHeaderV1 {
    pub version: u32,
    pub flags: u32,
    pub namespace_id: u32,
    pub reserved0: u32,
    pub journal_epoch: u64,
    pub segment_seq: u64,
    pub base_record_seq: u64,
    pub prev_segment_hash: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageJournalRecordV1 {
    pub version: u32,
    pub record_type: u16,
    pub flags: u16,
    pub namespace_id: u32,
    pub reserved0: u32,
    pub journal_epoch: u64,
    pub record_seq: u64,
    pub storage_seq_no: u64,
    pub token: u64,
    pub prev_record_hash: [u8; 32],
    pub payload_digest: [u8; 32],
    pub record_hash: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageFlushSealV1 {
    pub version: u32,
    pub flags: u32,
    pub namespace_id: u32,
    pub reserved0: u32,
    pub journal_epoch: u64,
    pub segment_seq: u64,
    pub device_flush_seq: u64,
    pub sealed_record_count: u64,
    pub segment_root: [u8; 32],
    pub seal_digest: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageReplayReceiptV1 {
    pub version: u32,
    pub status: u16,
    pub rejection_code: u16,
    pub namespace_id: u32,
    pub reserved0: u32,
    pub journal_epoch: u64,
    pub replayed_record_count: u32,
    pub rejected_record_count: u32,
    pub last_record_seq: u64,
    pub replay_digest: [u8; 32],
    pub evidence_digest: [u8; 32],
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageCorruptionReportV1 {
    pub version: u32,
    pub corruption_code: u16,
    pub reserved0: u16,
    pub namespace_id: u32,
    pub journal_epoch: u64,
    pub seq_no: u64,
    pub token: u64,
    pub expected_digest: [u8; 32],
    pub observed_digest: [u8; 32],
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageOpcode {
    Read = 0,
    Write = 1,
    Flush = 2,
    Identify = 3,
}

impl StorageOpcode {
    pub fn from_raw(raw: u32) -> Option<Self> {
        match raw {
            0 => Some(Self::Read),
            1 => Some(Self::Write),
            2 => Some(Self::Flush),
            3 => Some(Self::Identify),
            _ => None,
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageIov {
    pub phys_addr: u64,
    pub len: u32,
    pub flags: u32,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageQueueCap {
    pub res_id: u32,
    pub rights: u32,
    pub mac: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageIpcRequestHeader {
    pub opcode: u32,
    pub namespace_id: u32,
    pub lba: u64,
    pub block_count: u32,
    pub iov_count: u16,
    pub reserved: u16,
    pub user_token: u64,
}

impl StorageIpcRequestHeader {
    pub const fn wire_size(iov_count: usize) -> usize {
        core::mem::size_of::<Self>() + iov_count * core::mem::size_of::<StorageIov>()
    }
}

#[repr(C)]
pub struct StorageQueueHeader {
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

impl StorageQueueHeader {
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

impl Default for StorageQueueHeader {
    fn default() -> Self {
        Self::empty()
    }
}

#[repr(C)]
pub struct StorageQueueEntry {
    pub status: AtomicU32,
    pub namespace_id: u32,
    pub opcode: u32,
    pub reserved: u32,
    pub lba: u64,
    pub block_count: u32,
    pub iov_count: u16,
    pub flags: u16,
    pub user_token: u64,
    pub seq_no: u64,
    pub iov: [StorageIov; STORAGE_QUEUE_MAX_IOV],
    pub caps: [StorageQueueCap; STORAGE_QUEUE_MAX_IOV],
}

impl StorageQueueEntry {
    pub const fn zeroed() -> Self {
        Self {
            status: AtomicU32::new(STORAGE_QUEUE_STATUS_EMPTY),
            namespace_id: 0,
            opcode: 0,
            reserved: 0,
            lba: 0,
            block_count: 0,
            iov_count: 0,
            flags: 0,
            user_token: 0,
            seq_no: 0,
            iov: [StorageIov {
                phys_addr: 0,
                len: 0,
                flags: 0,
            }; STORAGE_QUEUE_MAX_IOV],
            caps: [StorageQueueCap {
                res_id: 0,
                rights: 0,
                mac: 0,
            }; STORAGE_QUEUE_MAX_IOV],
        }
    }
}

impl Default for StorageQueueEntry {
    fn default() -> Self {
        Self::zeroed()
    }
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageQueueDebugSlot {
    pub head: u32,
    pub tail: u32,
    pub seq: u64,
    pub slot_index: u16,
    pub reserved: u16,
    pub slot_status: u32,
    pub slot_seq: u64,
    pub slot_user_token: u64,
}

#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct StorageCompletion {
    pub seq_no: u64,
    pub user_token: u64,
    pub status: u16,
    pub reserved: u16,
}

#[repr(C)]
#[derive(Debug)]
pub struct StorageWaitResumeSlot {
    pub request_seq: AtomicU64,
    pub request_entry: AtomicU64,
    pub request_stack: AtomicU64,
    pub resume_rip: AtomicU64,
    pub applied_seq: AtomicU64,
    pub state: AtomicU32,
    pub reserved: u32,
}

impl StorageWaitResumeSlot {
    pub const fn new() -> Self {
        Self {
            request_seq: AtomicU64::new(0),
            request_entry: AtomicU64::new(0),
            request_stack: AtomicU64::new(0),
            resume_rip: AtomicU64::new(0),
            applied_seq: AtomicU64::new(0),
            state: AtomicU32::new(StorageWaitResumeState::Idle as u32),
            reserved: 0,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    /// These numbers are stored on the device. A journal written before a
    /// change must still be read the same way after it.
    #[test]
    fn stored_record_and_corruption_numbers_are_fixed() {
        assert_eq!(
            [
                STORAGE_CORRUPTION_NONE,
                STORAGE_CORRUPTION_DIGEST_MISMATCH,
                STORAGE_CORRUPTION_LENGTH_MISMATCH,
                STORAGE_CORRUPTION_PRECONDITION_MISSING,
            ],
            [0, 1, 2, 3]
        );
        assert_eq!(
            [
                STORAGE_JOURNAL_RECORD_NAMESPACE_DESCRIPTOR,
                STORAGE_JOURNAL_RECORD_AUTHORITY_DECISION,
                STORAGE_JOURNAL_RECORD_WRITE_INTENT,
                STORAGE_JOURNAL_RECORD_DEVICE_SUBMIT,
                STORAGE_JOURNAL_RECORD_DEVICE_COMPLETE,
                STORAGE_JOURNAL_RECORD_COMMIT_RECEIPT,
                STORAGE_JOURNAL_RECORD_FLUSH_REQUESTED,
                STORAGE_JOURNAL_RECORD_FLUSH_SEALED,
                STORAGE_JOURNAL_RECORD_COMMIT_WITNESS,
                STORAGE_JOURNAL_RECORD_RECOVERY_REPLAY,
                STORAGE_JOURNAL_RECORD_LEASE_REVOKED,
                STORAGE_JOURNAL_RECORD_CORRUPTION_REPORT,
                STORAGE_JOURNAL_RECORD_FILE_COMMIT,
                STORAGE_JOURNAL_RECORD_JOURNAL_COMPACTED,
            ],
            [1, 2, 3, 4, 5, 6, 7, 8, 9, 12, 13, 14, 15, 16]
        );
        assert_eq!(STORAGE_FLUSH_SEAL_FLAG_EMPTY, 1);
        assert_eq!(STORAGE_FLUSH_SEAL_FLAG_DURABLE_MUTATION, 2);
    }
}

impl Default for StorageWaitResumeSlot {
    fn default() -> Self {
        Self::new()
    }
}

#[repr(u32)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StorageWaitResumeState {
    Idle = 0,
    Armed = 1,
    Applied = 2,
}

pub mod build_volume;
pub mod persistent_pages;
pub mod store_pages;

pub mod workspace_pages;

pub mod workspace_image;
