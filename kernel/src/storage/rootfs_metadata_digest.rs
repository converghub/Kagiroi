//! Digest of the snapshot selected by a native boot read.
use super::boot_files::FsNodeData;

pub(super) fn metadata_bytes(data: &FsNodeData) -> (usize, [u8; 32]) {
    let digest = match data {
        FsNodeData::InitramfsRange { content_digest, .. } => **content_digest,
        other => crate::cap::sha256_accel::digest(other.as_slice()),
    };
    (data.len(), digest)
}
