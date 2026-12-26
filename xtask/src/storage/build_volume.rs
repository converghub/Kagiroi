//! Per-run block media for a streamed self-build input. The trusted runner only
//! provisions the input; fresh guests own the copy, flush and cold verification.
use crate::util::host_sha256::HostSha256;
use abi::storage::build_volume::{
    BuildVolume, DISK_BYTES, EXTENT_BYTES, HEADER_LBA, INPUT_LBA, OUTPUT_LBA, SECTOR,
};
use anyhow::{Context, Result, ensure};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};

pub(super) fn range_digest(file: &mut File, lba: u64, bytes: u64) -> Result<[u8; 32]> {
    file.seek(SeekFrom::Start(lba * SECTOR as u64))?;
    digest_from_cursor(file, bytes)
}

pub(super) fn digest_from_cursor(file: &mut File, bytes: u64) -> Result<[u8; 32]> {
    let mut reader = file.take(bytes);
    let mut hash = HostSha256::new("BUILD_VOLUME")?;
    let mut buffer = vec![0; 1024 * 1024];
    while reader.limit() > 0 {
        let n = reader.read(&mut buffer)?;
        ensure!(n != 0, "BUILD_VOLUME_RANGE_TRUNCATED");
        hash.update(&buffer[..n])?;
    }
    hash.finalize()
}

/// Reserve the complete disposable medium before admitting a guest writer.
pub(super) fn reserve(file: &File, bytes: u64) -> Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        let mut request = libc::fstore_t {
            fst_flags: libc::F_ALLOCATEALL,
            fst_posmode: libc::F_PEOFPOSMODE,
            fst_offset: 0,
            fst_length: libc::off_t::try_from(bytes)?,
            fst_bytesalloc: 0,
        };
        // SAFETY: this freshly created, empty file is held exclusively and the
        // kernel receives a live fstore_t for the duration of this call.
        let result = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_PREALLOCATE, &mut request) };
        if result == -1 {
            return Err(std::io::Error::last_os_error()).context("reserve self-build disk");
        }
        ensure!(
            request.fst_bytesalloc >= request.fst_length,
            "BUILD_VOLUME_RESERVATION_SHORT"
        );
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (file, bytes);
        anyhow::bail!("BUILD_VOLUME_NATIVE_AARCH64_MAC_REQUIRED")
    }
}

pub(super) fn provision(file: &mut File, name: [u8; 32]) -> Result<BuildVolume> {
    provision_input(file, name, DISK_BYTES, INPUT_LBA, HEADER_LBA)
}

pub(super) fn provision_input(
    file: &mut File,
    name: [u8; 32],
    disk_bytes: u64,
    input_lba: u64,
    header_lba: u64,
) -> Result<BuildVolume> {
    // This is the broker-bound read-only compiler input on this exact flight.
    let path = crate::cmd::build::compat_rootfs_compile_input_path(
        &crate::env::env_utils::workspace_root(),
        std::env::var_os("KAGIROI_BUILD_BROKER_EXTERNAL_COMPILE_INPUT_PATH").as_deref(),
    )?;
    let pinned = std::env::var("KAGIROI_BUILD_BROKER_EXTERNAL_COMPILE_INPUT_SHA256")?;
    let input =
        File::open(&path).with_context(|| format!("open build input {}", path.display()))?;
    let bytes = input.metadata()?.len();
    let expected: [u8; 32] = hex::decode(
        pinned
            .strip_prefix("sha256:")
            .context("BUILD_VOLUME_INPUT_DIGEST")?,
    )?
    .try_into()
    .map_err(|_| anyhow::anyhow!("BUILD_VOLUME_INPUT_DIGEST"))?;
    provision_held_input(
        file, name, disk_bytes, input_lba, header_lba, input, bytes, expected,
    )
}

/// The held stream ends at the last byte of the bound input in either a
/// broker-selected rootfs or an independently verified parent's raw image.
pub(super) fn provision_held_input(
    file: &mut File,
    name: [u8; 32],
    disk_bytes: u64,
    input_lba: u64,
    header_lba: u64,
    mut input: File,
    bytes: u64,
    expected: [u8; 32],
) -> Result<BuildVolume> {
    ensure!(
        file.metadata()?.len() == disk_bytes && (1..=EXTENT_BYTES).contains(&bytes),
        "BUILD_VOLUME_SIZE_INVALID"
    );
    file.seek(SeekFrom::Start(input_lba * SECTOR as u64))?;
    let copied = std::io::copy(&mut (&mut input).take(bytes), file)?;
    ensure!(
        copied == bytes
            && input.read(&mut [0u8; 1])? == 0
            && range_digest(file, input_lba, bytes)? == expected,
        "BUILD_VOLUME_INPUT_CHANGED"
    );
    let volume = BuildVolume {
        name,
        bytes,
        digest: expected,
    };
    file.seek(SeekFrom::Start(header_lba * SECTOR as u64))?;
    file.write_all(&volume.encode())?;
    file.sync_all()?;
    Ok(volume)
}

pub(super) fn check(file: &mut File, volume: BuildVolume) -> Result<()> {
    let mut header = [0; SECTOR];
    file.seek(SeekFrom::Start(HEADER_LBA * SECTOR as u64))?;
    file.read_exact(&mut header)?;
    ensure!(
        BuildVolume::decode(&header, &volume.name) == Some(volume)
            && range_digest(file, INPUT_LBA, volume.bytes)? == volume.digest
            && range_digest(file, OUTPUT_LBA, volume.bytes)? == volume.digest,
        "BUILD_VOLUME_MEDIA_MISMATCH"
    );
    Ok(())
}
