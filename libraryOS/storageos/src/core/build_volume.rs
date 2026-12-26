//! Stream the read-only build input into its paired private extent, or verify
//! that extent after a fresh boot. Workspace memory stays bounded by a transfer.
use super::{block_io::BlockIo, file_store::FileStoreError};
use abi::storage::build_volume::{BuildVolume, HEADER_LBA, INPUT_LBA, OUTPUT_LBA, SECTOR};
use abi::storage::workspace_pages::{PAGE, READ_WINDOW_PAGES};
use ioos::image_digest::Sha256Stream;
use libos_common::Error;

pub(super) fn transfer(
    io: &mut dyn BlockIo,
    name: &[u8],
    expected: &[u8],
    copy: bool,
) -> Result<(), FileStoreError> {
    let header = io
        .read_blocks(HEADER_LBA, 1)
        .map_err(FileStoreError::Device)?;
    let volume = BuildVolume::decode(&header, name).ok_or(FileStoreError::InvalidName)?;
    if expected != volume.digest_text() {
        return Err(FileStoreError::CorruptionDigestMismatch);
    }
    let mut blocks = io
        .max_read_blocks()
        .min((PAGE * READ_WINDOW_PAGES / SECTOR) as u32);
    if copy {
        blocks = blocks.min(io.max_write_blocks());
    }
    if blocks == 0 {
        return Err(FileStoreError::Device(Error::InvalidArgument));
    }
    let window = u64::from(blocks) * SECTOR as u64;
    let source = if copy { INPUT_LBA } else { OUTPUT_LBA };
    let mut hash = Sha256Stream::new();
    let mut remaining = volume.bytes;
    let mut sector = 0;
    while remaining != 0 {
        let len = remaining.min(window) as usize;
        let blocks = len.div_ceil(SECTOR) as u32;
        let data = io
            .read_blocks(source + sector, blocks)
            .map_err(FileStoreError::Device)?;
        if data.len() != blocks as usize * SECTOR {
            return Err(FileStoreError::CorruptionDigestMismatch);
        }
        hash.update(&data[..len]);
        if copy {
            io.write_blocks(OUTPUT_LBA + sector, blocks, &data)
                .map_err(FileStoreError::NotCommitted)?;
        }
        remaining -= len as u64;
        sector += u64::from(blocks);
    }
    if hash.finalize() != volume.digest {
        return Err(FileStoreError::CorruptionDigestMismatch);
    }
    if copy {
        io.flush().map_err(FileStoreError::NotCommitted)?;
    }
    Ok(())
}
