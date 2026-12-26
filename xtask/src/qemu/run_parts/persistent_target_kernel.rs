//! Exact Kernel inputs for the host-owned persistent Autogenesis QEMU target.
//!
//! This reuses the strict direct-QEMU artifact checks (Kernel ELF, UEFI copy and
//! raw projection) and the shared ELF projection of the initial-export anchor.
//! The persistent target owner compares the raw image with its own paused RAM
//! backend before `cont`. Nothing here grants a load witness to another runner
//! or makes any result acceptance evidence.
use anyhow::{Context, Result, bail, ensure};
use kagiroi_artifact_stream_host::initial_export_authority::InitialExportAuthorityElfV1;
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::os::unix::fs::FileExt as _;
use std::path::{Path, PathBuf};

/// QEMU `virt` loads the raw image at RAM base + 0x80000, as in the strict runner.
pub(crate) const PERSISTENT_TARGET_RAW_KERNEL_LOAD_ADDRESS: u64 =
    super::STRICT_NO_BUILD_AARCH64_RAW_LOAD_ADDRESS;
const GUEST_RAM_BASE: u64 = kagiroi_artifact_stream_host::QEMU_AARCH64_GUEST_RAM_BASE;
const COMPARE_CHUNK_BYTES: usize = 8 * 1024 * 1024;

pub(crate) struct PersistentTargetExactKernelV1 {
    raw_kernel_image: PathBuf,
    raw_kernel_file: File,
    raw_kernel_len: u64,
    raw_kernel_sha256: [u8; 32],
    kernel_elf_sha256: [u8; 32],
    artifact_binding_digest: String,
    initial_export_authority: Option<InitialExportAuthorityElfV1>,
}

impl PersistentTargetExactKernelV1 {
    pub(crate) fn raw_kernel_image(&self) -> &Path {
        &self.raw_kernel_image
    }
    pub(crate) fn raw_kernel_sha256(&self) -> [u8; 32] {
        self.raw_kernel_sha256
    }
    pub(crate) fn kernel_elf_sha256(&self) -> [u8; 32] {
        self.kernel_elf_sha256
    }
    pub(crate) fn artifact_binding_digest(&self) -> &str {
        &self.artifact_binding_digest
    }
    pub(crate) fn take_initial_export_authority(&mut self) -> Option<InitialExportAuthorityElfV1> {
        self.initial_export_authority.take()
    }

    /// Stream the verified raw image against the paused guest RAM backend. The
    /// raw bytes are re-hashed in the same pass, so equality binds the RAM
    /// contents to the strict-checked digest rather than to a later file state.
    pub(crate) fn verify_paused_ram_load(&mut self, backend: &File) -> Result<u64> {
        verify_raw_image_in_ram_backend(
            &mut self.raw_kernel_file,
            self.raw_kernel_len,
            self.raw_kernel_sha256,
            backend,
            PERSISTENT_TARGET_RAW_KERNEL_LOAD_ADDRESS,
        )
    }
}

/// Read the current debug aarch64 Kernel artifacts once, through the same
/// projection and authority checks as the strict runner.
pub(crate) fn persistent_target_exact_kernel_v1() -> Result<PersistentTargetExactKernelV1> {
    let arch = crate::env::arch::TargetArch::Aarch64;
    let snapshot = super::capture_strict_no_build_aarch64_artifacts(arch, false)?;
    let validated = super::validate_strict_no_build_aarch64_artifacts(&snapshot, arch, false)?;
    let raw = &validated.snapshot.raw_kernel_image;
    ensure!(
        raw.len > 0 && raw.len <= super::STRICT_NO_BUILD_AARCH64_MAX_RAW_BYTES,
        "PERSISTENT_TARGET_RAW_KERNEL_SIZE_INVALID"
    );
    let kernel_elf_sha256 = validated.snapshot.kernel_elf.sha256;
    if let Some(authority) = validated.initial_export_authority.as_ref() {
        authority.validate_loaded_binding(
            kernel_elf_sha256,
            PERSISTENT_TARGET_RAW_KERNEL_LOAD_ADDRESS,
        )?;
    }
    Ok(PersistentTargetExactKernelV1 {
        raw_kernel_image: raw.path.clone(),
        raw_kernel_len: raw.len,
        raw_kernel_sha256: raw.sha256,
        kernel_elf_sha256,
        artifact_binding_digest: validated.snapshot.binding_digest_v1(),
        raw_kernel_file: validated.raw_kernel_file,
        initial_export_authority: validated.initial_export_authority,
    })
}

fn verify_raw_image_in_ram_backend(
    raw: &mut File,
    raw_len: u64,
    raw_sha256: [u8; 32],
    backend: &File,
    load_address: u64,
) -> Result<u64> {
    let offset = load_address
        .checked_sub(GUEST_RAM_BASE)
        .context("PERSISTENT_TARGET_RAW_KERNEL_LOAD_ADDRESS_BELOW_RAM")?;
    let end = offset
        .checked_add(raw_len)
        .context("PERSISTENT_TARGET_RAW_KERNEL_RAM_RANGE_OVERFLOW")?;
    ensure!(
        raw_len > 0 && end <= backend.metadata()?.len(),
        "PERSISTENT_TARGET_RAW_KERNEL_RAM_RANGE_INVALID"
    );
    raw.seek(SeekFrom::Start(0))?;
    let mut digest = Sha256::new();
    let mut expected = vec![0u8; COMPARE_CHUNK_BYTES];
    let mut loaded = vec![0u8; COMPARE_CHUNK_BYTES];
    let mut compared = 0u64;
    while compared < raw_len {
        let want = usize::try_from((raw_len - compared).min(COMPARE_CHUNK_BYTES as u64))?;
        raw.read_exact(&mut expected[..want])
            .context("PERSISTENT_TARGET_RAW_KERNEL_CHANGED_DURING_COMPARE")?;
        backend
            .read_exact_at(&mut loaded[..want], offset + compared)
            .context("PERSISTENT_TARGET_RAW_KERNEL_RAM_READ_FAILED")?;
        if expected[..want] != loaded[..want] {
            bail!("PERSISTENT_TARGET_RAW_KERNEL_RAM_MISMATCH: offset={compared}");
        }
        digest.update(&expected[..want]);
        compared += want as u64;
    }
    let mut trailing = [0u8; 1];
    ensure!(
        raw.read(&mut trailing)? == 0 && <[u8; 32]>::from(digest.finalize()) == raw_sha256,
        "PERSISTENT_TARGET_RAW_KERNEL_CHANGED_DURING_COMPARE"
    );
    Ok(compared)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    fn files(raw: &[u8], ram: &[u8]) -> (tempfile::TempDir, File, File) {
        let dir = tempfile::tempdir().unwrap();
        let raw_path = dir.path().join("raw");
        let ram_path = dir.path().join("ram");
        File::create(&raw_path).unwrap().write_all(raw).unwrap();
        File::create(&ram_path).unwrap().write_all(ram).unwrap();
        let raw = File::open(raw_path).unwrap();
        let ram = File::open(ram_path).unwrap();
        (dir, raw, ram)
    }

    #[test]
    fn paused_ram_load_requires_exact_bytes_at_load_offset_and_digest() {
        let image = b"kernel-image-bytes".to_vec();
        let sha: [u8; 32] = Sha256::digest(&image).into();
        let load = GUEST_RAM_BASE + 16;
        let mut ram = vec![0u8; 64];
        ram[16..16 + image.len()].copy_from_slice(&image);
        let (_dir, mut raw, backend) = files(&image, &ram);
        assert_eq!(
            verify_raw_image_in_ram_backend(&mut raw, image.len() as u64, sha, &backend, load)
                .unwrap(),
            image.len() as u64
        );

        // One flipped guest RAM byte is a mismatch, not a partial load.
        let mut changed = ram.clone();
        changed[20] ^= 1;
        let (_dir, mut raw, backend) = files(&image, &changed);
        assert!(
            verify_raw_image_in_ram_backend(&mut raw, image.len() as u64, sha, &backend, load)
                .is_err()
        );

        // The same RAM bound to a different expected digest is rejected.
        let (_dir, mut raw, backend) = files(&image, &ram);
        assert!(
            verify_raw_image_in_ram_backend(&mut raw, image.len() as u64, [0; 32], &backend, load)
                .is_err()
        );

        // A RAM backend shorter than the load range and a load below RAM base fail closed.
        let (_dir, mut raw, backend) = files(&image, &ram[..20]);
        assert!(
            verify_raw_image_in_ram_backend(&mut raw, image.len() as u64, sha, &backend, load)
                .is_err()
        );
        let (_dir, mut raw, backend) = files(&image, &ram);
        assert!(
            verify_raw_image_in_ram_backend(&mut raw, image.len() as u64, sha, &backend, 0)
                .is_err()
        );

        // A raw file that grew after the strict snapshot is rejected.
        let mut grown = image.clone();
        grown.push(0);
        let (_dir, mut raw, backend) = files(&grown, &ram);
        assert!(
            verify_raw_image_in_ram_backend(&mut raw, image.len() as u64, sha, &backend, load)
                .is_err()
        );
    }
}
