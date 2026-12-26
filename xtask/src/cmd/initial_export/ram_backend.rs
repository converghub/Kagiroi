#[cfg(unix)]
use crate::util::held_lock::HeldLock;
use anyhow::{Context, Result, bail};
use serde_json::Value;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
#[cfg(unix)]
use std::os::fd::{AsRawFd, FromRawFd};
#[cfg(unix)]
use std::os::unix::ffi::OsStrExt;
#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use kagiroi_artifact_stream_host::{
    ControlPageReadError, ControlPageReadErrorKind, ReadResult, backend::HostRamBackendGeneration,
    locator::parse_exact_lower_hex,
};
use sha2::{Digest, Sha256};
use std::time::{SystemTime, UNIX_EPOCH};

const GENERATION_JSON_MAX_BYTES: u64 = 64 * 1024;

pub(super) struct RamBackendFiles {
    backend_path: PathBuf,
    generation_path: PathBuf,
}

#[cfg(unix)]
struct PrimaryRamBackendLifecycleLock {
    _lock_file: HeldLock,
    parent: File,
}

#[cfg(unix)]
struct PreparedPrimaryRamBackend {
    backend_path: PathBuf,
    generation_leaf: PathBuf,
    generation: HostRamBackendGeneration,
    generation_bytes: Vec<u8>,
    backend_file: File,
    retained_parent: File,
    retained_parent_dev: u64,
    retained_parent_ino: u64,
    retained_parent_uid: u32,
    retained_parent_mode: u32,
    backend_uid: u32,
    backend_mode: u32,
}

#[cfg(unix)]
impl PreparedPrimaryRamBackend {
    fn into_cleanup_lease(self, lifecycle_lock: PrimaryRamBackendLifecycleLock) -> RamBackendLease {
        RamBackendLease {
            backend_path: self.backend_path,
            generation_leaf: self.generation_leaf,
            generation: self.generation,
            generation_bytes: self.generation_bytes,
            retained_backend: self.backend_file,
            retained_parent: self.retained_parent,
            retained_parent_dev: self.retained_parent_dev,
            retained_parent_ino: self.retained_parent_ino,
            retained_parent_uid: self.retained_parent_uid,
            retained_parent_mode: self.retained_parent_mode,
            backend_uid: self.backend_uid,
            backend_mode: self.backend_mode,
            _lifecycle_lock: lifecycle_lock,
            cleanup_complete: false,
        }
    }
}

pub(super) struct RamBackendLease {
    backend_path: PathBuf,
    generation_leaf: PathBuf,
    generation: HostRamBackendGeneration,
    generation_bytes: Vec<u8>,
    retained_backend: File,
    #[cfg(unix)]
    retained_parent: File,
    #[cfg(unix)]
    retained_parent_dev: u64,
    #[cfg(unix)]
    retained_parent_ino: u64,
    #[cfg(unix)]
    retained_parent_uid: u32,
    #[cfg(unix)]
    retained_parent_mode: u32,
    #[cfg(unix)]
    backend_uid: u32,
    #[cfg(unix)]
    backend_mode: u32,
    #[cfg(unix)]
    _lifecycle_lock: PrimaryRamBackendLifecycleLock,
    cleanup_complete: bool,
}

impl RamBackendLease {
    pub(super) fn cleanup(&mut self) -> Result<Value> {
        if self.cleanup_complete {
            bail!("ArtifactStream primary RAM backend cleanup lease already consumed");
        }
        #[cfg(not(unix))]
        {
            bail!("ArtifactStream primary RAM backend cleanup lease requires Unix file custody");
        }
        #[cfg(unix)]
        {
            if read_generation_bytes_at(&self.retained_parent, &self.generation_leaf)?
                != self.generation_bytes
            {
                bail!("ArtifactStream primary RAM backend generation changed; refusing cleanup");
            }
            let leaf = self.backend_path.file_name().ok_or_else(|| {
                anyhow::anyhow!("ArtifactStream primary RAM backend leaf missing")
            })?;
            let leaf = std::ffi::CString::new(leaf.as_bytes()).map_err(|_| {
                anyhow::anyhow!("ArtifactStream primary RAM backend leaf contains NUL")
            })?;
            let current_fd = unsafe {
                libc::openat(
                    self.retained_parent.as_raw_fd(),
                    leaf.as_ptr(),
                    libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
                )
            };
            if current_fd < 0 {
                return Err(std::io::Error::last_os_error())
                    .context("open generation-bound primary RAM backend for cleanup");
            }
            let current = unsafe { File::from_raw_fd(current_fd) };
            let retained_metadata = self.retained_backend.metadata()?;
            let current_metadata = current.metadata()?;
            let identity_matches = retained_metadata.file_type().is_file()
                && current_metadata.file_type().is_file()
                && retained_metadata.dev() == self.generation.backend_dev
                && retained_metadata.ino() == self.generation.backend_ino
                && retained_metadata.len() == self.generation.backend_len
                && current_metadata.dev() == self.generation.backend_dev
                && current_metadata.ino() == self.generation.backend_ino
                && current_metadata.len() == self.generation.backend_len
                && retained_metadata.uid() == self.backend_uid
                && current_metadata.uid() == self.backend_uid
                && retained_metadata.mode() == self.backend_mode
                && current_metadata.mode() == self.backend_mode
                && retained_metadata.nlink() == 1
                && current_metadata.nlink() == 1;
            if !identity_matches {
                bail!(
                    "ArtifactStream primary RAM backend cleanup identity changed; refusing reclaim"
                );
            }

            // Reclaim only through the generation-bound writable FD. Do not rename or
            // unlink the ambient pathname after validation: there is no portable
            // inode-conditional pathname mutation, so a concurrent leaf swap could
            // otherwise move or remove an unrelated replacement.
            self.retained_backend
                .set_len(0)
                .context("truncate exact retained primary RAM backend generation")?;
            self.retained_backend
                .sync_all()
                .context("sync reclaimed primary RAM backend generation")?;
            let retained_after_reclaim = self.retained_backend.metadata()?;
            let current_after_reclaim = current.metadata()?;
            let exact_fd_reclaimed = retained_after_reclaim.file_type().is_file()
                && current_after_reclaim.file_type().is_file()
                && retained_after_reclaim.dev() == self.generation.backend_dev
                && retained_after_reclaim.ino() == self.generation.backend_ino
                && retained_after_reclaim.len() == 0
                && current_after_reclaim.dev() == self.generation.backend_dev
                && current_after_reclaim.ino() == self.generation.backend_ino
                && current_after_reclaim.len() == 0
                && retained_after_reclaim.uid() == self.backend_uid
                && current_after_reclaim.uid() == self.backend_uid
                && retained_after_reclaim.mode() == self.backend_mode
                && current_after_reclaim.mode() == self.backend_mode
                && retained_after_reclaim.nlink() == 1
                && current_after_reclaim.nlink() == 1;
            if !exact_fd_reclaimed {
                bail!("ArtifactStream primary RAM backend exact retained FD was not reclaimed");
            }
            if read_generation_bytes_at(&self.retained_parent, &self.generation_leaf)?
                != self.generation_bytes
            {
                bail!(
                    "ArtifactStream primary RAM backend generation changed after exact-FD reclaim"
                );
            }
            self.cleanup_complete = true;
            let nlink_after = self.retained_backend.metadata()?.nlink();
            Ok(serde_json::json!({
                "generation_id": hex::encode(self.generation.generation_id),
                "generation_digest": hex::encode(self.generation.generation_digest),
                "backend_identity": {
                    "device": self.generation.backend_dev,
                    "inode": self.generation.backend_ino,
                    "byte_length": self.generation.backend_len,
                    "uid": self.backend_uid,
                    "mode": format!("{:04o}", self.backend_mode & 0o7777),
                    "nlink_before": 1,
                },
                "path_identity_revalidated": true,
                "path_identity_revalidated_before_reclaim": true,
                "exact_fd_identity_revalidated_after_reclaim": true,
                "generation_revalidated_before_and_after_reclaim": true,
                "reclaim_method": "ftruncate_retained_generation_fd",
                "payload_reclaimed": true,
                "payload_bytes_after": 0,
                "canonical_name_mutation_performed": false,
                "name_unlink_performed": false,
                "retained_fd_nlink_after": nlink_after,
            }))
        }
    }

    pub(super) fn generation_id_hex(&self) -> String {
        hex::encode(self.generation.generation_id)
    }

    pub(super) fn payload_retained(&self) -> bool {
        #[cfg(unix)]
        {
            self.retained_backend
                .metadata()
                .map(|metadata| metadata.len() != 0)
                .unwrap_or(true)
        }
        #[cfg(not(unix))]
        {
            true
        }
    }

    pub(super) fn retained_parent_identity_json(&self) -> Value {
        #[cfg(not(unix))]
        {
            serde_json::json!({ "available": false })
        }
        #[cfg(unix)]
        {
            serde_json::json!({
                "device": self.retained_parent_dev,
                "inode": self.retained_parent_ino,
                "uid": self.retained_parent_uid,
                "mode": format!("{:04o}", self.retained_parent_mode & 0o7777),
            })
        }
    }

    pub(super) fn publish_sibling_create_new(&self, leaf: &str, bytes: &[u8]) -> Result<()> {
        #[cfg(not(unix))]
        {
            let _ = (leaf, bytes);
            bail!("ArtifactStream cleanup receipt publication requires Unix file custody");
        }
        #[cfg(unix)]
        {
            if leaf.is_empty() || leaf.contains('/') {
                bail!("ArtifactStream cleanup receipt leaf is invalid");
            }
            let leaf = std::ffi::CString::new(leaf)?;
            let fd = unsafe {
                libc::openat(
                    self.retained_parent.as_raw_fd(),
                    leaf.as_ptr(),
                    libc::O_WRONLY
                        | libc::O_CREAT
                        | libc::O_EXCL
                        | libc::O_NOFOLLOW
                        | libc::O_CLOEXEC,
                    0o600,
                )
            };
            if fd < 0 {
                return Err(std::io::Error::last_os_error())
                    .context("create generation-specific primary RAM cleanup receipt");
            }
            let mut file = unsafe { File::from_raw_fd(fd) };
            let metadata = file.metadata()?;
            if !metadata.file_type().is_file()
                || metadata.uid() != unsafe { libc::geteuid() }
                || metadata.mode() & 0o7777 != 0o600
                || metadata.nlink() != 1
            {
                bail!("ArtifactStream cleanup receipt identity is not private and single-linked");
            }
            file.write_all(bytes)?;
            file.sync_all()?;
            self.retained_parent.sync_all()?;
            Ok(())
        }
    }
}

#[cfg(unix)]
fn open_retained_directory(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    let directory = options.open(path)?;
    if !directory.metadata()?.file_type().is_dir() {
        bail!("ArtifactStream primary RAM backend parent is not a directory");
    }
    Ok(directory)
}

#[cfg(unix)]
fn ensure_same_directory_identity(left: &File, right: &File, reason: &str) -> Result<()> {
    let left = left.metadata()?;
    let right = right.metadata()?;
    if !left.file_type().is_dir()
        || !right.file_type().is_dir()
        || left.dev() != right.dev()
        || left.ino() != right.ino()
    {
        bail!("ArtifactStream primary RAM backend {reason}");
    }
    Ok(())
}

#[cfg(unix)]
fn acquire_primary_ram_backend_lifecycle_lock(
    artifact_dir: &Path,
) -> Result<PrimaryRamBackendLifecycleLock> {
    let parent_path = artifact_dir.join("klog2");
    std::fs::create_dir_all(&parent_path)?;
    let parent = open_retained_directory(&parent_path)?;
    let leaf = std::ffi::CString::new(".artifact-stream-primary-ram-backend.lock")?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            leaf.as_ptr(),
            libc::O_RDWR | libc::O_CREAT | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
            0o600,
        )
    };
    if fd < 0 {
        return Err(std::io::Error::last_os_error())
            .context("open primary RAM backend lifecycle lock");
    }
    let lock_file = unsafe { File::from_raw_fd(fd) };
    let metadata = lock_file.metadata()?;
    if !metadata.file_type().is_file()
        || metadata.uid() != unsafe { libc::geteuid() }
        || metadata.mode() & 0o7777 != 0o600
        || metadata.nlink() != 1
    {
        bail!("ArtifactStream primary RAM backend lifecycle lock identity is invalid");
    }
    Ok(PrimaryRamBackendLifecycleLock {
        _lock_file: HeldLock::exclusive(lock_file)
            .context("primary RAM backend lifecycle lock is already held")?,
        parent,
    })
}

impl RamBackendFiles {
    pub(super) fn for_artifact_dir(artifact_dir: &Path) -> Self {
        Self {
            backend_path: super::ram_backend_path(artifact_dir),
            generation_path: generation_path(artifact_dir),
        }
    }

    fn open_backend(&self) -> ReadResult<File> {
        open_regular_readonly(&self.backend_path).map_err(|error| {
            ControlPageReadError::new(
                ControlPageReadErrorKind::BackendIo,
                format!(
                    "open host RAM backend {}: {error}",
                    self.backend_path.display()
                ),
            )
        })
    }

    fn generation(&self) -> ReadResult<HostRamBackendGeneration> {
        let mut value = self.generation_value()?;
        let generation_digest = value
            .get("generation_digest")
            .and_then(Value::as_str)
            .and_then(parse_exact_lower_hex::<32>)
            .ok_or_else(|| generation_error("backend generation digest is invalid"))?;
        let generation_id = value
            .get("generation_id")
            .and_then(Value::as_str)
            .and_then(parse_exact_lower_hex::<32>)
            .ok_or_else(|| generation_error("backend generation id is invalid"))?;
        let expected_backend_dev = required_nonzero_u64(&value, "backend_dev")?;
        let expected_backend_ino = required_nonzero_u64(&value, "backend_ino")?;
        let expected_backend_len = required_nonzero_u64(&value, "backend_len")?;
        let backend_path = self.backend_path.to_string_lossy();
        if generation_id.iter().all(|byte| *byte == 0)
            || generation_digest.iter().all(|byte| *byte == 0)
            || value.get("schema").and_then(Value::as_str)
                != Some("kagiroi.initial_export.ram_generation.v1")
            || value.get("contract").and_then(Value::as_str) != Some("klog2.artifact_stream.v1")
            || value.get("role").and_then(Value::as_str) != Some("host_ram_backend_incarnation")
            || value.get("acceptance_eligible").and_then(Value::as_bool) != Some(false)
            || value.get("release_proof").and_then(Value::as_bool) != Some(false)
            || value.get("backend_path").and_then(Value::as_str) != Some(backend_path.as_ref())
        {
            return Err(generation_error(
                "backend generation authority envelope or fixed metadata is invalid",
            ));
        }
        let digest_text = value
            .as_object_mut()
            .and_then(|object| object.remove("generation_digest"));
        let Some(Value::String(digest_text)) = digest_text else {
            return Err(generation_error(
                "backend generation self digest is missing",
            ));
        };
        let computed = super::json_digest(&value)
            .map_err(|error| generation_error(format!("compute generation digest: {error}")))?;
        if computed != digest_text {
            return Err(generation_error("backend generation self digest mismatch"));
        }
        let backend = self.open_backend()?;
        let (backend_dev, backend_ino, backend_len) = backend_file_identity(&backend)?;
        if backend_dev != expected_backend_dev
            || backend_ino != expected_backend_ino
            || backend_len != expected_backend_len
        {
            return Err(ControlPageReadError::new(
                ControlPageReadErrorKind::BackendGenerationChanged,
                "current backend file identity differs from the valid generation authority",
            ));
        }
        Ok(HostRamBackendGeneration {
            generation_id,
            generation_digest,
            backend_dev,
            backend_ino,
            backend_len,
        })
    }

    fn generation_bytes(&self) -> ReadResult<Vec<u8>> {
        read_generation_bytes(&self.generation_path)
    }

    fn generation_value(&self) -> ReadResult<Value> {
        let bytes = self.generation_bytes()?;
        serde_json::from_slice(&bytes).map_err(|error| {
            ControlPageReadError::new(
                ControlPageReadErrorKind::BackendGenerationInvalid,
                format!("parse backend generation JSON: {error}"),
            )
        })
    }
}

fn read_generation_bytes(path: &Path) -> ReadResult<Vec<u8>> {
    let file = open_regular_readonly(path).map_err(|error| {
        ControlPageReadError::new(
            ControlPageReadErrorKind::BackendGenerationInvalid,
            format!("open backend generation {}: {error}", path.display()),
        )
    })?;
    read_bounded_generation_file(file)
}

#[cfg(unix)]
fn read_generation_bytes_at(parent: &File, leaf: &Path) -> ReadResult<Vec<u8>> {
    let leaf = std::ffi::CString::new(leaf.as_os_str().as_bytes()).map_err(|error| {
        generation_error(format!("backend generation leaf contains NUL: {error}"))
    })?;
    let fd = unsafe {
        libc::openat(
            parent.as_raw_fd(),
            leaf.as_ptr(),
            libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK,
        )
    };
    if fd < 0 {
        return Err(generation_error(format!(
            "open backend generation through retained parent: {}",
            std::io::Error::last_os_error()
        )));
    }
    read_bounded_generation_file(unsafe { File::from_raw_fd(fd) })
}

fn read_bounded_generation_file(file: File) -> ReadResult<Vec<u8>> {
    let len = file
        .metadata()
        .map(|metadata| metadata.len())
        .map_err(|error| {
            ControlPageReadError::new(
                ControlPageReadErrorKind::BackendGenerationInvalid,
                format!("backend generation metadata: {error}"),
            )
        })?;
    if len == 0 || len > GENERATION_JSON_MAX_BYTES {
        return Err(ControlPageReadError::new(
            ControlPageReadErrorKind::BackendGenerationInvalid,
            "backend generation JSON has an invalid bounded length",
        ));
    }
    let mut bytes = Vec::with_capacity(len as usize);
    file.take(GENERATION_JSON_MAX_BYTES + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| {
            ControlPageReadError::new(
                ControlPageReadErrorKind::BackendGenerationInvalid,
                format!("read backend generation JSON: {error}"),
            )
        })?;
    if bytes.len() as u64 != len {
        return Err(ControlPageReadError::new(
            ControlPageReadErrorKind::BackendGenerationInvalid,
            "backend generation JSON changed during bounded read",
        ));
    }
    Ok(bytes)
}

pub(super) fn prepare(artifact_dir: &Path, backend_len: u64) -> Result<(PathBuf, RamBackendLease)> {
    #[cfg(not(unix))]
    {
        let _ = (artifact_dir, backend_len);
        bail!("ArtifactStream primary RAM backend preparation requires Unix file custody");
    }
    #[cfg(unix)]
    {
        let backend_path = super::admitted_ram_backend_path(artifact_dir)?;
        let lifecycle_lock = acquire_primary_ram_backend_lifecycle_lock(artifact_dir)?;
        let prepared = prepare_primary_ram_backend_locked(
            artifact_dir,
            backend_path,
            backend_len,
            &lifecycle_lock,
        )?;
        let path = prepared.backend_path.clone();
        let cleanup = prepared.into_cleanup_lease(lifecycle_lock);
        Ok((path, cleanup))
    }
}

/// `path` comes from `admitted_ram_backend_path`.
#[cfg(unix)]
fn prepare_primary_ram_backend_locked(
    artifact_dir: &Path,
    path: PathBuf,
    backend_len: u64,
    lifecycle_lock: &PrimaryRamBackendLifecycleLock,
) -> Result<PreparedPrimaryRamBackend> {
    if backend_len == 0 {
        bail!("ArtifactStream primary RAM backend length must be nonzero");
    }
    let parent_path = path
        .parent()
        .context("ArtifactStream primary RAM backend parent missing")?;
    let ambient_parent = open_retained_directory(parent_path)?;
    ensure_same_directory_identity(
        &ambient_parent,
        &lifecycle_lock.parent,
        "prepare parent differs from lifecycle lock parent",
    )?;
    let mut options = OpenOptions::new();
    options.read(true).write(true).create(true);
    options
        .mode(0o600)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    let file = options.open(&path)?;
    let initial_metadata = file.metadata()?;
    if !initial_metadata.file_type().is_file()
        || initial_metadata.uid() != unsafe { libc::geteuid() }
        || initial_metadata.mode() & 0o7777 != 0o600
        || initial_metadata.nlink() != 1
    {
        bail!("ArtifactStream primary RAM backend must be a private single-linked regular file");
    }
    if initial_metadata.len() != 0 {
        bail!(
            "ArtifactStream primary RAM backend has unresolved nonempty generation custody; refusing in-place reuse"
        );
    }
    let preparation = (|| -> Result<_> {
        file.set_len(0)?;
        file.set_len(backend_len)?;
        file.sync_all()?;
        let prepared_identity = backend_file_identity(&file)?;
        ensure_same_directory_identity(
            &open_retained_directory(parent_path)?,
            &lifecycle_lock.parent,
            "prepare parent changed before generation publication",
        )?;
        write_generation(artifact_dir, &path)?;
        ensure_same_directory_identity(
            &open_retained_directory(parent_path)?,
            &lifecycle_lock.parent,
            "prepare parent changed after generation publication",
        )?;
        let verifier = RamBackendFiles::for_artifact_dir(artifact_dir);
        let generation = verifier.generation()?;
        if prepared_identity
            != (
                generation.backend_dev,
                generation.backend_ino,
                generation.backend_len,
            )
        {
            bail!("ArtifactStream primary RAM backend changed during prepare");
        }
        let generation_bytes = verifier.generation_bytes()?;
        let generation_leaf = verifier
            .generation_path
            .file_name()
            .map(PathBuf::from)
            .context("prepared primary RAM backend generation leaf missing")?;
        let retained_generation_bytes =
            read_generation_bytes_at(&ambient_parent, &generation_leaf)?;
        if retained_generation_bytes != generation_bytes {
            bail!("ArtifactStream primary RAM backend generation parent changed during prepare");
        }
        Ok((generation, generation_leaf, retained_generation_bytes))
    })();
    let (generation, generation_leaf, generation_bytes) = match preparation {
        Ok(prepared) => prepared,
        Err(error) => {
            let rollback = file.set_len(0).and_then(|()| file.sync_all());
            return match rollback {
                Ok(()) => Err(error).context(
                    "ArtifactStream primary RAM backend prepare failed; exact writable FD rolled back to zero bytes",
                ),
                Err(rollback_error) => Err(error).context(format!(
                    "ArtifactStream primary RAM backend prepare failed and exact-FD rollback failed: {rollback_error}"
                )),
            };
        }
    };
    let (retained_parent_dev, retained_parent_ino, retained_parent_uid, retained_parent_mode) =
        match (|| -> Result<_> {
            let prepared_metadata = file.metadata()?;
            if prepared_metadata.dev() != generation.backend_dev
                || prepared_metadata.ino() != generation.backend_ino
                || prepared_metadata.len() != generation.backend_len
                || prepared_metadata.uid() != initial_metadata.uid()
                || prepared_metadata.mode() != initial_metadata.mode()
                || prepared_metadata.nlink() != 1
            {
                bail!(
                    "ArtifactStream primary RAM backend exact writable FD changed before ownership transfer"
                );
            }
            ensure_same_directory_identity(
                &ambient_parent,
                &lifecycle_lock.parent,
                "prepare parent changed before ownership transfer",
            )?;
            let retained_parent_metadata = ambient_parent.metadata()?;
            if !retained_parent_metadata.file_type().is_dir() {
                bail!("prepared primary RAM backend retained parent is not a directory");
            }
            Ok((
                retained_parent_metadata.dev(),
                retained_parent_metadata.ino(),
                retained_parent_metadata.uid(),
                retained_parent_metadata.mode(),
            ))
        })() {
            Ok(identity) => identity,
            Err(validation_error) => {
                let rollback = file.set_len(0).and_then(|()| file.sync_all());
                return match rollback {
                Ok(()) => Err(validation_error).context(
                    "prepared primary RAM backend ownership transfer failed; exact writable FD rolled back to zero bytes",
                ),
                Err(rollback_error) => Err(validation_error).context(format!(
                    "prepared primary RAM backend ownership transfer failed and exact-FD rollback failed: {rollback_error}"
                )),
            };
            }
        };
    Ok(PreparedPrimaryRamBackend {
        backend_path: path,
        generation_leaf,
        generation,
        generation_bytes,
        backend_file: file,
        retained_parent: ambient_parent,
        retained_parent_dev,
        retained_parent_ino,
        retained_parent_uid,
        retained_parent_mode,
        backend_uid: initial_metadata.uid(),
        backend_mode: initial_metadata.mode(),
    })
}

fn generation_error(detail: impl Into<String>) -> ControlPageReadError {
    ControlPageReadError::new(ControlPageReadErrorKind::BackendGenerationInvalid, detail)
}

fn required_nonzero_u64(value: &Value, key: &str) -> ReadResult<u64> {
    value
        .get(key)
        .and_then(Value::as_u64)
        .filter(|value| *value != 0)
        .ok_or_else(|| generation_error(format!("{key} is missing or zero")))
}

fn backend_file_identity(file: &File) -> ReadResult<(u64, u64, u64)> {
    let metadata = file
        .metadata()
        .map_err(|error| generation_error(format!("backend fstat: {error}")))?;
    if !metadata.file_type().is_file() || metadata.len() == 0 {
        return Err(generation_error(
            "backend fd is not a nonempty regular file",
        ));
    }
    #[cfg(unix)]
    {
        let dev = metadata.dev();
        let ino = metadata.ino();
        if dev == 0 || ino == 0 {
            return Err(generation_error("backend fd dev/ino is zero"));
        }
        Ok((dev, ino, metadata.len()))
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        Err(generation_error(
            "backend file identity requires Unix dev/ino",
        ))
    }
}

fn open_regular_readonly(path: &Path) -> Result<File> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK);
    let file = options.open(path)?;
    if !file.metadata()?.file_type().is_file() {
        bail!("not a regular file: {}", path.display());
    }
    Ok(file)
}

pub(super) fn generation_path(artifact_dir: &Path) -> PathBuf {
    artifact_dir
        .join("klog2")
        .join("artifact-stream-primary-ram-generation.json")
}

fn open_artifact_stream_primary_ram_backend_identity(
    backend: &Path,
) -> Result<(File, u64, u64, u64)> {
    let mut options = OpenOptions::new();
    options.read(true);
    #[cfg(unix)]
    options.custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC);
    let file = options.open(backend)?;
    let metadata = file.metadata()?;
    if !metadata.file_type().is_file() || metadata.len() == 0 {
        bail!("ArtifactStream primary RAM backend is not a nonempty regular file");
    }
    #[cfg(unix)]
    let (dev, ino) = (metadata.dev(), metadata.ino());
    #[cfg(not(unix))]
    let (dev, ino) = {
        bail!("ArtifactStream primary RAM backend identity requires Unix dev/ino");
    };
    if dev == 0 || ino == 0 {
        bail!("ArtifactStream primary RAM backend dev/ino is zero");
    }
    Ok((file, dev, ino, metadata.len()))
}

pub(super) fn write_generation(artifact_dir: &Path, backend: &Path) -> Result<Value> {
    let created_unix_nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_nanos();
    let (_backend_file, backend_dev, backend_ino, backend_len) =
        open_artifact_stream_primary_ram_backend_identity(backend)?;
    let generation_id = hex::encode(Sha256::digest(
        format!(
            "kagiroi.artifact_stream.primary_ram_generation.v1\0{}\0{}\0{}\0{}\0{}\0{}",
            std::process::id(),
            created_unix_nanos,
            backend.display(),
            backend_dev,
            backend_ino,
            backend_len
        )
        .as_bytes(),
    ));
    let mut generation = serde_json::json!({
        "schema": "kagiroi.initial_export.ram_generation.v1",
        "contract": "klog2.artifact_stream.v1",
        "role": "host_ram_backend_incarnation",
        "acceptance_eligible": false,
        "release_proof": false,
        "generation_id": generation_id,
        "created_unix_nanos": created_unix_nanos.to_string(),
        "creator_pid": std::process::id(),
        "backend_path": backend,
        "backend_dev": backend_dev,
        "backend_ino": backend_ino,
        "backend_len": backend_len,
    });
    let generation_digest = super::json_digest(&generation)?;
    generation["generation_digest"] = serde_json::json!(generation_digest);
    let path = generation_path(artifact_dir);
    replace_synced(&path, &serde_json::to_vec_pretty(&generation)?)?;
    Ok(generation)
}

/// Publishes a whole private file by name, and syncs it and its directory.
fn replace_synced(path: &Path, bytes: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .context("generation record has no directory")?;
    let mut file = tempfile::NamedTempFile::new_in(parent)?;
    file.write_all(bytes)?;
    file.as_file().sync_all()?;
    file.persist(path)?;
    File::open(parent)?.sync_all()?;
    Ok(())
}

#[cfg(unix)]
impl RamBackendLease {
    pub(super) fn initial_export_reader_custody(
        &self,
    ) -> Result<super::InitialExportRamReaderCustodyV1> {
        if self.cleanup_complete {
            bail!("INITIAL_EXPORT_RAM_CLEANUP_ALREADY_COMPLETE");
        }
        super::InitialExportRamReaderCustodyV1::from_retained(
            self.retained_backend.try_clone()?,
            self.retained_parent.try_clone()?,
            self.generation_leaf.clone(),
            self.generation.clone(),
            self.generation_bytes.clone(),
            self.backend_uid,
            self.backend_mode,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn initial_export_actual_ram_loan_rejects_changed_generation_and_truncation() -> Result<()> {
        let dir = tempfile::tempdir()?;
        std::fs::create_dir_all(dir.path().join("klog2"))?;
        let (_path, mut cleanup) = prepare(dir.path(), 4096)?;
        let custody = cleanup.initial_export_reader_custody()?;
        custody.validate_retained_identity()?;
        let generation_path = dir.path().join("klog2").join(&cleanup.generation_leaf);
        let original = std::fs::read(&generation_path)?;
        let mut changed = original.clone();
        changed[0] ^= 1;
        std::fs::write(&generation_path, &changed)?;
        assert!(custody.validate_retained_identity().is_err());
        std::fs::write(&generation_path, original)?;
        custody.validate_retained_identity()?;
        cleanup.retained_backend.set_len(0)?;
        assert!(custody.validate_retained_identity().is_err());
        cleanup.retained_backend.set_len(4096)?;
        drop(custody);
        cleanup.cleanup()?;
        assert!(cleanup.initial_export_reader_custody().is_err());
        Ok(())
    }
}
