//! Layout of the run-owned S3 disk. The normal StorageOS snapshot and named-file
//! area stay in the prefix. Only the output range is writable by the build operation.
use sha2::{Digest, Sha256};

pub const SECTOR: usize = 512;
pub const HEADER_LBA: u64 = 8 * 1024 * 1024 / SECTOR as u64;
pub const INPUT_LBA: u64 = HEADER_LBA + 8;
pub const EXTENT_BYTES: u64 = 1024 * 1024 * 1024;
pub const OUTPUT_LBA: u64 = INPUT_LBA + EXTENT_BYTES / SECTOR as u64;
pub const DISK_BYTES: u64 = OUTPUT_LBA * SECTOR as u64 + EXTENT_BYTES;
pub const COPY: u32 = 0x102;
pub const VERIFY: u32 = 0x103;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct BuildVolume {
    pub name: [u8; 32],
    pub bytes: u64,
    pub digest: [u8; 32],
}

impl BuildVolume {
    pub fn encode(self) -> [u8; SECTOR] {
        let mut out = [0u8; SECTOR];
        out[..8].copy_from_slice(b"KGBUILD1");
        out[8..40].copy_from_slice(&self.name);
        out[40..48].copy_from_slice(&self.bytes.to_le_bytes());
        out[48..80].copy_from_slice(&self.digest);
        let sum = Sha256::digest(&out[..80]);
        out[80..112].copy_from_slice(&sum);
        out
    }

    pub fn decode(bytes: &[u8], name: &[u8]) -> Option<Self> {
        if bytes.len() != SECTOR
            || bytes.get(8..40)? != name
            || !name
                .iter()
                .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c))
        {
            return None;
        }
        let volume = Self {
            name: name.try_into().ok()?,
            bytes: u64::from_le_bytes(bytes[40..48].try_into().ok()?),
            digest: bytes[48..80].try_into().ok()?,
        };
        ((1..=EXTENT_BYTES).contains(&volume.bytes) && bytes == volume.encode()).then_some(volume)
    }

    pub fn digest_text(&self) -> [u8; 64] {
        const HEX: &[u8; 16] = b"0123456789abcdef";
        let mut hex = [0; 64];
        for (dst, byte) in hex.chunks_exact_mut(2).zip(self.digest) {
            dst[0] = HEX[usize::from(byte >> 4)];
            dst[1] = HEX[usize::from(byte & 15)];
        }
        hex
    }
}
