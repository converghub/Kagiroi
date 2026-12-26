//! The issuer side of a source context (#239 K3-2a): sealing a descriptor
//! or a launch grant into a read-only descriptor with no name left, handing
//! it to a child at its fixed number, and turning a launch grant into the
//! descriptor of the executable a launcher starts.
//!
//! [`seal`] writes the bytes to a new file (`O_EXCL`, mode `0400`, in a
//! canonical directory only its owner can enter), opens it again read-only,
//! checks that the read-only descriptor is the file just written (device
//! and inode), removes the name, closes the writer and reads the bytes back
//! through the read-only descriptor exactly as a consumer will (shape, bound
//! and digest). A file whose name cannot be removed is refused; nothing is
//! left to clean up after a successful seal (the descriptor closes with the
//! process). [`Sealed::attach`] gives a [`std::process::Command`] the
//! handoff variable and the descriptor at [`super::DESCRIPTOR_FD`] or
//! [`super::GRANT_FD`].
//!
//! The fixed number is held by the parent, not made in the child: `attach`
//! duplicates the sealed descriptor to exactly that number in this process
//! (close-on-exec, `F_DUPFD_CLOEXEC` from the number, so the lowest free
//! number at or above it is taken atomically) and refuses if the number is
//! already open here (another launch's, or any other file; nothing is
//! replaced). The command owns that descriptor until it is dropped, so
//! nothing the standard library opens while spawning (the pipe that reports
//! an `exec` failure, stdio) can be given that number, and the child only
//! clears close-on-exec on it. A second launch of the same slot while a
//! command holding it is alive is refused, not queued: the holder's lifetime
//! is the caller's (a command can be kept and spawned again), so waiting
//! could block without bound; the caller serializes its launches (spawn,
//! then drop the command).
//!
//! A launch grant names everything a descriptor names except the executable
//! digest. A launcher that learns the executable only when it starts it (the
//! cargo target runner, K3-2b) reads the grant ([`LaunchGrant`]) and seals
//! [`LaunchGrant::descriptor_for`] the executable. Checking a grant observes
//! the root identity and the tree shape, never the view: the consumer of the
//! descriptor does that.

use super::{
    Checked, ContextRequest, DESCRIPTOR_ENV, DESCRIPTOR_FD, ErrorCode, GRANT_ENV, GRANT_FD,
    GRANT_SCHEMA, Grant, MAX_DESCRIPTOR_BYTES, RECURSIVE_CARGO_PACKAGE_METADATA_ENV_KEYS, SCHEMA,
    SourceContextError, SourceRole, check_shared, descriptor, executable_digest, hex,
    inherited_file, is_recursive_cargo_package_metadata_env, parse_handoff, read_sealed, refuse,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::fs;
use std::path::Path;
use std::process::Command;

/// Which handoff a sealed file is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Slot {
    Descriptor,
    Grant,
}

impl Slot {
    pub fn env(self) -> &'static str {
        match self {
            Self::Descriptor => DESCRIPTOR_ENV,
            Self::Grant => GRANT_ENV,
        }
    }
    pub fn fd(self) -> i32 {
        match self {
            Self::Descriptor => DESCRIPTOR_FD,
            Self::Grant => GRANT_FD,
        }
    }
    fn schema(self) -> &'static str {
        match self {
            Self::Descriptor => SCHEMA,
            Self::Grant => GRANT_SCHEMA,
        }
    }
    fn what(self) -> &'static str {
        match self {
            Self::Descriptor => "descriptor",
            Self::Grant => "launch grant",
        }
    }
}

/// A sealed descriptor or launch grant: a read-only descriptor of a file
/// with no name left, and the digest of its bytes.
#[derive(Debug)]
pub struct Sealed {
    file: fs::File,
    sha256: String,
    slot: Slot,
}

impl Sealed {
    pub fn slot(&self) -> Slot {
        self.slot
    }
    /// `sha256:<hex>` of the sealed bytes (an issuer records it in its
    /// receipt; the child's context summary shows the same value).
    pub fn sha256(&self) -> &str {
        &self.sha256
    }
    /// The read-only descriptor (for the pure verification API).
    pub fn file(&self) -> &fs::File {
        &self.file
    }
    /// The value of the handoff variable: `fd:<n>,sha256:<hex>`.
    pub fn env_value(&self) -> String {
        format!("fd:{},{}", self.slot.fd(), self.sha256)
    }

    /// Gives `command` this handoff: the variable, the other handoff
    /// variable removed, cargo's package metadata removed (the listed keys
    /// and every `CARGO_PKG_*` of this process's environment or set on the
    /// command, [`recursive_cargo_package_metadata_keys`]), and the
    /// descriptor at the slot's number, held in this process from now until
    /// the command is dropped (see the module documentation). Refused: a
    /// command already carrying a context handoff (one launch passes one),
    /// and a slot number already open in this process. Every holder of this
    /// descriptor shares one file offset; a consumer reads by position
    /// (`pread`), so the offset never decides what it reads.
    pub fn attach(&self, command: &mut Command) -> Result<(), SourceContextError> {
        let failed = |why: String| refuse(ErrorCode::SealFailed, why);
        if command
            .get_envs()
            .any(|(key, value)| value.is_some() && (key == DESCRIPTOR_ENV || key == GRANT_ENV))
        {
            return Err(failed(
                "the command already carries a source context handoff".into(),
            ));
        }
        let held = hold_slot(&self.file, self.slot)?;
        let other = match self.slot {
            Slot::Descriptor => Slot::Grant,
            Slot::Grant => Slot::Descriptor,
        };
        command.env(self.slot.env(), self.env_value());
        command.env_remove(other.env());
        let ambient = std::env::vars_os().map(|(key, _)| key);
        for key in recursive_cargo_package_metadata_keys(command, ambient) {
            command.env_remove(key);
        }
        install_held(command, held, self.slot.fd())
    }
}

/// The package metadata keys a launcher removes from `command`: the listed
/// [`RECURSIVE_CARGO_PACKAGE_METADATA_ENV_KEYS`] and every key matching
/// [`is_recursive_cargo_package_metadata_env`] among `ambient` (the
/// environment the command inherits) and the keys set on the command itself
/// (which the inherited environment does not show). One rule for every
/// launcher (the gate plan's sanitizer uses it too).
pub fn recursive_cargo_package_metadata_keys(
    command: &Command,
    ambient: impl IntoIterator<Item = std::ffi::OsString>,
) -> Vec<std::ffi::OsString> {
    let mut keys: Vec<std::ffi::OsString> = RECURSIVE_CARGO_PACKAGE_METADATA_ENV_KEYS
        .iter()
        .map(std::ffi::OsString::from)
        .collect();
    let configured = command.get_envs().map(|(key, _)| key.to_os_string());
    for key in ambient.into_iter().chain(configured) {
        if is_recursive_cargo_package_metadata_env(&key) && !keys.contains(&key) {
            keys.push(key);
        }
    }
    keys
}

/// A duplicate of `sealed` at exactly the slot's number in this process
/// (close-on-exec). `F_DUPFD_CLOEXEC` from the number returns the lowest free
/// number at or above it: anything else means the number is open here, and
/// the duplicate (ours alone) is closed again; nothing else is touched.
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
fn hold_slot(sealed: &fs::File, slot: Slot) -> Result<fs::File, SourceContextError> {
    use super::sys;
    use std::os::fd::{AsRawFd, FromRawFd};
    let target = slot.fd();
    // SAFETY: F_DUPFD_CLOEXEC on a descriptor this function borrows; the
    // result is a new descriptor owned below.
    let fd = unsafe { sys::fcntl(sealed.as_raw_fd(), sys::F_DUPFD_CLOEXEC, target) };
    if fd < 0 {
        return Err(refuse(
            ErrorCode::SealFailed,
            format!(
                "hold fd {target} for the {}:{}",
                slot.what(),
                std::io::Error::last_os_error()
            ),
        ));
    }
    // SAFETY: `fd` was just returned by fcntl and nothing else owns it.
    let held = unsafe { fs::File::from_raw_fd(fd) };
    if fd != target {
        drop(held);
        return Err(refuse(
            ErrorCode::SealFailed,
            format!(
                "fd {target} is already open in this process (another launch holds it, or another file); it is not replaced"
            ),
        ));
    }
    Ok(held)
}

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
fn hold_slot(_: &fs::File, slot: Slot) -> Result<fs::File, SourceContextError> {
    Err(super::platform_unverified(&format!(
        "holding fd {} for the {}",
        slot.fd(),
        slot.what()
    )))
}

/// Gives `held` (already at `target` in this process) to the child: the
/// command owns it until dropped, and the child only clears close-on-exec
/// on `target` (one fcntl, async-signal-safe, no allocation, no dup2).
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
fn install_held(
    command: &mut Command,
    held: fs::File,
    target: i32,
) -> Result<(), SourceContextError> {
    use super::sys;
    use std::os::fd::AsRawFd;
    use std::os::unix::process::CommandExt;
    if held.as_raw_fd() != target {
        return Err(refuse(
            ErrorCode::SealFailed,
            format!("the held descriptor is not at fd {target}"),
        ));
    }
    // SAFETY: the closure calls fcntl only, on `target`, which `held` (owned
    // by the closure) keeps open until the command is dropped.
    unsafe {
        command.pre_exec(move || {
            let _ = &held;
            if sys::fcntl(target, sys::F_SETFD, 0) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    Ok(())
}

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
fn install_held(_: &mut Command, _: fs::File, target: i32) -> Result<(), SourceContextError> {
    Err(super::platform_unverified(&format!(
        "descriptor handoff at fd {target}"
    )))
}

/// Seals `value` (a descriptor or a launch grant, told apart by its
/// `schema`) in `private_dir`: a canonical directory only its owner can
/// enter (no group or other permission bits). See the module documentation
/// for the steps.
pub fn seal(value: &Value, private_dir: &Path) -> Result<Sealed, SourceContextError> {
    let failed = |why: String| refuse(ErrorCode::SealFailed, why);
    let schema = value.get("schema").and_then(Value::as_str);
    let slot = [Slot::Descriptor, Slot::Grant]
        .into_iter()
        .find(|slot| schema == Some(slot.schema()))
        .ok_or_else(|| {
            failed(format!(
                "not a descriptor or launch grant: schema {schema:?}"
            ))
        })?;
    let bytes = serde_json::to_vec(value).map_err(|error| failed(error.to_string()))?;
    seal_bytes(&bytes, slot, private_dir)
}

pub(super) fn seal_bytes(
    bytes: &[u8],
    slot: Slot,
    private_dir: &Path,
) -> Result<Sealed, SourceContextError> {
    if bytes.len() as u64 > MAX_DESCRIPTOR_BYTES {
        return Err(refuse(
            ErrorCode::DescriptorTooLarge,
            format!("{}:more than {MAX_DESCRIPTOR_BYTES} bytes", slot.what()),
        ));
    }
    check_private_dir(private_dir)?;
    let sha256 = format!("sha256:{}", hex(&Sha256::digest(bytes)));
    let file = write_and_unlink(private_dir, bytes, slot)?;
    // Read back exactly as a consumer does: shape, bound and digest.
    read_sealed(&file, &sha256, slot.what())?;
    Ok(Sealed { file, sha256, slot })
}

#[cfg(unix)]
fn check_private_dir(dir: &Path) -> Result<(), SourceContextError> {
    use std::os::unix::fs::MetadataExt;
    let failed = |why: String| refuse(ErrorCode::SealFailed, format!("{}:{why}", dir.display()));
    if fs::canonicalize(dir).ok().as_deref() != Some(dir) {
        return Err(failed("not a canonical absolute directory".into()));
    }
    let metadata = fs::symlink_metadata(dir).map_err(|error| failed(error.to_string()))?;
    if !metadata.is_dir() || metadata.mode() & 0o077 != 0 {
        return Err(failed(format!(
            "not a directory only its owner can enter (mode {:o})",
            metadata.mode() & 0o7777
        )));
    }
    Ok(())
}

#[cfg(not(unix))]
fn check_private_dir(dir: &Path) -> Result<(), SourceContextError> {
    Err(super::platform_unverified(&format!(
        "private directory {}",
        dir.display()
    )))
}

/// Writes `bytes` to a new read-only file in `dir` and returns a read-only
/// descriptor of it after its name is removed (no shape or digest check;
/// [`seal`] adds those).
#[cfg(any(target_os = "macos", target_os = "ios", target_os = "linux"))]
pub(super) fn write_and_unlink(
    dir: &Path,
    bytes: &[u8],
    slot: Slot,
) -> Result<fs::File, SourceContextError> {
    use super::sys;
    use std::io::Write;
    use std::os::unix::fs::MetadataExt;
    use std::sync::atomic::{AtomicU64, Ordering};
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let failed = |why: String| refuse(ErrorCode::SealFailed, format!("{}:{why}", slot.what()));
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or_default();
    let path = dir.join(format!(
        ".kagiroi-source-context-{}-{nanos}-{}",
        std::process::id(),
        NEXT.fetch_add(1, Ordering::Relaxed)
    ));
    let mut writer = sys::open_without_symlinks(&path, true)
        .map_err(|error| failed(format!("create {}:{error}", path.display())))?;
    let result = (|| {
        writer
            .write_all(bytes)
            .map_err(|error| failed(format!("write:{error}")))?;
        let (reader, opened) = super::open_regular(&path, false, ErrorCode::SealFailed)?;
        let written = writer
            .metadata()
            .map_err(|error| failed(format!("fstat the writer:{error}")))?;
        if (opened.dev(), opened.ino()) != (written.dev(), written.ino()) {
            return Err(failed(format!(
                "{} was replaced before it was reopened",
                path.display()
            )));
        }
        Ok(reader)
    })();
    // The name goes in every case; a name that cannot be removed refuses.
    let removed = fs::remove_file(&path)
        .map_err(|error| failed(format!("remove {}:{error}", path.display())));
    drop(writer);
    let reader = result?;
    removed?;
    Ok(reader)
}

#[cfg(not(any(target_os = "macos", target_os = "ios", target_os = "linux")))]
pub(super) fn write_and_unlink(
    _: &Path,
    _: &[u8],
    slot: Slot,
) -> Result<fs::File, SourceContextError> {
    Err(super::platform_unverified(&format!(
        "sealing a {}",
        slot.what()
    )))
}

/// Seals the descriptor for `request` and `executable_sha256`.
pub fn seal_descriptor(
    request: &ContextRequest<'_>,
    executable_sha256: &str,
    private_dir: &Path,
) -> Result<Sealed, SourceContextError> {
    seal(&descriptor(request, executable_sha256)?, private_dir)
}

/// A checked launch grant: its role, root identity, view and access are
/// valid and the root is still the one it names (the view itself is checked
/// by the consumer of the descriptor made from it).
#[derive(Clone, Debug)]
pub struct LaunchGrant {
    role: SourceRole,
    view_kind: super::ViewKind,
    root: std::path::PathBuf,
    value: Value,
    sha256: String,
}

impl LaunchGrant {
    /// The grant handed to this process: `handoff` is the value of
    /// [`GRANT_ENV`]; the grant is read from a duplicate of [`GRANT_FD`]
    /// (the number is marked close-on-exec at once and closed once the
    /// grant is checked).
    pub fn from_inherited_fd(handoff: &std::ffi::OsStr) -> Result<Self, SourceContextError> {
        let sha256 = parse_handoff(handoff, GRANT_ENV, GRANT_FD)?;
        let file = inherited_file(GRANT_FD, "launch grant")?;
        let grant = Self::from_file(&file, &sha256)?;
        super::release_inherited(GRANT_FD);
        Ok(grant)
    }

    /// Checks the sealed launch grant `file` whose bytes have digest
    /// `sha256`.
    pub fn from_file(file: &fs::File, sha256: &str) -> Result<Self, SourceContextError> {
        let bytes = read_sealed(file, sha256, "launch grant")?;
        let parsed: Grant = serde_json::from_slice(&bytes)
            .map_err(|error| refuse(ErrorCode::DescriptorInvalid, error.to_string()))?;
        let Checked {
            role, root, kind, ..
        } = check_shared(
            GRANT_SCHEMA,
            None,
            &parsed.schema,
            &parsed.role,
            &parsed.root,
            parsed.root_identity,
            &parsed.view,
            parsed.attempt,
            &parsed.access,
        )?;
        let value = serde_json::from_slice(&bytes)
            .map_err(|error| refuse(ErrorCode::DescriptorInvalid, error.to_string()))?;
        Ok(Self {
            role,
            view_kind: kind,
            root,
            value,
            sha256: sha256.to_string(),
        })
    }

    pub fn role(&self) -> SourceRole {
        self.role
    }
    pub fn view_kind(&self) -> super::ViewKind {
        self.view_kind
    }
    /// The canonical root the grant names (checked against the root's
    /// identity when the grant was read).
    pub fn root(&self) -> &Path {
        &self.root
    }
    /// The digest of the grant's bytes.
    pub fn sha256(&self) -> &str {
        &self.sha256
    }

    /// The descriptor of the executable at `executable` under this grant:
    /// the grant's fields, the descriptor schema and the executable's digest
    /// now. A launcher seals it ([`seal`]) and starts that executable.
    pub fn descriptor_for(&self, executable: &Path) -> Result<Value, SourceContextError> {
        let mut value = self.value.clone();
        let fields = value
            .as_object_mut()
            .ok_or_else(|| refuse(ErrorCode::DescriptorInvalid, "launch grant not an object"))?;
        fields.insert("schema".into(), json!(SCHEMA));
        fields.insert(
            "compile_inputs".into(),
            json!({"executable_sha256": executable_digest(executable)?}),
        );
        Ok(value)
    }
}

#[cfg(all(test, any(target_os = "macos", target_os = "ios", target_os = "linux")))]
#[path = "launch_tests.rs"]
mod tests;
