use anyhow::{Context, Result, bail};
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
fn hex_lower(bytes: &[u8]) -> String {
    hex::encode(bytes)
}

use std::ffi::{CString, OsStr, OsString};
use std::io::Read;
use std::path::Component;
use std::sync::Arc;

mod durability;
mod publish;
pub use durability::DurabilityBatch;

#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt as _;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _};

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct RootedPath(PathBuf);

#[derive(Clone, Debug)]
pub struct RootedDir {
    requested_root: PathBuf,
    canonical_root: PathBuf,
    root: Arc<File>,
    durability: Arc<durability::Durability>,
    #[cfg(unix)]
    device: u64,
    #[cfg(unix)]
    inode: u64,
}

/// Evidence sink confined to the root it is given. A single file is durable
/// on return as before; a record's files are one durability batch
/// ([`RootedDir::persist_immutable_record`]).
#[derive(Clone, Copy, Debug)]
pub struct RootedEvidenceSink {
    role: &'static str,
}

impl RootedEvidenceSink {
    pub const fn new(role: &'static str) -> Self {
        Self { role }
    }
}

impl crate::initial_export_stream::ImmutableEvidenceSink for RootedEvidenceSink {
    fn persist(&self, root: &Path, path: &Path, bytes: &[u8]) -> Result<()> {
        RootedDir::open(root)?.persist_immutable_bytes(path, bytes, self.role)?;
        Ok(())
    }

    fn persist_record(&self, root: &Path, files: &[(&Path, &[u8])]) -> Result<()> {
        RootedDir::open(root)?.persist_immutable_record(files, self.role)
    }
}

#[derive(Debug)]
pub struct RootedTemp {
    rooted: RootedDir,
    identity: RootedPath,
    active: bool,
}

impl RootedTemp {
    pub fn identity(&self) -> &RootedPath {
        &self.identity
    }

    fn disarm(&mut self) {
        self.active = false;
    }
}

impl Drop for RootedTemp {
    fn drop(&mut self) {
        if self.active {
            let _ = self.rooted.unlink_identity(&self.identity);
        }
    }
}

impl RootedDir {
    pub fn open(root: &Path) -> Result<Self> {
        let canonical_root = canonical_confinement_root(root)?;
        let mut options = fs::OpenOptions::new();
        options.read(true);
        #[cfg(unix)]
        options.custom_flags(libc::O_DIRECTORY | libc::O_CLOEXEC | libc::O_NONBLOCK);
        let root_file = options.open(&canonical_root).with_context(|| {
            format!(
                "ROOTED_ARTIFACT_ROOT_OPEN_FAILED: {}",
                canonical_root.display()
            )
        })?;
        let metadata = root_file.metadata()?;
        if !metadata.is_dir() {
            bail!("ROOTED_ARTIFACT_ROOT_NOT_DIRECTORY");
        }
        Ok(Self {
            requested_root: root.to_path_buf(),
            canonical_root,
            root: Arc::new(root_file),
            durability: Arc::new(durability::Durability::default()),
            #[cfg(unix)]
            device: metadata.dev(),
            #[cfg(unix)]
            inode: metadata.ino(),
        })
    }

    pub fn root(&self) -> &Path {
        &self.canonical_root
    }

    pub fn begin_durability_batch(&self) -> Result<DurabilityBatch> {
        self.durability.begin()
    }

    pub fn sync_file(&self, file: &File) -> Result<()> {
        self.durability.sync_file(file)
    }

    pub fn same_directory(&self, other: &Self) -> bool {
        #[cfg(unix)]
        {
            self.device == other.device && self.inode == other.inode
        }
        #[cfg(not(unix))]
        {
            self.canonical_root == other.canonical_root
        }
    }

    pub fn display_path(&self, identity: &RootedPath) -> PathBuf {
        self.canonical_root.join(&identity.0)
    }

    pub fn internal_path(&self, relative: &Path) -> Result<PathBuf> {
        Ok(self.display_path(&Self::validate_relative(relative)?))
    }

    pub fn relative_identity(&self, path: &Path) -> Result<RootedPath> {
        if !path.is_absolute() {
            bail!("ROOTED_ARTIFACT_PATH_NOT_ABSOLUTE: {}", path.display());
        }
        if let Ok(relative) = path
            .strip_prefix(&self.canonical_root)
            .or_else(|_| path.strip_prefix(&self.requested_root))
        {
            return Self::validate_relative(relative);
        }
        let mut ancestor = path;
        let mut suffix = Vec::<OsString>::new();
        let canonicalized = loop {
            match fs::canonicalize(ancestor) {
                Ok(mut value) => {
                    for component in suffix.iter().rev() {
                        value.push(component);
                    }
                    break value;
                }
                Err(_) => {
                    let name = ancestor.file_name().with_context(|| {
                        format!("ROOTED_ARTIFACT_PATH_OUTSIDE_ROOT: {}", path.display())
                    })?;
                    suffix.push(name.to_os_string());
                    ancestor = ancestor.parent().with_context(|| {
                        format!("ROOTED_ARTIFACT_PATH_OUTSIDE_ROOT: {}", path.display())
                    })?;
                }
            }
        };
        let relative = canonicalized
            .strip_prefix(&self.canonical_root)
            .with_context(|| format!("ROOTED_ARTIFACT_PATH_OUTSIDE_ROOT: {}", path.display()))?;
        Self::validate_relative(relative)
    }

    pub fn validate_path(&self, path: &Path) -> Result<()> {
        self.relative_identity(path).map(|_| ())
    }

    fn validate_relative(path: &Path) -> Result<RootedPath> {
        if path.is_absolute() {
            bail!("ROOTED_ARTIFACT_RELATIVE_PATH_ABSOLUTE");
        }
        let mut normalized = PathBuf::new();
        for component in path.components() {
            match component {
                Component::Normal(value) => normalized.push(value),
                _ => bail!("ROOTED_ARTIFACT_PATH_COMPONENT_INVALID: {}", path.display()),
            }
        }
        if normalized.as_os_str().is_empty() {
            bail!("ROOTED_ARTIFACT_PATH_EMPTY");
        }
        Ok(RootedPath(normalized))
    }

    #[cfg(unix)]
    fn c_name(value: &OsStr) -> Result<CString> {
        CString::new(value.as_bytes()).context("ROOTED_ARTIFACT_PATH_NUL")
    }

    #[cfg(unix)]
    fn open_parent(&self, identity: &RootedPath, create: bool) -> Result<(File, OsString)> {
        let components = identity.0.components().collect::<Vec<_>>();
        let leaf = match components.last() {
            Some(Component::Normal(value)) => (*value).to_os_string(),
            _ => bail!("ROOTED_ARTIFACT_PATH_EMPTY"),
        };
        let mut directory = self.root.try_clone()?;
        for component in &components[..components.len() - 1] {
            let Component::Normal(value) = component else {
                bail!("ROOTED_ARTIFACT_PATH_COMPONENT_INVALID");
            };
            let name = Self::c_name(value)?;
            let flags = libc::O_RDONLY
                | libc::O_DIRECTORY
                | libc::O_NOFOLLOW
                | libc::O_CLOEXEC
                | libc::O_NONBLOCK;
            let mut fd = unsafe { libc::openat(directory.as_raw_fd(), name.as_ptr(), flags) };
            if fd < 0
                && create
                && std::io::Error::last_os_error().kind() == std::io::ErrorKind::NotFound
            {
                let created = unsafe { libc::mkdirat(directory.as_raw_fd(), name.as_ptr(), 0o700) };
                if created != 0
                    && std::io::Error::last_os_error().kind() != std::io::ErrorKind::AlreadyExists
                {
                    return Err(std::io::Error::last_os_error())
                        .context("ROOTED_ARTIFACT_MKDIRAT_FAILED");
                }
                self.sync_file(&directory)?;
                fd = unsafe { libc::openat(directory.as_raw_fd(), name.as_ptr(), flags) };
            }
            if fd < 0 {
                return Err(std::io::Error::last_os_error())
                    .context("ROOTED_ARTIFACT_PARENT_OPEN_FAILED");
            }
            directory = unsafe { File::from_raw_fd(fd) };
        }
        Ok((directory, leaf))
    }

    #[cfg(not(unix))]
    fn open_parent(&self, _identity: &RootedPath, _create: bool) -> Result<(File, OsString)> {
        bail!("ROOTED_ARTIFACT_FD_RELATIVE_IO_UNSUPPORTED_PLATFORM")
    }

    #[cfg(unix)]
    fn open_read_identity(&self, identity: &RootedPath) -> Result<File> {
        let (parent, leaf) = self.open_parent(identity, false)?;
        let name = Self::c_name(&leaf)?;
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                name.as_ptr(),
                libc::O_RDONLY | libc::O_NONBLOCK | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error()).context("ROOTED_ARTIFACT_OPEN_FAILED");
        }
        let file = unsafe { File::from_raw_fd(fd) };
        if !file.metadata()?.file_type().is_file() {
            bail!("ROOTED_ARTIFACT_OPENED_FILE_NOT_REGULAR");
        }
        Ok(file)
    }

    #[cfg(not(unix))]
    fn open_read_identity(&self, _identity: &RootedPath) -> Result<File> {
        bail!("ROOTED_ARTIFACT_FD_RELATIVE_IO_UNSUPPORTED_PLATFORM")
    }

    #[cfg(unix)]
    fn identity_exists(&self, identity: &RootedPath) -> Result<bool> {
        let (parent, leaf) = match self.open_parent(identity, false) {
            Ok(value) => value,
            Err(error)
                if error
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|value| value.kind() == std::io::ErrorKind::NotFound) =>
            {
                return Ok(false);
            }
            Err(error) => return Err(error),
        };
        let name = Self::c_name(&leaf)?;
        let mut stat = std::mem::MaybeUninit::<libc::stat>::uninit();
        let result = unsafe {
            libc::fstatat(
                parent.as_raw_fd(),
                name.as_ptr(),
                stat.as_mut_ptr(),
                libc::AT_SYMLINK_NOFOLLOW,
            )
        };
        if result == 0 {
            return Ok(true);
        }
        let error = std::io::Error::last_os_error();
        if error.kind() == std::io::ErrorKind::NotFound {
            Ok(false)
        } else {
            Err(error).context("ROOTED_ARTIFACT_FSTATAT_FAILED")
        }
    }

    pub fn exists(&self, path: &Path) -> Result<bool> {
        self.identity_exists(&self.relative_identity(path)?)
    }

    #[cfg(unix)]
    fn create_new_identity(&self, identity: &RootedPath) -> Result<File> {
        let (parent, leaf) = self.open_parent(identity, true)?;
        let name = Self::c_name(&leaf)?;
        let fd = unsafe {
            libc::openat(
                parent.as_raw_fd(),
                name.as_ptr(),
                libc::O_WRONLY
                    | libc::O_CREAT
                    | libc::O_EXCL
                    | libc::O_NOFOLLOW
                    | libc::O_CLOEXEC
                    | libc::O_NONBLOCK,
                0o600,
            )
        };
        if fd < 0 {
            return Err(std::io::Error::last_os_error())
                .context("ROOTED_ARTIFACT_CREATE_NEW_FAILED");
        }
        Ok(unsafe { File::from_raw_fd(fd) })
    }

    pub fn prepare_output_parent(&self, path: &Path) -> Result<()> {
        let identity = self.relative_identity(path)?;
        let _ = self.open_parent(&identity, true)?;
        Ok(())
    }

    fn read_identity(&self, identity: &RootedPath, max_bytes: u64) -> Result<Vec<u8>> {
        let mut file = self.open_read_identity(identity)?;
        let bytes = file.metadata()?.len();
        if bytes == 0 || bytes > max_bytes {
            bail!("ROOTED_ARTIFACT_INPUT_SHAPE_INVALID");
        }
        let len = usize::try_from(bytes).context("ROOTED_ARTIFACT_SIZE_NOT_ADDRESSABLE")?;
        let mut value = Vec::new();
        value.try_reserve_exact(len)?;
        value.resize(len, 0);
        file.read_exact(&mut value)?;
        let mut growth = [0u8; 1];
        if file.read(&mut growth)? != 0 {
            bail!("ROOTED_ARTIFACT_GREW_AFTER_FSTAT");
        }
        Ok(value)
    }

    pub fn read_bound_parts(
        &self,
        path: &Path,
        expected_bytes: u64,
        expected_sha256: &str,
        max_bytes: u64,
    ) -> Result<Vec<u8>> {
        if expected_bytes == 0 || expected_bytes > max_bytes {
            bail!("ROOTED_ARTIFACT_BOUND_BYTES_INVALID");
        }
        let identity = self.relative_identity(path)?;
        let bytes = self.read_identity(&identity, max_bytes)?;
        if bytes.len() as u64 != expected_bytes {
            bail!("ROOTED_ARTIFACT_OPENED_FILE_SHAPE_INVALID");
        }
        if hex_lower(&Sha256::digest(&bytes)) != expected_sha256 {
            bail!("ROOTED_ARTIFACT_SHA256_MISMATCH");
        }
        Ok(bytes)
    }

    pub fn read_limited(&self, path: &Path, max_bytes: u64) -> Result<Vec<u8>> {
        self.read_identity(&self.relative_identity(path)?, max_bytes)
    }
}

fn canonical_confinement_root(root: &Path) -> Result<PathBuf> {
    if !root.is_absolute() {
        bail!("GUEST_COMMAND_DELTA_CONFINEMENT_ROOT_NOT_ABSOLUTE");
    }
    let canonical = fs::canonicalize(root).with_context(|| {
        format!(
            "GUEST_COMMAND_DELTA_CONFINEMENT_ROOT_INVALID: {}",
            root.display()
        )
    })?;
    if !canonical.is_dir() {
        bail!("GUEST_COMMAND_DELTA_CONFINEMENT_ROOT_NOT_DIRECTORY");
    }
    Ok(canonical)
}

#[cfg(test)]
mod tests;
