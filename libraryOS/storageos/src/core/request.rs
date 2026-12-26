//! A request accepted from `storage.request_channel.v1`, already copied into
//! StorageOS-owned memory. Backends never read client-shared pages.

use abi::storage::StorageOpcode;
use alloc::vec::Vec;

/// Named-file operation carried on the channel. Save is authorised as a
/// write effect and load as a read effect of the same namespace.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileOp {
    Save,
    Load,
    BuildCopy,
    BuildVerify,
    WorkspaceAttach,
    OwnerSave,
    OwnerLoad,
    ReaderControl,
    ReaderModule,
    ReaderSelection,
}

#[derive(Debug, PartialEq, Eq)]
pub struct StorageRequest {
    /// Channel slot that receives the completion.
    pub slot: u16,
    pub seq_no: u64,
    pub opcode: StorageOpcode,
    pub namespace_id: u32,
    pub lba: u64,
    pub block_count: u32,
    pub user_token: u64,
    pub file: Option<FileOp>,
    /// Bounce copy of the write payload (exactly `block_count * 512` bytes for
    /// block writes, the name/content payload for file operations, empty
    /// otherwise).
    pub payload: Vec<u8>,
}

impl StorageRequest {
    /// What a completion needs of a request. The payload stays with the
    /// dispatch, so keeping this for an interrupted request cannot fail.
    pub fn without_payload(&self) -> Self {
        Self {
            slot: self.slot,
            seq_no: self.seq_no,
            opcode: self.opcode,
            namespace_id: self.namespace_id,
            lba: self.lba,
            block_count: self.block_count,
            user_token: self.user_token,
            file: self.file,
            payload: Vec::new(),
        }
    }
}
