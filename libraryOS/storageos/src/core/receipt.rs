//! Recover one committed named-file completion, never repeat the effect.
use super::{
    authority_snapshot::{
        SnapshotLocation, SnapshotSelection, SnapshotState, select_authority_snapshot,
    },
    block_io::{BlockIo, BlockWrite},
    file_store::{FileSaveReceiptV1, load_record},
    request::{FileOp, StorageRequest},
};
use abi::storage::{STORAGE_JOURNAL_RECORD_FILE_COMMIT, StorageOpcode};
use alloc::vec::Vec;
use libos_common::{Error, Result};
use sha2::{Digest, Sha256};

/// The second half of the answer already binds the entire file record
/// and the hash of the actual journal tip, including its epoch. Compaction
/// may replace the original channel sequence and token in that tip.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Stamp([u8; 32]);

impl Stamp {
    fn for_answer(
        peer: [u8; 32],
        req: &StorageRequest,
        location: SnapshotLocation,
        answer: &[u8],
    ) -> Option<Self> {
        let operation = match req.file? {
            FileOp::Save => abi::storage_channel::STORAGE_CHANNEL_OP_FILE_SAVE_V1,
            FileOp::OwnerSave => abi::storage::owner_file::SAVE,
            _ => return None,
        };
        if req.opcode != StorageOpcode::Write || req.block_count != 0 || answer.len() != 64 {
            return None;
        }
        let mut hash = Sha256::new();
        hash.update(b"kagiroi.storage.pending-reply.v1\0");
        hash.update(peer);
        hash.update(req.slot.to_le_bytes());
        hash.update(req.seq_no.to_le_bytes());
        hash.update(req.user_token.to_le_bytes());
        hash.update(operation.to_le_bytes());
        hash.update(req.namespace_id.to_le_bytes());
        hash.update(req.lba.to_le_bytes());
        hash.update(req.block_count.to_le_bytes());
        hash.update(location.plane.start_lba().to_le_bytes());
        hash.update(location.generation.to_le_bytes());
        hash.update(answer);
        Some(Self(hash.finalize().into()))
    }

    /// Only the success path after FLUSH #2 receives a FileSaveReceiptV1.
    pub(crate) fn committed(
        peer: [u8; 32],
        req: &StorageRequest,
        state: SnapshotState,
        receipt: &FileSaveReceiptV1,
    ) -> Option<Self> {
        let file = &receipt.record;
        if state.quarantined
            || req.namespace_id != file.namespace_id
            || file.save_receipt_digest(&receipt.journal_record_hash) != receipt.receipt_digest
        {
            return None;
        }
        let mut answer = [0; 64];
        answer[..32].copy_from_slice(&file.payload_digest);
        answer[32..].copy_from_slice(&receipt.receipt_digest);
        Self::for_answer(peer, req, state.current?, &answer)
    }

    pub(crate) fn matches(
        self,
        peer: [u8; 32],
        req: &StorageRequest,
        state: SnapshotState,
        answer: &[u8],
    ) -> bool {
        !state.quarantined
            && state
                .current
                .is_some_and(|where_| Self::for_answer(peer, req, where_, answer) == Some(self))
    }

    /// Do not use the service's in-memory file table or journal. Even after a
    /// successful FLUSH we require the selected plane and actual file contents.
    pub(crate) fn rebuild(
        self,
        peer: [u8; 32],
        req: &StorageRequest,
        state: SnapshotState,
        io: &mut dyn BlockIo,
    ) -> Option<[u8; 64]> {
        if state.quarantined {
            return None;
        }
        let mut read = ReadOnly(io);
        let SnapshotSelection::Selected { snapshot, .. } =
            select_authority_snapshot(&mut read).ok()?
        else {
            return None;
        };
        if snapshot.location != state.current? {
            return None;
        }
        let file = snapshot.files.last()?;
        let tip = snapshot.records.last()?;
        if tip.record_type != STORAGE_JOURNAL_RECORD_FILE_COMMIT
            || tip.namespace_id != req.namespace_id
            || file.namespace_id != req.namespace_id
            || tip.payload_digest != file.digest()
        {
            return None;
        }
        let mut answer = [0; 64];
        answer[..32].copy_from_slice(&file.payload_digest);
        answer[32..].copy_from_slice(&file.save_receipt_digest(&tip.record_hash));
        if !self.matches(peer, req, state, &answer) {
            return None;
        }
        load_record(&mut read, file).ok()?;
        Some(answer)
    }
}

/// Limit even future snapshot code to reads when completing an effect.
struct ReadOnly<'a>(&'a mut dyn BlockIo);
impl BlockIo for ReadOnly<'_> {
    fn max_read_blocks(&self) -> u32 {
        self.0.max_read_blocks()
    }
    fn read_blocks(&mut self, lba: u64, blocks: u32) -> Result<Vec<u8>> {
        self.0.read_blocks(lba, blocks)
    }
    fn write_source(&mut self, _: u64, _: u32, _: BlockWrite<'_>) -> Result<()> {
        Err(Error::InvalidArgument)
    }
    fn flush(&mut self) -> Result<()> {
        Err(Error::InvalidArgument)
    }
}
