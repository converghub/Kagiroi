use crate::storage_core::request::StorageRequest;
use crate::storage_core::{evidence, journal};
use abi::storage::StorageOpcode;
use alloc::collections::BTreeMap;
use alloc::vec;
use alloc::vec::Vec;
use libos_common::Error;
use sha2::{Digest, Sha256};

const SECTOR_SIZE: usize = 512;

pub const fn namespace_id() -> u32 {
    abi::swap::SWAP_NAMESPACE_ID
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub struct ArtifactRef {
    pub digest: [u8; 32],
    pub len: u64,
}

#[derive(Default)]
pub struct ArtifactStore {
    blobs: BTreeMap<[u8; 32], Vec<u8>>,
}

impl ArtifactStore {
    pub fn put(&mut self, payload: Vec<u8>) -> ArtifactRef {
        let digest = Sha256::digest(&payload);
        let mut digest_bytes = [0u8; 32];
        digest_bytes.copy_from_slice(digest.as_slice());
        let len = payload.len() as u64;
        self.blobs.entry(digest_bytes).or_insert(payload);
        ArtifactRef {
            digest: digest_bytes,
            len,
        }
    }

    pub fn get(&self, artifact: &ArtifactRef) -> Result<&[u8], Error> {
        let payload = self
            .blobs
            .get(&artifact.digest)
            .map(|buf| buf.as_slice())
            .ok_or(Error::NotFound)?;
        match evidence::detect_payload_corruption(&artifact.digest, artifact.len, payload) {
            abi::storage::STORAGE_CORRUPTION_NONE => Ok(payload),
            _ => Err(Error::IOError),
        }
    }

    #[cfg(test)]
    pub fn corrupt_for_test(&mut self, artifact: &ArtifactRef, payload: Vec<u8>) {
        self.blobs.insert(artifact.digest, payload);
    }

    pub fn blob_count(&self) -> usize {
        self.blobs.len()
    }
}

#[derive(Debug, Clone)]
pub struct SwapEntry {
    pub token: u64,
    pub offset: u64,
    pub len: u64,
}

#[derive(Default)]
pub struct SwapStore {
    next_sector: u64,
    entries: BTreeMap<u64, SwapEntry>,
    payload_refs_by_offset: BTreeMap<u64, ArtifactRef>,
    artifacts: ArtifactStore,
}

impl SwapStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn assign_region(&mut self, token: u64, len_bytes: usize) -> SwapEntry {
        let sectors = len_bytes.div_ceil(SECTOR_SIZE);
        let len = (sectors * SECTOR_SIZE) as u64;
        let offset = self.next_sector * SECTOR_SIZE as u64;
        self.next_sector += sectors as u64;
        let entry = SwapEntry { token, offset, len };
        self.entries.insert(token, entry.clone());
        entry
    }

    pub fn artifact_blob_count(&self) -> usize {
        self.artifacts.blob_count()
    }

    pub fn offset_count(&self) -> usize {
        self.payload_refs_by_offset.len()
    }

    pub fn store_payload_at(&mut self, offset: u64, payload: Vec<u8>) -> ArtifactRef {
        let artifact = self.artifacts.put(payload);
        self.payload_refs_by_offset.insert(offset, artifact);
        artifact
    }

    pub fn read_payload_at(&self, offset: u64) -> Result<&[u8], Error> {
        let artifact = self
            .payload_refs_by_offset
            .get(&offset)
            .ok_or(Error::NotFound)?;
        self.artifacts.get(artifact)
    }

    pub fn handle_write_at(&mut self, offset: u64, payload: Vec<u8>) -> Result<ArtifactRef, Error> {
        Ok(self.store_payload_at(offset, payload))
    }

    pub fn handle_read_at(&self, offset: u64) -> Result<(&[u8], ArtifactRef), Error> {
        let artifact = *self
            .payload_refs_by_offset
            .get(&offset)
            .ok_or(Error::NotFound)?;
        let payload = self.artifacts.get(&artifact)?;
        Ok((payload, artifact))
    }

    pub fn handle_write(&mut self, token: u64, payload: Vec<u8>) -> Result<ArtifactRef, Error> {
        let offset = self
            .entries
            .get(&token)
            .map(|entry| entry.offset)
            .unwrap_or(token);
        self.handle_write_at(offset, payload)
    }

    pub fn handle_read(&self, token: u64) -> Result<(&[u8], ArtifactRef), Error> {
        let offset = self
            .entries
            .get(&token)
            .map(|entry| entry.offset)
            .unwrap_or(token);
        self.handle_read_at(offset)
    }

    pub fn lookup(&self, token: u64) -> Option<&SwapEntry> {
        self.entries.get(&token)
    }

    /// Serve a bounce-copied channel request against the ephemeral swap store.
    pub fn handle_request(&mut self, work: &StorageRequest) -> Result<Vec<u8>, Error> {
        const SWAP_SECTOR_BYTES: u64 = 512;
        let offset = work.lba.saturating_mul(SWAP_SECTOR_BYTES);
        match work.opcode {
            StorageOpcode::Write => {
                if work.payload.is_empty() {
                    return Err(Error::InvalidArgument);
                }
                let payload_len = work.payload.len();
                let artifact = self.handle_write_at(offset, work.payload.clone())?;
                journal::log_swap_artifact(journal::SwapArtifactLogInput {
                    event: "swap_write",
                    namespace_id: work.namespace_id,
                    seq_no: work.seq_no,
                    token: work.user_token,
                    offset,
                    len: payload_len,
                    digest: Some(&artifact.digest),
                    note: "cas_store",
                });
                Ok(Vec::new())
            }
            StorageOpcode::Read => {
                let total_len = (work.block_count as usize).saturating_mul(SECTOR_SIZE);
                if total_len == 0 {
                    return Err(Error::InvalidArgument);
                }
                let (stored, artifact) = self.handle_read_at(offset)?;
                let mut buffer = vec![0u8; total_len];
                let copy_len = core::cmp::min(buffer.len(), stored.len());
                buffer[..copy_len].copy_from_slice(&stored[..copy_len]);
                journal::log_swap_artifact(journal::SwapArtifactLogInput {
                    event: "swap_read",
                    namespace_id: work.namespace_id,
                    seq_no: work.seq_no,
                    token: work.user_token,
                    offset,
                    len: copy_len,
                    digest: Some(&artifact.digest),
                    note: "cas_load",
                });
                Ok(buffer)
            }
            StorageOpcode::Flush => {
                journal::log_swap_artifact(journal::SwapArtifactLogInput {
                    event: "swap_flush",
                    namespace_id: work.namespace_id,
                    seq_no: work.seq_no,
                    token: work.user_token,
                    offset,
                    len: self.offset_count(),
                    digest: None,
                    note: "noop",
                });
                Ok(Vec::new())
            }
            StorageOpcode::Identify => Err(Error::InvalidArgument),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::{ArtifactStore, SwapStore};
    use alloc::vec;

    #[test]
    fn artifact_store_deduplicates_identical_payloads() {
        let mut store = ArtifactStore::default();

        let first = store.put(vec![1, 2, 3, 4]);
        let second = store.put(vec![1, 2, 3, 4]);

        assert_eq!(first, second);
        assert_eq!(store.blob_count(), 1);
        assert_eq!(store.get(&first).expect("payload"), &[1, 2, 3, 4]);
    }

    #[test]
    fn artifact_store_rejects_corrupted_payload_for_digest_key() {
        let mut store = ArtifactStore::default();
        let artifact = store.put(vec![1, 2, 3, 4]);

        store.corrupt_for_test(&artifact, vec![1, 2, 3, 5]);

        assert_eq!(store.get(&artifact), Err(libos_common::Error::IOError));
    }

    #[test]
    fn swap_store_reuses_artifact_for_identical_payloads_across_offsets() {
        let mut store = SwapStore::new();

        let first = store
            .handle_write_at(0, vec![9, 8, 7, 6])
            .expect("first write");
        let second = store
            .handle_write_at(512, vec![9, 8, 7, 6])
            .expect("second write");

        assert_eq!(first, second);
        assert_eq!(store.artifact_blob_count(), 1);
        assert_eq!(store.offset_count(), 2);
        assert_eq!(store.read_payload_at(0).expect("offset 0"), &[9, 8, 7, 6]);
        assert_eq!(
            store.read_payload_at(512).expect("offset 512"),
            &[9, 8, 7, 6]
        );
    }

    #[test]
    fn swap_store_token_region_and_offset_reads_share_same_artifact() {
        let mut store = SwapStore::new();
        let entry = store.assign_region(7, 777);
        let artifact = store
            .handle_write(7, vec![5, 4, 3, 2])
            .expect("token write");
        let (via_token, token_ref) = store.handle_read(7).expect("token read");
        let (via_offset, offset_ref) = store.handle_read_at(entry.offset).expect("offset read");

        assert_eq!(artifact.digest, token_ref.digest);
        assert_eq!(token_ref.digest, offset_ref.digest);
        assert_eq!(via_token, &[5, 4, 3, 2]);
        assert_eq!(via_offset, &[5, 4, 3, 2]);
    }
}
