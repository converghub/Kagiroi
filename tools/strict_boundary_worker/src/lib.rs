//! Bounded source materialization shared by the fixed VM worker and native
//! negative corpus. Nothing here admits an execution or produces acceptance.
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Component, Path, PathBuf};

pub const ARCHIVE_LIMIT: u64 = 1 << 30;
const FILE_LIMIT: u64 = 256 << 20;
const ENTRY_LIMIT: usize = 20000;

pub fn digest(bytes: &[u8]) -> String {
    format!("sha256:{:x}", Sha256::digest(bytes))
}

pub fn file_digest(path: &Path, limit: u64) -> Result<String> {
    let metadata = fs::symlink_metadata(path)?;
    ensure!(
        metadata.is_file() && !metadata.file_type().is_symlink() && metadata.len() <= limit,
        "invalid bounded input file"
    );
    let mut input = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
        .open(path)?;
    let identity = |m: &fs::Metadata| {
        (
            m.dev(),
            m.ino(),
            m.len(),
            m.mode(),
            m.mtime(),
            m.mtime_nsec(),
            m.ctime(),
            m.ctime_nsec(),
        )
    };
    ensure!(
        identity(&input.metadata()?) == identity(&metadata),
        "input changed during open"
    );
    let mut hash = Sha256::new();
    let mut buf = [0u8; 65536];
    let mut total = 0u64;
    loop {
        let count = input.read(&mut buf)?;
        if count == 0 {
            break;
        }
        total = total
            .checked_add(count as u64)
            .context("input size overflow")?;
        ensure!(total <= limit, "input exceeds limit");
        hash.update(&buf[..count]);
    }
    ensure!(
        total == metadata.len()
            && identity(&input.metadata()?) == identity(&metadata)
            && identity(&fs::symlink_metadata(path)?) == identity(&metadata),
        "input changed during read"
    );
    Ok(format!("sha256:{:x}", hash.finalize()))
}

pub fn fixed_request_digest(args: &[String]) -> Result<&str> {
    ensure!(
        args.len() == 4 && args[..3] == ["check", "boundary-policy", "--request-sha256"],
        "expected fixed boundary-policy command and request digest"
    );
    ensure!(
        args[3]
            .strip_prefix("sha256:")
            .is_some_and(|v| v.len() == 64
                && v.bytes()
                    .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))),
        "request digest is not canonical"
    );
    Ok(&args[3])
}

fn relative_path(path: &Path) -> Result<PathBuf> {
    let mut out = PathBuf::new();
    for part in path.components() {
        match part {
            Component::Normal(name) => out.push(name),
            Component::CurDir => {}
            _ => anyhow::bail!("source archive path escapes its private stage"),
        }
    }
    ensure!(out.as_os_str().len() <= 4096, "source path too long");
    Ok(out)
}

/// The directory created for this extraction, also revalidated by checker reads.
#[derive(Clone)]
pub struct StagedRoot {
    path: PathBuf,
    identity: (u64, u64),
}

impl StagedRoot {
    pub fn checked_path(&self) -> Result<&Path> {
        let metadata = fs::symlink_metadata(&self.path)?;
        ensure!(
            metadata.is_dir() && (metadata.dev(), metadata.ino()) == self.identity,
            "private source root was replaced"
        );
        Ok(&self.path)
    }
}

pub struct SourceStage {
    binding: StagedRoot,
    files: Vec<(PathBuf, String)>,
    active: bool,
}

impl SourceStage {
    pub fn extract(root: &Path, archive: &Path) -> Result<Self> {
        ensure!(
            root.is_absolute()
                && root.components().count() >= 3
                && !root
                    .components()
                    .any(|c| matches!(c, Component::ParentDir | Component::CurDir))
                && !root.exists(),
            "private source destination is invalid or already exists"
        );
        fs::create_dir_all(root.parent().context("source root has no parent")?)?;
        fs::create_dir(root)?;
        let metadata = fs::symlink_metadata(root)?;
        let mut stage = Self {
            binding: StagedRoot {
                path: root.into(),
                identity: (metadata.dev(), metadata.ino()),
            },
            files: Vec::new(),
            active: true,
        };
        let mut names = BTreeSet::new();
        let mut bytes = 0u64;
        let mut reader = tar::Archive::new(File::open(archive)?);
        for (ordinal, entry) in reader.entries()?.enumerate() {
            ensure!(ordinal < ENTRY_LIMIT, "source archive has too many entries");
            let mut entry = entry?;
            let path = relative_path(&entry.path()?)?;
            if path.as_os_str().is_empty() {
                ensure!(
                    entry.header().entry_type().is_dir(),
                    "empty non-directory archive name"
                );
                continue;
            }
            ensure!(
                names.len() < ENTRY_LIMIT && names.insert(path.clone()),
                "duplicate or excessive source archive entry"
            );
            let target = root.join(&path);
            let kind = entry.header().entry_type();
            if kind.is_dir() {
                fs::create_dir_all(&target)?;
                continue;
            }
            ensure!(kind.is_file(), "source archive links/devices are forbidden");
            // append_dir_all preserves the regular-file type bits from stat.
            // They are not permissions; require consistency with the tar type,
            // still rejecting set-id/sticky bits and every other file kind.
            let archived_mode = entry.header().mode()?;
            ensure!(
                matches!(archived_mode & !0o777, 0 | 0o100000),
                "source archive special permission or inconsistent type bits forbidden"
            );
            let size = entry.header().size()?;
            bytes = bytes.checked_add(size).context("archive size overflow")?;
            ensure!(
                size <= FILE_LIMIT && bytes <= ARCHIVE_LIMIT,
                "source archive exceeds extraction bounds"
            );
            fs::create_dir_all(target.parent().context("file parent missing")?)?;
            let mut output = OpenOptions::new()
                .write(true)
                .create_new(true)
                .open(&target)?;
            let copied = std::io::copy(&mut entry, &mut output)?;
            ensure!(copied == size, "truncated source entry");
            output.sync_all()?;
            drop(output);
            #[cfg(unix)]
            {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&target, fs::Permissions::from_mode(archived_mode & 0o777))?;
            }
            stage.files.push((path, file_digest(&target, FILE_LIMIT)?));
        }
        ensure!(!stage.files.is_empty(), "empty source archive");
        stage.files.sort_by(|a, b| a.0.cmp(&b.0));
        Ok(stage)
    }

    pub fn root(&self) -> &Path {
        &self.binding.path
    }

    pub fn binding(&self) -> StagedRoot {
        self.binding.clone()
    }
    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    pub fn verify(&self) -> Result<String> {
        self.binding.checked_path()?;
        let expected: BTreeSet<_> = self.files.iter().map(|(p, _)| p.clone()).collect();
        let mut actual = BTreeSet::new();
        let mut pending = vec![self.root().to_owned()];
        let mut visited = 0usize;
        while let Some(dir) = pending.pop() {
            for entry in fs::read_dir(dir)? {
                visited += 1;
                ensure!(visited <= ENTRY_LIMIT, "source tree grew beyond its bound");
                let entry = entry?;
                let path = entry.path();
                let kind = entry.file_type()?;
                ensure!(!kind.is_symlink(), "source tree acquired a symlink");
                if kind.is_dir() {
                    pending.push(path);
                } else {
                    ensure!(kind.is_file(), "source tree acquired a special file");
                    actual.insert(path.strip_prefix(self.root())?.to_path_buf());
                }
            }
        }
        ensure!(
            actual == expected,
            "source file set changed while checking boundary policy"
        );
        let mut hash = Sha256::new();
        for (path, expected) in &self.files {
            ensure!(
                file_digest(&self.root().join(path), FILE_LIMIT)? == *expected,
                "source file changed while checking boundary policy"
            );
            hash.update(path.as_os_str().as_encoded_bytes());
            hash.update([0]);
            hash.update(expected.as_bytes());
            hash.update([0]);
        }
        Ok(format!("sha256:{:x}", hash.finalize()))
    }

    pub fn remove(mut self) -> Result<()> {
        self.binding.checked_path()?;
        fs::remove_dir_all(self.root())?;
        self.active = false;
        Ok(())
    }
}

impl Drop for SourceStage {
    fn drop(&mut self) {
        if self.active && self.binding.checked_path().is_ok() {
            let _ = fs::remove_dir_all(self.root());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn archive(path: &Path, kind: tar::EntryType) {
        archive_with_mode(path, kind, 0o644);
    }

    fn archive_with_mode(path: &Path, kind: tar::EntryType, mode: u32) {
        let mut builder = tar::Builder::new(File::create(path).unwrap());
        let mut header = tar::Header::new_gnu();
        header.set_size(if kind.is_file() { 3 } else { 0 });
        header.set_mode(mode);
        header.set_entry_type(kind);
        if kind.is_symlink() {
            header.set_link_name("../outside").unwrap();
        }
        header.set_cksum();
        builder
            .append_data(
                &mut header,
                "source.txt",
                if kind.is_file() {
                    &b"abc"[..]
                } else {
                    &b""[..]
                },
            )
            .unwrap();
        builder.finish().unwrap();
    }

    #[test]
    fn source_copy_detects_mutation_and_removes_only_its_new_stage() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("source.tar");
        archive(&input, tar::EntryType::Regular);
        let root = dir.path().join("private");
        let stage = SourceStage::extract(&root, &input).unwrap();
        assert_eq!(stage.file_count(), 1);
        assert!(stage.verify().is_ok());
        assert!(SourceStage::extract(&root, &input).is_err());
        fs::write(root.join("extra.rs"), b"unexpected").unwrap();
        assert!(stage.verify().is_err());
        fs::remove_file(root.join("extra.rs")).unwrap();
        fs::write(root.join("source.txt"), b"bad").unwrap();
        assert!(stage.verify().is_err());
        stage.remove().unwrap();
        assert!(!root.exists());
        assert!(input.exists());
    }

    #[test]
    fn archive_paths_and_symlinks_cannot_escape() {
        for path in ["../escape", "/etc/passwd", "a/../../escape"] {
            assert!(relative_path(Path::new(path)).is_err());
        }
        assert_eq!(
            relative_path(Path::new("./kernel/src/main.rs")).unwrap(),
            Path::new("kernel/src/main.rs")
        );
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("source.tar");
        archive(&input, tar::EntryType::Symlink);
        assert!(SourceStage::extract(&dir.path().join("private"), &input).is_err());
        assert!(!dir.path().join("private").exists());
    }

    #[test]
    fn source_archive_rejects_privileged_and_mismatched_file_modes() {
        let dir = tempfile::tempdir().unwrap();
        let input = dir.path().join("source.tar");
        let root = dir.path().join("private");
        for mode in [
            0o4755, 0o2755, 0o1755, 0o104755, 0o102755, 0o101755, 0o40755, 0o120644, 0o200644,
        ] {
            archive_with_mode(&input, tar::EntryType::Regular, mode);
            assert!(
                SourceStage::extract(&root, &input).is_err(),
                "mode {mode:o}"
            );
            assert!(!root.exists());
        }
    }
}
