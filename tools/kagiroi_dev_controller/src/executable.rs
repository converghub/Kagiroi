//! An opened native executable bound to its bytes and filesystem identity.
use anyhow::{Context, Result, ensure};
use sha2::{Digest, Sha256};
use std::fs::{self, File, OpenOptions};
use std::io::Read;
use std::os::{
    fd::AsRawFd,
    unix::fs::{MetadataExt, OpenOptionsExt},
};
use std::path::{Path, PathBuf};
#[derive(Clone, Debug, PartialEq, Eq)]
struct Identity {
    device: u64,
    inode: u64,
    size: u64,
    mtime: i64,
    mtime_ns: i64,
    ctime: i64,
    ctime_ns: i64,
    mode: u32,
}
impl Identity {
    fn read(meta: &fs::Metadata) -> Result<Self> {
        ensure!(
            meta.file_type().is_file()
                && meta.nlink() == 1
                && meta.mode() & 0o111 != 0
                && meta.len() <= 512 << 20,
            "CONTROLLER_EXECUTABLE_REGULAR_SINGLE_LINK_REQUIRED"
        );
        Ok(Self {
            device: meta.dev(),
            inode: meta.ino(),
            size: meta.len(),
            mtime: meta.mtime(),
            mtime_ns: meta.mtime_nsec(),
            ctime: meta.ctime(),
            ctime_ns: meta.ctime_nsec(),
            mode: meta.mode(),
        })
    }
}
/// This handle is a byte/identity observation, not execution authority. A
/// caller must first validate its finite tool-kind producer/materialization.
pub struct BoundExecutable {
    file: File,
    path: PathBuf,
    identity: Identity,
    digest: String,
}
impl BoundExecutable {
    pub fn open(path: &Path, expected_digest: &str) -> Result<Self> {
        ensure!(
            path.is_absolute()
                && !path.components().any(|c| matches!(
                    c,
                    std::path::Component::CurDir | std::path::Component::ParentDir
                )),
            "CONTROLLER_EXECUTABLE_PATH_INVALID"
        );
        let expected = Identity::read(&fs::symlink_metadata(path).context("inspect executable")?)?;
        let mut file = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
            .open(path)?;
        ensure!(
            Identity::read(&file.metadata()?)? == expected,
            "CONTROLLER_EXECUTABLE_CHANGED_AT_OPEN"
        );
        let mut hash = Sha256::new();
        let mut bytes = 0u64;
        let mut buffer = [0u8; 65536];
        loop {
            let n = file.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            bytes += n as u64;
            ensure!(bytes <= 512 << 20, "CONTROLLER_EXECUTABLE_SIZE_LIMIT");
            hash.update(&buffer[..n]);
        }
        let digest = format!("sha256:{:x}", hash.finalize());
        ensure!(
            digest == expected_digest,
            "CONTROLLER_EXECUTABLE_DIGEST_MISMATCH"
        );
        let result = Self {
            file,
            path: path.to_path_buf(),
            identity: expected,
            digest,
        };
        result.validate()?;
        Ok(result)
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            Identity::read(&self.file.metadata()?)? == self.identity
                && Identity::read(&fs::symlink_metadata(&self.path)?)? == self.identity,
            "CONTROLLER_EXECUTABLE_CHANGED"
        );
        Ok(())
    }
    /// Match the existing host-gate execution contract: keep the opened
    /// descriptor, validate it and the exact absolute pathname before spawn,
    /// then validate both again after spawn. macOS rejects native exec via
    /// /dev/fd, so this deliberately makes no descriptor-exec claim.
    pub fn execution_path(&self) -> Result<PathBuf> {
        self.validate()?;
        Ok(self.path.clone())
    }
    pub fn descriptor(&self) -> i32 {
        self.file.as_raw_fd()
    }
    pub fn digest(&self) -> &str {
        &self.digest
    }
}
