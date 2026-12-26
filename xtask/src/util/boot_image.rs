use super::fs_utils::copy_file;
use anyhow::Result;
use std::fs;
use std::path::Path;

/// Replace a published build output only after the complete copy is available.
pub(crate) fn publish_file(src: &Path, dst: &Path) -> Result<()> {
    let before = fs::metadata(src)?;
    publish_file_with(dst, |staged| {
        // std's Apple implementation attempts fclonefileat for a new path.
        // Other filesystems use the same ordinary copy and permission semantics.
        #[cfg(unix)]
        let output = {
            copy_file(src, staged)?;
            fs::File::open(staged)?
        };
        #[cfg(not(unix))]
        let output = copy_to_fresh_file(src, staged, before.permissions())?;
        let after = fs::metadata(src)?;
        anyhow::ensure!(
            output.metadata()?.len() == before.len()
                && before.len() == after.len()
                && before.modified().ok() == after.modified().ok(),
            "build output changed while copying: {}",
            src.display()
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::MetadataExt;
            anyhow::ensure!(
                (
                    before.dev(),
                    before.ino(),
                    before.ctime(),
                    before.ctime_nsec()
                ) == (after.dev(), after.ino(), after.ctime(), after.ctime_nsec()),
                "build output replaced while copying: {}",
                src.display()
            );
        }
        output.sync_all()?;
        Ok(())
    })
}

// Keep a writable handle through sync_all on systems that require one.
#[cfg(any(not(unix), test))]
fn copy_to_fresh_file(src: &Path, dst: &Path, mode: fs::Permissions) -> Result<fs::File> {
    let mut input = fs::File::open(src)?;
    let mut output = fs::File::create_new(dst)?;
    std::io::copy(&mut input, &mut output)?;
    output.set_permissions(mode)?;
    Ok(output)
}

fn publish_file_with(dst: &Path, write: impl FnOnce(&Path) -> Result<()>) -> Result<()> {
    let parent = dst
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    // A reserved file would already exist and disable the clone. A private
    // sibling directory supplies a new path and cleans partial writes on error.
    let directory = tempfile::Builder::new()
        .prefix(".publish-")
        .tempdir_in(parent)?;
    let staged = directory.path().join("output");
    write(&staged)?;
    fs::rename(&staged, dst)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publishing_a_short_or_failed_write_keeps_the_previous_image() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let output = dir.path().join("kernel");
        fs::write(&output, b"old kernel")?;
        let err = publish_file_with(&output, |staged| {
            fs::write(staged, b"partial new")?;
            assert_eq!(fs::read(&output)?, b"old kernel");
            Err(std::io::Error::from(std::io::ErrorKind::StorageFull).into())
        })
        .unwrap_err();
        assert_eq!(
            err.downcast_ref::<std::io::Error>().unwrap().kind(),
            std::io::ErrorKind::StorageFull
        );
        assert_eq!(fs::read(&output)?, b"old kernel");
        assert_eq!(fs::read_dir(dir.path())?.count(), 1);
        assert!(publish_file(&dir.path().join("missing"), &output).is_err());
        assert_eq!(fs::read(&output)?, b"old kernel");
        Ok(())
    }

    #[test]
    fn portable_copy_fallback_handles_a_fresh_file_and_preserves_its_mode() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("source");
        let output = dir.path().join("previous");
        fs::write(&source, b"portable full copy")?;
        fs::write(&output, b"old")?;
        let mode = fs::metadata(&source)?.permissions();
        publish_file_with(&output, |stage| {
            copy_to_fresh_file(&source, stage, mode)?.sync_all()?;
            assert_eq!(fs::read(&output)?, b"old");
            Ok(())
        })?;
        assert_eq!(fs::read(&output)?, b"portable full copy");
        assert_eq!(
            fs::metadata(&output)?.permissions(),
            fs::metadata(&source)?.permissions()
        );
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn a_published_image_has_cargo_bytes_and_mode_but_an_independent_inode() -> Result<()> {
        use std::os::unix::fs::{MetadataExt, PermissionsExt};
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("cargo-elf");
        let output = dir.path().join("kernel");
        let old_alias = dir.path().join("previous-hardlink");
        fs::write(&source, b"ELF source bytes")?;
        fs::set_permissions(&source, fs::Permissions::from_mode(0o750))?;
        fs::write(&output, b"previous")?;
        fs::hard_link(&output, &old_alias)?;
        publish_file(&source, &output)?;
        assert_eq!(fs::read(&output)?, b"ELF source bytes");
        assert_eq!(fs::read(&old_alias)?, b"previous");
        assert_eq!(fs::metadata(&output)?.mode() & 0o777, 0o750);
        assert_ne!(fs::metadata(&output)?.ino(), fs::metadata(&source)?.ino());
        fs::write(&output, b"consumer change")?;
        assert_eq!(fs::read(&source)?, b"ELF source bytes");
        Ok(())
    }
}
