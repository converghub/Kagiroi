//! Use an earlier immutable ELF as a copy-on-write starting point. The hint
//! selects bytes to compare; the complete new output is still hash-verified.
use super::{HostSha256, check_file, clone_or_copy, hash, identity, open, unchanged};
use anyhow::{Result, ensure};
use std::fs::{self, File, OpenOptions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{FileExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

const PAGE: usize = 4096;
const WINDOW: usize = 1 << 20;
// More divergent builds can clone their current compiler output directly.
const MAX_PATCH_BYTES: usize = 2 << 20;

pub(super) fn hint(cache: &Path, target: &Path, input: &File, len: u64) -> Result<Option<PathBuf>> {
    if target.file_name() != Some("kernel.elf".as_ref()) || len < WINDOW as u64 {
        return Ok(None);
    }
    let mut header = [0; 24];
    input.read_exact_at(&mut header, 0)?;
    if header[..4] != *b"\x7fELF" {
        return Ok(None);
    }
    // Section-table offsets and total length can change when a symbol changes
    // length. Group by ELF identification and a fixed interior sample instead.
    let mut sample = [0; PAGE];
    input.read_exact_at(&mut sample, 64 << 10)?;
    let mut family = HostSha256::new("BULK_ELF_BASE")?;
    family.update(&header)?;
    family.update(&sample)?;
    Ok(Some(cache.join(format!(
        ".elf-base-{}",
        hex::encode(family.finalize()?)
    ))))
}

pub(super) fn remember(path: &Path, sha: &str) -> Result<()> {
    if path.try_exists()? {
        return Ok(());
    }
    let parent = path.parent().expect("cache hint has a parent");
    let mut stage = tempfile::NamedTempFile::new_in(parent)?;
    stage.write_all(sha.as_bytes())?;
    stage
        .as_file()
        .set_permissions(fs::Permissions::from_mode(0o400))?;
    stage.as_file().sync_all()?;
    match stage.persist_noclobber(path) {
        Ok(_) => File::open(parent)?.sync_all()?,
        Err(e) if e.error.kind() == ErrorKind::AlreadyExists => {}
        Err(e) => return Err(e.error.into()),
    }
    Ok(())
}

pub(super) fn stage_variant(
    index: &Path,
    input: &File,
    len: u64,
    staged: &Path,
) -> Result<Option<File>> {
    let pointer = match open(index) {
        Ok(f) => f,
        Err(e)
            if e.downcast_ref::<std::io::Error>()
                .is_some_and(|io| io.kind() == ErrorKind::NotFound) =>
        {
            return Ok(None);
        }
        Err(e) => return Err(e),
    };
    let meta = check_file(&pointer, Some(0o400), false)?;
    ensure!(meta.len() == 64, "BULK_ELF_BASE_INDEX_INVALID");
    let mut key = [0; 64];
    pointer.read_exact_at(&mut key, 0)?;
    ensure!(
        key.iter()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(b)),
        "BULK_ELF_BASE_INDEX_INVALID"
    );
    unchanged(&pointer, index, &meta)?;
    let sha = std::str::from_utf8(&key)?;
    let base_path = index.with_file_name(sha);
    let base = open(&base_path)?;
    let meta = check_file(&base, Some(0o400), false)?;
    if meta.len().abs_diff(len) > MAX_PATCH_BYTES as u64 {
        return Ok(None);
    }

    let (mut current, mut prior) = (vec![0; WINDOW], vec![0; WINDOW]);
    let mut changes = Vec::new();
    let mut offset = 0;
    while offset < len {
        let n = (len - offset).min(WINDOW as u64) as usize;
        input.read_exact_at(&mut current[..n], offset)?;
        let overlap = meta.len().saturating_sub(offset).min(n as u64) as usize;
        if overlap > 0 {
            base.read_exact_at(&mut prior[..overlap], offset)?;
        }
        prior[overlap..n].fill(0);
        for (i, (new, old)) in current[..n]
            .chunks(PAGE)
            .zip(prior[..n].chunks(PAGE))
            .enumerate()
        {
            if new != old {
                if changes.len() >= MAX_PATCH_BYTES / PAGE {
                    return Ok(None);
                }
                changes.push((offset + (i * PAGE) as u64, new.to_vec()));
            }
        }
        offset += n as u64;
    }
    ensure!(
        hex::encode(hash(&base, meta.len())?) == sha,
        "BULK_ELF_BASE_DIGEST_MISMATCH"
    );
    let clone = clone_or_copy(&base, libc::AT_FDCWD, staged, meta.len())?;
    unchanged(&base, &base_path, &meta)?;
    clone.set_permissions(fs::Permissions::from_mode(0o600))?;
    let output = OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(staged)?;
    ensure!(
        identity(&clone.metadata()?) == identity(&output.metadata()?),
        "BULK_ELF_STAGE_CHANGED"
    );
    if len != meta.len() {
        output.set_len(len)?;
    }
    for (pos, bytes) in changes {
        output.write_all_at(&bytes, pos)?;
    }
    Ok(Some(output))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stages_exact_variant_and_declines_unrelated_payloads() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let root = dir.path().canonicalize()?;
        let mut contents = vec![b'A'; 4 * WINDOW + 17];
        contents[..4].copy_from_slice(b"\x7fELF");
        let len = contents.len() as u64;
        let input_path = root.join("producer");
        fs::write(&input_path, &contents)?;
        let input = open(&input_path)?;
        let sha = hex::encode(hash(&input, len)?);
        let blob = root.join(&sha);
        fs::write(&blob, &contents)?;
        fs::set_permissions(&blob, fs::Permissions::from_mode(0o400))?;
        let index = hint(&root, Path::new("kernel.elf"), &input, len)?.unwrap();
        remember(&index, &sha)?;
        contents[PAGE + 3] = b'B';
        *contents.last_mut().unwrap() = b'C';
        fs::write(&input_path, &contents)?;
        let output = root.join("staged");
        assert!(stage_variant(&index, &input, len, &output)?.is_some());
        assert_eq!(fs::read(&output)?, contents);
        assert_eq!(hex::encode(hash(&open(&blob)?, len)?), sha);
        for delta in [Some(b'Z'), None] {
            match delta {
                Some(byte) => contents.push(byte),
                None => contents.truncate(contents.len() - PAGE),
            }
            fs::write(&input_path, &contents)?;
            fs::remove_file(&output)?;
            let size = contents.len() as u64;
            assert_eq!(
                hint(&root, Path::new("kernel.elf"), &input, size)?.unwrap(),
                index
            );
            assert!(stage_variant(&index, &input, size, &output)?.is_some());
            assert_eq!(fs::read(&output)?, contents);
        }
        let len = contents.len() as u64;
        contents[PAGE..].fill(b'X');
        fs::write(&input_path, &contents)?;
        let rejected = root.join("not-staged");
        assert!(stage_variant(&index, &input, len, &rejected)?.is_none());
        assert!(!rejected.exists());
        fs::remove_file(&index)?;
        fs::write(&index, [b'/'; 64])?;
        fs::set_permissions(&index, fs::Permissions::from_mode(0o400))?;
        assert!(stage_variant(&index, &input, len, &rejected).is_err());
        assert!(!rejected.exists());
        Ok(())
    }
}
