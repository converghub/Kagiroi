//! Content-addressed, immutable local build data. This cache supplies bytes,
//! never build provenance or execution authority. Every producer still reads
//! and hashes its actual current build output before reusing an object.
#[cfg(unix)]
mod unix {
    use crate::util::host_sha256::HostSha256;
    use anyhow::{Context, Result, ensure};
    use std::fs::{self, File, OpenOptions};
    use std::io::Write;
    use std::os::fd::{AsRawFd, FromRawFd, RawFd};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
    use std::path::Path;

    #[cfg(target_os = "macos")]
    mod elf_base;

    const MAX_BYTES: u64 = 1024 * 1024 * 1024;

    fn identity(m: &fs::Metadata) -> (u64, u64, u64, u32, u32, u64, i64, i64, i64, i64) {
        (
            m.dev(),
            m.ino(),
            m.len(),
            m.uid(),
            m.mode(),
            m.nlink(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
        )
    }

    fn open(path: &Path) -> Result<File> {
        Ok(OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
            .open(path)?)
    }

    fn check_file(
        file: &File,
        exact_mode: Option<u32>,
        allow_linked_input: bool,
    ) -> Result<fs::Metadata> {
        let m = file.metadata()?;
        ensure!(
            m.is_file()
                && (m.nlink() == 1 || (allow_linked_input && m.nlink() > 1))
                && m.uid() == unsafe { libc::geteuid() }
                && m.mode() & 0o022 == 0
                && m.len() > 0
                && m.len() <= MAX_BYTES
                && exact_mode.is_none_or(|mode| m.mode() & 0o777 == mode),
            "BULK_INPUT_FILE_SHAPE_INVALID"
        );
        Ok(m)
    }

    fn unchanged(file: &File, path: &Path, before: &fs::Metadata) -> Result<()> {
        ensure!(
            identity(before) == identity(&file.metadata()?)
                && identity(before) == identity(&fs::symlink_metadata(path)?),
            "BULK_INPUT_IDENTITY_CHANGED"
        );
        Ok(())
    }

    fn hash(file: &File, len: u64) -> Result<[u8; 32]> {
        let mut digest = HostSha256::new("BULK_INPUT")?;
        let mut offset = 0;
        let mut buffer = vec![0; 1024 * 1024];
        while offset < len {
            let size = buffer.len().min((len - offset) as usize);
            let read = file.read_at(&mut buffer[..size], offset)?;
            ensure!(read != 0, "BULK_INPUT_SHORT_READ");
            digest.update(&buffer[..read])?;
            offset += read as u64;
        }
        digest.finalize()
    }

    /// Bind a partial read to the entire, unchanged build output without
    /// materializing it. The reader and the streaming hash use the same inode.
    pub(crate) fn inspect<T>(
        source: &Path,
        read: impl FnOnce(&File) -> Result<T>,
    ) -> Result<(T, [u8; 32])> {
        let file = open(source)?;
        let before = check_file(&file, None, false)?;
        let value = read(&file)?;
        let digest = hash(&file, before.len())?;
        unchanged(&file, source, &before)?;
        Ok((value, digest))
    }

    fn private_cache(root: &Path) -> Result<()> {
        ensure!(root.is_absolute(), "BULK_CACHE_ABSOLUTE_ROOT_REQUIRED");
        let parent = root.parent().context("BULK_CACHE_PARENT_MISSING")?;
        ensure!(
            fs::canonicalize(parent)? == parent,
            "BULK_CACHE_PARENT_ALIAS"
        );
        match fs::DirBuilder::new().mode(0o700).create(root) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        let m = fs::symlink_metadata(root)?;
        ensure!(
            m.is_dir()
                && !m.file_type().is_symlink()
                && m.uid() == unsafe { libc::geteuid() }
                && m.mode() & 0o777 == 0o700
                && fs::canonicalize(root)? == root,
            "BULK_CACHE_ROOT_INVALID"
        );
        Ok(())
    }

    pub(crate) fn cache_root(checkout: &Path) -> Result<std::path::PathBuf> {
        let out = checkout.join("out");
        ensure!(
            fs::canonicalize(&out)? == out,
            "FIXED_INPUT_OUTPUT_ROOT_ALIAS"
        );
        let parent = out.join("cache");
        match fs::DirBuilder::new().mode(0o700).create(&parent) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e.into()),
        }
        Ok(parent.join("fixed-vm-bulk-v1"))
    }

    fn open_at(parent: RawFd, name: &std::ffi::CStr, flags: i32) -> Result<File> {
        let fd = unsafe {
            libc::openat(
                parent,
                name.as_ptr(),
                flags | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error().into());
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    /// Create a different inode with COW sharing when supported. No hardlink or
    /// overwrite is used for consumer files. Unsupported filesystem cloning
    /// uses the same exclusive, checked byte-copy contract, not another
    /// execution class or weaker artifact validation.
    fn clone_or_copy(source: &File, parent: RawFd, target: &Path, len: u64) -> Result<File> {
        let path = std::ffi::CString::new(target.as_os_str().as_bytes())?;
        #[cfg(target_os = "macos")]
        {
            if unsafe { libc::fclonefileat(source.as_raw_fd(), parent, path.as_ptr(), 0) } == 0 {
                return open_at(parent, &path, libc::O_RDONLY);
            }
            let error = std::io::Error::last_os_error();
            ensure!(
                matches!(
                    error.raw_os_error(),
                    Some(libc::EXDEV | libc::ENOTSUP | libc::ENOSYS)
                ),
                "BULK_INPUT_CLONE_FAILED: {error}"
            );
        }
        let mut output = open_at(parent, &path, libc::O_RDWR | libc::O_CREAT | libc::O_EXCL)?;
        let mut offset = 0;
        let mut buffer = vec![0; 1024 * 1024];
        while offset < len {
            let size = buffer.len().min((len - offset) as usize);
            let read = source.read_at(&mut buffer[..size], offset)?;
            ensure!(read != 0, "BULK_INPUT_COPY_SHORT_READ");
            output.write_all(&buffer[..read])?;
            offset += read as u64;
        }
        Ok(output)
    }

    pub(crate) fn copy(
        source: &Path,
        target: &Path,
        cache: &Path,
        executable: bool,
    ) -> Result<serde_json::Value> {
        let input = open(source)?;
        let before = check_file(&input, None, false)?;
        materialize(
            &input,
            source,
            &before,
            libc::AT_FDCWD,
            target,
            cache,
            executable,
        )
        .map(|(manifest, _)| manifest)
    }

    /// Reuse the caller's pinned source, and return the verified destination
    /// descriptor so the caller can publish it without reopening by name.
    pub(crate) fn copy_pinned_executable(
        input: &File,
        source: &Path,
        target: &Path,
        cache: &Path,
        len: u64,
        sha256: &str,
    ) -> Result<File> {
        let before = check_file(input, None, false)?;
        ensure!(before.len() == len, "BULK_INPUT_EXECUTABLE_LENGTH_CHANGED");
        let (manifest, output) =
            materialize(input, source, &before, libc::AT_FDCWD, target, cache, true)?;
        ensure!(
            manifest["sha256"] == sha256,
            "BULK_INPUT_EXECUTABLE_DIGEST_CHANGED"
        );
        Ok(output)
    }

    /// The build producer already holds the source and destination directory.
    /// Cargo may hard-link its own ELF. The cache and consumer still require
    /// separate single-link inodes and the same verified content.
    pub(crate) fn copy_build_output(
        input: &File,
        source: &Path,
        directory: &File,
        name: &Path,
        cache: &Path,
    ) -> Result<()> {
        ensure!(
            name.file_name() == Some(name.as_os_str()),
            "BULK_INPUT_TARGET_LEAF"
        );
        let before = check_file(input, None, true)?;
        materialize(
            input,
            source,
            &before,
            directory.as_raw_fd(),
            name,
            cache,
            false,
        )?;
        Ok(())
    }

    fn materialize(
        input: &File,
        source: &Path,
        before: &fs::Metadata,
        target_parent: RawFd,
        target: &Path,
        cache: &Path,
        executable: bool,
    ) -> Result<(serde_json::Value, File)> {
        let digest = hash(input, before.len())?;
        unchanged(input, source, before)?;
        private_cache(cache)?;
        let name = hex::encode(digest);
        let blob = cache.join(&name);
        #[cfg(target_os = "macos")]
        let hint = elf_base::hint(cache, target, input, before.len())?;
        if !blob.try_exists()? {
            let stage = tempfile::tempdir_in(cache)?;
            let staged = stage.path().join("data");
            #[cfg(target_os = "macos")]
            let variant = match &hint {
                Some(index) => elf_base::stage_variant(index, input, before.len(), &staged)?,
                None => None,
            };
            #[cfg(not(target_os = "macos"))]
            let variant = None;
            let output = match variant {
                Some(file) => file,
                None => clone_or_copy(input, libc::AT_FDCWD, &staged, before.len())?,
            };
            unchanged(input, source, before)?;
            ensure!(
                hash(&output, before.len())? == digest,
                "BULK_INPUT_STAGE_DIGEST_CHANGED"
            );
            output.set_permissions(fs::Permissions::from_mode(0o400))?;
            output.sync_all()?;
            let owned = tempfile::TempPath::try_from_path(&staged)?;
            match owned.persist_noclobber(&blob) {
                Ok(()) => {}
                Err(error) if error.error.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error.error.into()),
            }
            File::open(cache)?.sync_all()?;
        }
        let cached = open(&blob)?;
        let cached_before = check_file(&cached, Some(0o400), false)?;
        ensure!(
            cached_before.len() == before.len() && hash(&cached, before.len())? == digest,
            "BULK_INPUT_CACHE_DIGEST_MISMATCH"
        );
        unchanged(&cached, &blob, &cached_before)?;
        #[cfg(target_os = "macos")]
        if let Some(index) = &hint {
            elf_base::remember(index, &name)?;
        }
        let output = clone_or_copy(&cached, target_parent, target, before.len())?;
        // A cache object may predate this build even when the bytes match.
        // Keep the source time on the run's copy for ordered ELF/raw checks.
        output.set_modified(before.modified()?)?;
        output.set_permissions(fs::Permissions::from_mode(if executable {
            0o500
        } else {
            0o400
        }))?;
        output.sync_all()?;
        let after = check_file(&output, Some(if executable { 0o500 } else { 0o400 }), false)?;
        ensure!(
            after.len() == before.len()
                && (after.dev(), after.ino()) != (cached_before.dev(), cached_before.ino()),
            "BULK_INPUT_CONSUMER_ALIAS_OR_SIZE"
        );
        ensure!(
            hash(&output, after.len())? == digest,
            "BULK_INPUT_OUTPUT_DIGEST_MISMATCH"
        );
        let target_name = std::ffi::CString::new(target.as_os_str().as_bytes())?;
        ensure!(
            identity(&after)
                == identity(&open_at(target_parent, &target_name, libc::O_RDONLY)?.metadata()?),
            "BULK_INPUT_TARGET_CHANGED"
        );
        unchanged(&cached, &blob, &cached_before)?;
        unchanged(input, source, before)?;
        Ok((
            serde_json::json!({"path":target.file_name().context("BULK_INPUT_TARGET_LEAF")?.to_str().context("BULK_INPUT_TARGET_UTF8")?,
            "sha256":format!("sha256:{name}"),"bytes":before.len()}),
            output,
        ))
    }

    #[cfg(test)]
    mod tests {
        use super::*;
        use sha2::{Digest, Sha256};

        #[test]
        fn inspection_binds_unread_bytes_and_refuses_a_replaced_path() {
            let dir = tempfile::tempdir().unwrap();
            let source = dir.path().join("output");
            fs::write(&source, b"data and debug info").unwrap();
            let (first, digest) = inspect(&source, |file| {
                let mut byte = [0];
                file.read_exact_at(&mut byte, 0)?;
                Ok(byte[0])
            })
            .unwrap();
            assert_eq!(first, b'd');
            assert_eq!(
                digest,
                <[u8; 32]>::from(Sha256::digest(b"data and debug info"))
            );
            let replacement = dir.path().join("replacement");
            fs::write(&replacement, b"data and debug info").unwrap();
            assert!(
                inspect(&source, |_| {
                    fs::rename(&replacement, &source)?;
                    Ok(())
                })
                .is_err()
            );
        }

        #[test]
        fn same_content_reuses_one_object_but_consumers_never_alias_writes_or_modes() {
            let dir = tempfile::tempdir().unwrap();
            let dir = fs::canonicalize(dir.path()).unwrap();
            let source = dir.join("source");
            let first = dir.join("first");
            let second = dir.join("second");
            let cache = dir.join("cache");
            let data = vec![0x5a; 128 * 1024];
            fs::write(&source, &data).unwrap();
            let one = copy(&source, &first, &cache, false).unwrap();
            // Even if the compiler rewrites identical bytes, the immutable
            // object remains the stable COW origin for the next generation.
            fs::write(&source, &data).unwrap();
            let two = copy(&source, &second, &cache, true).unwrap();
            assert_eq!(one["sha256"], two["sha256"]);
            assert_eq!(
                one["sha256"],
                format!("sha256:{}", hex::encode(Sha256::digest(&data)))
            );
            assert_eq!(fs::read_dir(&cache).unwrap().count(), 1);
            assert_ne!(
                fs::metadata(&first).unwrap().ino(),
                fs::metadata(&second).unwrap().ino()
            );
            fs::set_permissions(&first, fs::Permissions::from_mode(0o600)).unwrap();
            fs::write(&first, b"changed").unwrap();
            assert_eq!(fs::read(&second).unwrap(), data);
            assert_eq!(fs::metadata(&second).unwrap().mode() & 0o777, 0o500);
            assert_eq!(fs::metadata(&second).unwrap().nlink(), 1);
        }

        #[test]
        fn refuses_symlinks_links_existing_targets_and_corrupt_cache_without_overwrite() {
            let dir = tempfile::tempdir().unwrap();
            let dir = fs::canonicalize(dir.path()).unwrap();
            let source = dir.join("source");
            let target = dir.join("target");
            let cache = dir.join("cache");
            fs::write(&source, b"payload").unwrap();
            let alias = dir.join("alias");
            std::os::unix::fs::symlink(&source, &alias).unwrap();
            assert!(copy(&alias, &target, &cache, false).is_err());
            fs::remove_file(&alias).unwrap();
            fs::hard_link(&source, &alias).unwrap();
            assert!(copy(&source, &target, &cache, false).is_err());
            fs::remove_file(&alias).unwrap();
            copy(&source, &target, &cache, false).unwrap();
            assert!(copy(&source, &target, &cache, false).is_err());
            assert_eq!(fs::read(&target).unwrap(), b"payload");
            let blob = fs::read_dir(&cache)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path();
            fs::set_permissions(&blob, fs::Permissions::from_mode(0o600)).unwrap();
            fs::write(&blob, b"corrupt").unwrap();
            fs::set_permissions(&blob, fs::Permissions::from_mode(0o400)).unwrap();
            assert!(copy(&source, &dir.join("other"), &cache, false).is_err());
            assert_eq!(fs::read(&blob).unwrap(), b"corrupt");
            assert!(!dir.join("other").exists());
        }
    }
}

#[cfg(unix)]
pub(crate) use unix::{cache_root, copy, copy_build_output, copy_pinned_executable, inspect};

#[cfg(not(unix))]
pub(crate) fn inspect<T>(
    _: &std::path::Path,
    _: impl FnOnce(&std::fs::File) -> anyhow::Result<T>,
) -> anyhow::Result<(T, [u8; 32])> {
    anyhow::bail!("BULK_INPUT_FILE_IDENTITY_UNSUPPORTED")
}
